//! Stream filters: turn the raw bytes of a stream into its data (ISO 32000-2 §7.4).

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_PARSE_ZLIB_HEADER, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};
use weezl::{BitOrder, LzwStatus, decode::Decoder as LzwDecoder};

use crate::ascii;
use crate::error::{Error, ErrorKind, Result};
use crate::image::{ImageCodec, ImageData, ImageFormat};
use crate::object::{Dictionary, Object, Stream};
use crate::run_length;

/// Turns an entry of a stream dictionary into a direct object. A document
/// follows references; an xref stream, read before any document exists and
/// whose entries must be direct, takes them as they are.
pub(crate) type Resolve<'a> = dyn Fn(&Object) -> Result<Object> + 'a;

/// Most bytes one stream may decode to: a few bytes of a hostile file can
/// inflate to gigabytes (a "decompression bomb").
pub(crate) const MAX_DECODED: usize = 256 * 1024 * 1024;

/// Most color components a predictor accepts (DeviceN allows 32).
const MAX_COLORS: u64 = 32;

/// A filter of `/Filter` that ReadIT can apply, with its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    AsciiHex,
    Ascii85,
    Flate(Predictor),
    Lzw {
        /// Whether codes grow one bit one code before they need to.
        early_change: bool,
        predictor: Predictor,
    },
    RunLength,
}

/// How rows were transformed before compression (ISO 32000-2 §7.4.4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Predictor {
    None,
    /// PNG filters, one type byte per row; sizes already validated.
    Png {
        bytes_per_pixel: usize,
        row_bytes: usize,
    },
    /// Each color is the difference with the pixel on its left.
    Tiff {
        colors: usize,
        /// 1, 2, 4, 8 or 16.
        bits: usize,
        row_bytes: usize,
    },
}

/// The `/DecodeParms` entries a predictor depends on, as written in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PredictorParms {
    pub(crate) predictor: i64,
    pub(crate) colors: i64,
    pub(crate) bits_per_component: i64,
    pub(crate) columns: i64,
}

impl Default for PredictorParms {
    fn default() -> Self {
        Self {
            predictor: 1,
            colors: 1,
            bits_per_component: 8,
            columns: 1,
        }
    }
}

impl Predictor {
    /// Checks `parms` once, here at the boundary.
    pub(crate) fn from_parms(parms: PredictorParms) -> Result<Self> {
        let invalid = || Error::new(0, ErrorKind::InvalidDecodeParms);
        match parms.predictor {
            1 => Ok(Predictor::None),
            2 => tiff_layout(parms).ok_or_else(invalid),
            10..=15 => png_layout(parms).ok_or_else(invalid),
            _ => Err(invalid()),
        }
    }
}

/// The data of `stream`, with the filters of its `/Filter` and
/// `/DecodeParms` entries applied.
pub(crate) fn decode_stream(stream: &Stream, resolve: &Resolve) -> Result<Vec<u8>> {
    let mut budget = MAX_DECODED;
    decode_within(stream, resolve, &mut budget)
}

/// Like [`decode_stream`], but its filters may only produce `budget` bytes,
/// all together. What they produce is taken from it, also when they fail.
pub(crate) fn decode_within(
    stream: &Stream,
    resolve: &Resolve,
    budget: &mut usize,
) -> Result<Vec<u8>> {
    let filters = named_filters(stream, resolve)?;
    decode_named(&stream.data, &filters, resolve, budget)
}

/// The data of `stream`, decoded up to a last filter that is an image format.
pub(crate) fn decode_image(stream: &Stream, resolve: &Resolve) -> Result<ImageData> {
    let filters = named_filters(stream, resolve)?;
    let mut others = &filters[..];
    let mut codec = None;
    if let Some(((Object::Name(name), parms), before)) = filters.split_last()
        && let Some(format) = ImageFormat::named(name.as_bytes())
    {
        others = before;
        let parms = parms_dictionary(parms.as_ref(), resolve)?;
        codec = Some(ImageCodec { format, parms });
    }
    let data = decode_named(&stream.data, others, resolve, &mut MAX_DECODED.clone())?;
    Ok(ImageData { data, codec })
}

/// The name of each filter and its `/DecodeParms`.
fn named_filters(stream: &Stream, resolve: &Resolve) -> Result<Vec<(Object, Option<Object>)>> {
    let names = one_or_many(stream.dict.get("Filter"), resolve)?;
    let parms = one_or_many(stream.dict.get("DecodeParms"), resolve)?;
    let mut parms = parms.into_iter();
    Ok(names.into_iter().map(|name| (name, parms.next())).collect())
}

fn decode_named(
    data: &[u8],
    filters: &[(Object, Option<Object>)],
    resolve: &Resolve,
    budget: &mut usize,
) -> Result<Vec<u8>> {
    let filters = filters
        .iter()
        .map(|(name, parms)| filter(name, parms.as_ref(), resolve))
        .collect::<Result<Vec<_>>>()?;
    decode(data, &filters, budget)
}

/// `/Filter` and `/DecodeParms` hold one value or an array of them.
fn one_or_many(entry: Option<&Object>, resolve: &Resolve) -> Result<Vec<Object>> {
    Ok(match entry {
        None => Vec::new(),
        Some(entry) => match resolve(entry)? {
            Object::Array(items) => items,
            single => vec![single],
        },
    })
}

/// The filter `name` names, with its `/DecodeParms` entry `parms`.
fn filter(name: &Object, parms: Option<&Object>, resolve: &Resolve) -> Result<Filter> {
    let name = match name {
        Object::Name(name) => name.as_bytes(),
        _ => b"",
    };
    match name {
        b"FlateDecode" | b"Fl" => {
            let parms = parms_dictionary(parms, resolve)?;
            Ok(Filter::Flate(predictor(&parms, resolve)?))
        }
        b"LZWDecode" | b"LZW" => {
            let parms = parms_dictionary(parms, resolve)?;
            Ok(Filter::Lzw {
                early_change: integer_entry(&parms, "EarlyChange", 1, resolve)? != 0,
                predictor: predictor(&parms, resolve)?,
            })
        }
        b"RunLengthDecode" | b"RL" => Ok(Filter::RunLength),
        b"ASCIIHexDecode" | b"AHx" => Ok(Filter::AsciiHex),
        b"ASCII85Decode" | b"A85" => Ok(Filter::Ascii85),
        _ => Err(Error::new(0, ErrorKind::UnsupportedFilter)),
    }
}

fn predictor(parms: &Dictionary, resolve: &Resolve) -> Result<Predictor> {
    let int = |key: &str, default: i64| integer_entry(parms, key, default, resolve);
    let defaults = PredictorParms::default();
    Predictor::from_parms(PredictorParms {
        predictor: int("Predictor", defaults.predictor)?,
        colors: int("Colors", defaults.colors)?,
        bits_per_component: int("BitsPerComponent", defaults.bits_per_component)?,
        columns: int("Columns", defaults.columns)?,
    })
}

/// A `/DecodeParms` entry: a dictionary, or none (missing or `null`).
fn parms_dictionary(parms: Option<&Object>, resolve: &Resolve) -> Result<Dictionary> {
    match parms.map(resolve).transpose()? {
        None | Some(Object::Null) => Ok(Dictionary::new()),
        Some(Object::Dictionary(dict)) => Ok(dict),
        Some(_) => Err(Error::new(0, ErrorKind::InvalidDecodeParms)),
    }
}

/// The integer at `key`, or `default` when it is missing.
fn integer_entry(dict: &Dictionary, key: &str, default: i64, resolve: &Resolve) -> Result<i64> {
    let Some(value) = dict.get(key) else {
        return Ok(default);
    };
    match resolve(value)? {
        Object::Integer(n) => Ok(n),
        _ => Err(Error::new(0, ErrorKind::InvalidDecodeParms)),
    }
}

/// Applies `filters` in order to `data`; see [`decode_within`].
fn decode(data: &[u8], filters: &[Filter], budget: &mut usize) -> Result<Vec<u8>> {
    let mut decoded = data.to_vec();
    for filter in filters {
        decoded = filter.decode(&decoded, budget)?;
    }
    Ok(decoded)
}

impl Filter {
    fn decode(self, data: &[u8], budget: &mut usize) -> Result<Vec<u8>> {
        match self {
            Filter::AsciiHex => spend(Some(ascii::decode_hex(data)), budget),
            Filter::Ascii85 => spend(ascii::decode_85(data, *budget), budget),
            Filter::RunLength => spend(run_length::decode(data, *budget), budget),
            Filter::Flate(predictor) => {
                let data = spend_all(inflate(data, *budget), budget)?;
                unpredict(data, predictor)
            }
            Filter::Lzw {
                early_change,
                predictor,
            } => {
                let data = spend_all(unpack_lzw(data, early_change, *budget), budget)?;
                unpredict(data, predictor)
            }
        }
    }
}

/// Takes `data` from the budget, if it fits; `None` is data that does not.
fn spend(data: Option<Vec<u8>>, budget: &mut usize) -> Result<Vec<u8>> {
    let data = data.filter(|data| data.len() <= *budget);
    let data = data.ok_or(Error::new(0, ErrorKind::DecodedTooLarge))?;
    *budget -= data.len();
    Ok(data)
}

/// Takes `data` from the budget, also if its outcome is an error.
fn spend_all((data, outcome): (Vec<u8>, Result<()>), budget: &mut usize) -> Result<Vec<u8>> {
    *budget -= data.len();
    outcome.map(|()| data)
}

fn png_layout(parms: PredictorParms) -> Option<Predictor> {
    let (colors, bits, row_bytes) = row_layout(parms)?;
    Some(Predictor::Png {
        bytes_per_pixel: (colors * bits).div_ceil(8),
        row_bytes,
    })
}

fn tiff_layout(parms: PredictorParms) -> Option<Predictor> {
    let (colors, bits, row_bytes) = row_layout(parms)?;
    Some(Predictor::Tiff {
        colors,
        bits,
        row_bytes,
    })
}

/// The colors, bits of each and bytes per row in `parms`, if valid: Colors
/// 1-32, BitsPerComponent 1, 2, 4, 8 or 16, Columns >= 1, a row <= MAX_DECODED.
fn row_layout(parms: PredictorParms) -> Option<(usize, usize, usize)> {
    let colors = u64::try_from(parms.colors)
        .ok()
        .filter(|c| (1..=MAX_COLORS).contains(c))?;
    let bits = u64::try_from(parms.bits_per_component)
        .ok()
        .filter(|b| [1, 2, 4, 8, 16].contains(b))?;
    let columns = u64::try_from(parms.columns).ok().filter(|c| *c >= 1)?;
    let row_bytes = columns
        .checked_mul(colors * bits)
        .map(|row_bits| row_bits.div_ceil(8))
        .and_then(|row_bytes| usize::try_from(row_bytes).ok())
        .filter(|row_bytes| *row_bytes <= MAX_DECODED)?;
    Some((colors as usize, bits as usize, row_bytes))
}

fn unpredict(data: Vec<u8>, predictor: Predictor) -> Result<Vec<u8>> {
    match predictor {
        Predictor::None => Ok(data),
        Predictor::Png {
            bytes_per_pixel,
            row_bytes,
        } => unpredict_png(&data, bytes_per_pixel, row_bytes),
        Predictor::Tiff {
            colors,
            bits,
            row_bytes,
        } => Ok(unpredict_tiff(data, colors, bits, row_bytes)),
    }
}

/// Undoes the differences between the pixels of each row.
fn unpredict_tiff(mut data: Vec<u8>, colors: usize, bits: usize, row_bytes: usize) -> Vec<u8> {
    for row in data.chunks_mut(row_bytes) {
        for i in colors..row.len() * 8 / bits {
            let value = sample(row, i, bits).wrapping_add(sample(row, i - colors, bits));
            set_sample(row, i, bits, value);
        }
    }
    data
}

/// The number `i` of a row of numbers of 1, 2, 4, 8 or 16 `bits`.
fn sample(row: &[u8], i: usize, bits: usize) -> u16 {
    match bits {
        16 => u16::from_be_bytes([row[2 * i], row[2 * i + 1]]),
        _ => {
            let shift = 8 - bits - i * bits % 8;
            u16::from(row[i * bits / 8] >> shift) & ((1 << bits) - 1)
        }
    }
}

/// Changes the number `i` of a row to the lowest `bits` of `value`.
fn set_sample(row: &mut [u8], i: usize, bits: usize, value: u16) {
    if bits == 16 {
        row[2 * i..2 * i + 2].copy_from_slice(&value.to_be_bytes());
        return;
    }
    let shift = 8 - bits - i * bits % 8;
    let mask = ((1_u16 << bits) - 1) as u8;
    let byte = &mut row[i * bits / 8];
    *byte = *byte & !(mask << shift) | (value as u8 & mask) << shift;
}

/// Undoes PNG row filters. A partial last row, common in real files, is dropped.
fn unpredict_png(data: &[u8], bytes_per_pixel: usize, row_bytes: usize) -> Result<Vec<u8>> {
    let rows = data.chunks_exact(row_bytes + 1);
    let mut out = Vec::with_capacity(rows.len() * row_bytes);
    let mut previous = vec![0; row_bytes];
    for row in rows {
        let current = unpredict_row(row[0], &row[1..], &previous, bytes_per_pixel)?;
        out.extend_from_slice(&current);
        previous = current;
    }
    Ok(out)
}

/// One row of type `row_type`, from its `encoded` bytes and the row above.
fn unpredict_row(
    row_type: u8,
    encoded: &[u8],
    previous: &[u8],
    bytes_per_pixel: usize,
) -> Result<Vec<u8>> {
    let mut current = vec![0u8; encoded.len()];
    for i in 0..encoded.len() {
        let (left, up_left) = match i.checked_sub(bytes_per_pixel) {
            Some(back) => (current[back], previous[back]),
            None => (0, 0),
        };
        let prediction = predict(row_type, left, previous[i], up_left)
            .ok_or_else(|| Error::new(0, ErrorKind::InvalidPredictor))?;
        current[i] = encoded[i].wrapping_add(prediction);
    }
    Ok(current)
}

/// What row type `row_type` predicts from the neighbours; `None` past type 4.
fn predict(row_type: u8, left: u8, up: u8, up_left: u8) -> Option<u8> {
    match row_type {
        0 => Some(0),
        1 => Some(left),
        2 => Some(up),
        3 => Some(((u16::from(left) + u16::from(up)) / 2) as u8),
        4 => Some(paeth(left, up, up_left)),
        _ => None,
    }
}

/// The neighbour closest to `left + up - up_left`, ties to left, then up.
fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(up_left));
    let estimate = a + b - c;
    let (da, db, dc) = (
        (estimate - a).abs(),
        (estimate - b).abs(),
        (estimate - c).abs(),
    );
    if da <= db && da <= dc {
        left
    } else if db <= dc {
        up
    } else {
        up_left
    }
}

/// What `data` inflates to, up to `max_output` bytes, and whether that is
/// good. Data cut short, or whose checksum is wrong, gives what could be decoded,
/// as other readers do; data that decodes to nothing or is corrupt fails.
fn inflate(data: &[u8], max_output: usize) -> (Vec<u8>, Result<()>) {
    let flags = TINFL_FLAG_PARSE_ZLIB_HEADER + TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let mut state = Box::<DecompressorOxide>::default();
    expand(
        data,
        max_output,
        ErrorKind::InvalidFlate,
        |data, out, written| {
            let (status, read, produced) = decompress(&mut state, data, out, written, flags);
            let progress = match status {
                TINFLStatus::HasMoreOutput => Progress::Full,
                TINFLStatus::Done | TINFLStatus::Adler32Mismatch => Progress::Done,
                TINFLStatus::FailedCannotMakeProgress => Progress::Cut,
                _ => Progress::Corrupt,
            };
            (read, produced, progress)
        },
    )
}

/// Like [`inflate`], for LZW. Corrupt data also gives what could be decoded.
fn unpack_lzw(data: &[u8], early_change: bool, max_output: usize) -> (Vec<u8>, Result<()>) {
    let mut state = if early_change {
        LzwDecoder::with_tiff_size_switch(BitOrder::Msb, 8)
    } else {
        LzwDecoder::new(BitOrder::Msb, 8)
    };
    expand(
        data,
        max_output,
        ErrorKind::InvalidLzw,
        |data, out, written| {
            let result = state.decode_bytes(data, &mut out[written..]);
            let is_full = written + result.consumed_out == out.len();
            let progress = match result.status {
                Ok(LzwStatus::Done) => Progress::Done,
                Ok(_) if is_full => Progress::Full,
                Ok(LzwStatus::Ok) => Progress::More,
                Ok(LzwStatus::NoProgress) | Err(_) => Progress::Cut,
            };
            (result.consumed_in, result.consumed_out, progress)
        },
    )
}

/// How a step of a decompressor ended.
enum Progress {
    /// It can go on.
    More,
    /// It needs a larger buffer.
    Full,
    Done,
    /// The data ended too soon.
    Cut,
    Corrupt,
}

/// Runs `step` until the data ends, with a buffer that grows up to
/// `max_output` bytes. Each step takes the data left, the buffer and how much
/// of it is written, and says how much it read and wrote.
fn expand(
    data: &[u8],
    max_output: usize,
    failure: ErrorKind,
    mut step: impl FnMut(&[u8], &mut [u8], usize) -> (usize, usize, Progress),
) -> (Vec<u8>, Result<()>) {
    let mut out = vec![0; data.len().saturating_mul(2).min(max_output)];
    let (mut read, mut written) = (0, 0);
    let outcome = loop {
        let (consumed, produced, progress) = step(&data[read..], &mut out, written);
        read += consumed;
        written += produced;
        match progress {
            Progress::More => {}
            Progress::Full if out.len() < max_output => {
                let size = out.len().saturating_mul(2).clamp(1, max_output);
                out.resize(size, 0);
            }
            Progress::Full => break Err(Error::new(0, ErrorKind::DecodedTooLarge)),
            Progress::Done => break Ok(()),
            Progress::Cut if written > 0 => break Ok(()),
            Progress::Cut | Progress::Corrupt => break Err(Error::new(0, failure)),
        }
    };
    out.truncate(written);
    (out, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use miniz_oxide::deflate::compress_to_vec_zlib;

    const FLATE: Filter = Filter::Flate(Predictor::None);

    fn zlib(data: &[u8]) -> Vec<u8> {
        compress_to_vec_zlib(data, 6)
    }

    const LZW: Filter = Filter::Lzw {
        early_change: true,
        predictor: Predictor::None,
    };

    #[test]
    fn lzw_repeats_what_it_has_seen() {
        // The example of the PDF specification.
        let data = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        let expected = [45, 45, 45, 45, 45, 65, 45, 45, 45, 66];
        assert_eq!(super::decode(&data, &[LZW], &mut 10), Ok(expected.into()));
        let error = super::decode(&data, &[LZW], &mut 9).expect_err("too large");
        assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
        // Cut short, it gives what there is.
        assert_eq!(
            super::decode(&data[..4], &[LZW], &mut 10),
            Ok(vec![45, 45, 45])
        );
        let error = super::decode(b"", &[LZW], &mut 10).expect_err("nothing");
        assert_eq!(error.kind, ErrorKind::InvalidLzw);
    }

    #[test]
    fn lzw_codes_grow_one_code_early_unless_told_otherwise() {
        use weezl::{BitOrder, encode::Encoder};
        let data: Vec<u8> = (0..5000_u32).map(|i| (i * i / 7) as u8).collect();
        for early_change in [true, false] {
            let mut encoder = if early_change {
                Encoder::with_tiff_size_switch(BitOrder::Msb, 8)
            } else {
                Encoder::new(BitOrder::Msb, 8)
            };
            let filter = Filter::Lzw {
                early_change,
                predictor: Predictor::None,
            };
            let encoded = encoder.encode(&data).expect("should encode");
            assert_eq!(
                super::decode(&encoded, &[filter], &mut 5000),
                Ok(data.clone())
            );
        }
    }

    #[test]
    fn run_length_copies_and_repeats() {
        let run = |data: &[u8], mut budget| super::decode(data, &[Filter::RunLength], &mut budget);
        assert_eq!(
            run(&[2, 1, 2, 3, 254, 9, 128, 7], 6),
            Ok(vec![1, 2, 3, 9, 9, 9])
        );
        assert_eq!(run(&[4, 1, 2], 6), Ok(vec![1, 2]));
        assert_eq!(run(&[254], 6), Ok(vec![]));
        let error = run(&[2, 1, 2, 3, 254, 9], 5).expect_err("too large");
        assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
    }

    #[test]
    fn the_tiff_predictor_adds_the_pixel_on_the_left() {
        let undo = |colors, bits_per_component, columns, data: &[u8]| {
            let predictor = Predictor::from_parms(PredictorParms {
                predictor: 2,
                colors,
                bits_per_component,
                columns,
            })?;
            unpredict(data.to_vec(), predictor)
        };
        // Two rows of two pixels with two colors.
        assert_eq!(
            undo(2, 8, 2, &[1, 2, 255, 3, 10, 20, 1, 1]),
            Ok(vec![1, 2, 0, 5, 10, 20, 11, 21])
        );
        assert_eq!(undo(1, 16, 2, &[0, 255, 0, 1]), Ok(vec![0, 255, 1, 0]));
        assert_eq!(undo(1, 4, 4, &[0x1F, 0x2F]), Ok(vec![0x10, 0x21]));
        assert_eq!(undo(1, 1, 8, &[0b1100_1000]), Ok(vec![0b1000_1111]));
        assert!(undo(1, 3, 8, &[]).is_err());
    }

    #[test]
    fn the_decoded_limit_is_256_mib() {
        assert_eq!(MAX_DECODED, 268_435_456);
    }

    #[test]
    fn no_filter_leaves_the_data_as_it_is() {
        assert_eq!(decode(b"raw", &[], MAX_DECODED), Ok(b"raw".to_vec()));
    }

    #[test]
    fn flate_inflates_zlib_data_once_per_filter() {
        let data = b"BT /F1 12 Tf (Hello) Tj ET";
        assert_eq!(
            decode(&zlib(data), &[FLATE], MAX_DECODED),
            Ok(data.to_vec())
        );
        let twice = zlib(&zlib(data));
        assert_eq!(
            decode(&twice, &[FLATE, FLATE], MAX_DECODED),
            Ok(data.to_vec())
        );
    }

    fn decode(data: &[u8], filters: &[Filter], mut max_output: usize) -> Result<Vec<u8>> {
        super::decode(data, filters, &mut max_output)
    }

    #[test]
    fn text_filters_are_applied_by_their_names() {
        let decoded = |filter: &str, data: &[u8]| {
            let dict = format!("<< /Filter {filter} >>");
            let Ok(Object::Dictionary(dict)) = crate::parser::parse_object(dict.as_bytes()) else {
                panic!("valid dictionary");
            };
            let data = data.to_vec();
            decode_stream(&Stream { dict, data }, &|object| Ok(object.clone()))
        };
        for name in ["/ASCIIHexDecode", "/AHx", "[/AHx /AHx]"] {
            let data = if name.starts_with('[') {
                &b"3432>"[..]
            } else {
                b"42>"
            };
            assert_eq!(decoded(name, data), Ok(b"B".to_vec()), "{name}");
        }
        for name in ["/ASCII85Decode", "/A85"] {
            assert_eq!(decoded(name, b"87cUR~>"), Ok(b"Hell".to_vec()), "{name}");
        }
        for (filter, data) in [
            (Filter::Ascii85, "zz"),
            (Filter::AsciiHex, "0011223344556677"),
        ] {
            let error = super::decode(data.as_bytes(), &[filter], &mut 7).expect_err("too large");
            assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
        }
    }

    #[test]
    fn the_budget_covers_every_filter_and_also_failures() {
        let data = [7; 1000];
        let twice = zlib(&zlib(&data));
        let mut budget = 5000;
        let decoded = super::decode(&twice, &[FLATE, FLATE], &mut budget);
        assert_eq!(decoded, Ok(data.to_vec()));
        assert_eq!(budget, 5000 - zlib(&data).len() - 1000);
        let mut small = 600;
        let error = super::decode(&zlib(&data), &[FLATE], &mut small).expect_err("too large");
        assert_eq!((error.kind, small), (ErrorKind::DecodedTooLarge, 0));
    }

    #[test]
    fn flate_data_cut_short_keeps_what_was_decoded() {
        // Longer than twice its compressed size, so the output buffer grows.
        let data: Vec<u8> = (0..2000u32).map(|i| (i % 7) as u8).collect();
        let whole = zlib(&data);
        let no_checksum = &whole[..whole.len() - 4];
        assert_eq!(decode(no_checksum, &[FLATE], MAX_DECODED), Ok(data.clone()));
        let mut wrong_checksum = whole.clone();
        *wrong_checksum.last_mut().expect("not empty") ^= 1;
        assert_eq!(
            decode(&wrong_checksum, &[FLATE], MAX_DECODED),
            Ok(data.clone())
        );
        let half = decode(&whole[..whole.len() - 7], &[FLATE], MAX_DECODED).expect("partial");
        assert!(!half.is_empty() && data.starts_with(&half), "{half:?}");
    }

    #[test]
    fn flate_data_without_any_output_is_rejected() {
        for data in [&b""[..], &zlib(b"data")[..2]] {
            let error = decode(data, &[FLATE], MAX_DECODED).expect_err("nothing decoded");
            assert_eq!(error.kind, ErrorKind::InvalidFlate);
        }
    }

    #[test]
    fn corrupt_flate_data_is_rejected() {
        let error = decode(b"not zlib at all", &[FLATE], MAX_DECODED).expect_err("corrupt");
        assert_eq!(error.kind, ErrorKind::InvalidFlate);
    }

    #[test]
    fn output_past_the_limit_is_rejected_and_up_to_it_accepted() {
        let bomb = zlib(&[0; 1000]);
        let error = decode(&bomb, &[FLATE], 999).expect_err("too large");
        assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
        assert_eq!(decode(&bomb, &[FLATE], 1000).map(|d| d.len()), Ok(1000));
    }

    /// Six rows of six bytes, before and after PNG prediction (computed by
    /// an independent encoder): row types 0 1 2 3 4 4 with one byte per
    /// pixel, and 1 1 2 3 4 0 with three.
    const ROWS: [u8; 36] = [
        10, 200, 30, 40, 250, 60, 15, 25, 35, 45, 55, 65, 100, 90, 80, 70, 60, 50, 1, 255, 3, 254,
        5, 253, 60, 10, 200, 20, 180, 40, 7, 7, 7, 7, 7, 7,
    ];
    const PREDICTED_BPP1: [u8; 42] = [
        0, 10, 200, 30, 40, 250, 60, 1, 15, 10, 10, 10, 10, 10, 2, 85, 65, 45, 25, 5, 241, 3, 207,
        210, 92, 218, 104, 226, 4, 59, 11, 197, 22, 175, 43, 4, 203, 0, 63, 0, 83, 0,
    ];
    const PREDICTED_BPP3: [u8; 42] = [
        1, 10, 200, 30, 30, 50, 30, 1, 15, 25, 35, 30, 30, 30, 2, 85, 65, 45, 25, 5, 241, 3, 207,
        210, 219, 219, 104, 227, 4, 59, 11, 197, 22, 175, 43, 0, 7, 7, 7, 7, 7, 7,
    ];

    fn png(colors: i64, bits_per_component: i64, columns: i64) -> Result<Predictor> {
        Predictor::from_parms(PredictorParms {
            predictor: 12,
            colors,
            bits_per_component,
            columns,
        })
    }

    fn unpredicted(predicted: &[u8], predictor: Predictor) -> Result<Vec<u8>> {
        decode(&zlib(predicted), &[Filter::Flate(predictor)], MAX_DECODED)
    }

    #[test]
    fn png_rows_of_every_type_are_restored() {
        let one_byte = png(1, 8, 6).expect("valid");
        assert_eq!(unpredicted(&PREDICTED_BPP1, one_byte), Ok(ROWS.to_vec()));
        let three_bytes = png(3, 8, 2).expect("valid");
        assert_eq!(unpredicted(&PREDICTED_BPP3, three_bytes), Ok(ROWS.to_vec()));
    }

    #[test]
    fn png_layout_follows_colors_bits_and_columns() {
        let layout = |colors, bits, columns| match png(colors, bits, columns) {
            Ok(Predictor::Png {
                bytes_per_pixel,
                row_bytes,
            }) => (bytes_per_pixel, row_bytes),
            other => panic!("expected a PNG predictor, got {other:?}"),
        };
        assert_eq!(layout(1, 1, 10), (1, 2));
        assert_eq!(layout(1, 16, 3), (2, 6));
        assert_eq!(layout(3, 8, 2), (3, 6));
        assert_eq!(layout(4, 4, 3), (2, 6));
        assert_eq!(layout(32, 16, 1), (64, 64));
    }

    #[test]
    fn a_partial_last_row_is_dropped() {
        let one_byte = png(1, 8, 6).expect("valid");
        let truncated = &PREDICTED_BPP1[..PREDICTED_BPP1.len() - 3];
        assert_eq!(unpredicted(truncated, one_byte), Ok(ROWS[..30].to_vec()));
    }

    #[test]
    fn an_unknown_row_type_is_rejected() {
        let one_byte = png(1, 8, 6).expect("valid");
        let mut bad = PREDICTED_BPP1;
        bad[7] = 5;
        let error = unpredicted(&bad, one_byte).expect_err("row type 5");
        assert_eq!(error.kind, ErrorKind::InvalidPredictor);
    }

    #[test]
    fn predictor_parms_are_checked_at_the_boundary() {
        let parms = |predictor| PredictorParms {
            predictor,
            ..PredictorParms::default()
        };
        assert_eq!(
            Predictor::from_parms(PredictorParms::default()),
            Ok(Predictor::None)
        );
        for known in [2, 10, 11, 12, 13, 14, 15] {
            assert!(Predictor::from_parms(parms(known)).is_ok(), "{known}");
        }
        let kind = |parms| Predictor::from_parms(parms).expect_err("should fail").kind;
        for invalid in [0, 3, 9, 16] {
            assert_eq!(
                kind(parms(invalid)),
                ErrorKind::InvalidDecodeParms,
                "{invalid}"
            );
        }
        let invalid_layouts = [
            (0, 8, 1),
            (33, 8, 1),
            (1, 3, 1),
            (1, 32, 1),
            (1, 8, 0),
            (1, 8, -1),
            (1, 8, i64::MAX),
        ];
        for (colors, bits, columns) in invalid_layouts {
            let error = png(colors, bits, columns).expect_err("invalid layout");
            assert_eq!(
                error.kind,
                ErrorKind::InvalidDecodeParms,
                "{colors} {bits} {columns}"
            );
        }
    }
}
