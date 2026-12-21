//! Stream filters: turn the raw bytes of a stream into its data (ISO 32000-2 §7.4).

use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dictionary, Object, Stream};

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
    Flate(Predictor),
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
            1 => return Ok(Predictor::None),
            2 => return Err(Error::new(0, ErrorKind::UnsupportedFilter)),
            10..=15 => {}
            _ => return Err(invalid()),
        }
        let colors = u64::try_from(parms.colors)
            .ok()
            .filter(|c| (1..=MAX_COLORS).contains(c))
            .ok_or_else(invalid)?;
        let bits = u64::try_from(parms.bits_per_component)
            .ok()
            .filter(|b| [1, 2, 4, 8, 16].contains(b))
            .ok_or_else(invalid)?;
        let columns = u64::try_from(parms.columns)
            .ok()
            .filter(|c| *c >= 1)
            .ok_or_else(invalid)?;
        let row_bytes = columns
            .checked_mul(colors * bits)
            .map(|row_bits| row_bits.div_ceil(8))
            .and_then(|row_bytes| usize::try_from(row_bytes).ok())
            .filter(|row_bytes| *row_bytes <= MAX_DECODED)
            .ok_or_else(invalid)?;
        let bytes_per_pixel =
            usize::try_from((colors * bits).div_ceil(8)).map_err(|_| invalid())?;
        Ok(Predictor::Png {
            bytes_per_pixel,
            row_bytes,
        })
    }
}

/// The data of `stream`, with the filters of its `/Filter` and
/// `/DecodeParms` entries applied.
pub(crate) fn decode_stream(stream: &Stream, resolve: &Resolve) -> Result<Vec<u8>> {
    let names = one_or_many(stream.dict.get("Filter"), resolve)?;
    let parms = one_or_many(stream.dict.get("DecodeParms"), resolve)?;
    let filters = names
        .iter()
        .enumerate()
        .map(|(i, name)| filter(name, parms.get(i), resolve))
        .collect::<Result<Vec<_>>>()?;
    decode(&stream.data, &filters, MAX_DECODED)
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
    match name {
        Object::Name(name) if matches!(name.as_bytes(), b"FlateDecode" | b"Fl") => {
            Ok(Filter::Flate(predictor(parms, resolve)?))
        }
        _ => Err(Error::new(0, ErrorKind::UnsupportedFilter)),
    }
}

fn predictor(parms: Option<&Object>, resolve: &Resolve) -> Result<Predictor> {
    let invalid = || Error::new(0, ErrorKind::InvalidDecodeParms);
    let dict = match parms.map(resolve).transpose()? {
        None | Some(Object::Null) => Dictionary::new(),
        Some(Object::Dictionary(dict)) => dict,
        Some(_) => return Err(invalid()),
    };
    let int = |key: &str, default: i64| match dict.get(key) {
        None => Ok(default),
        Some(value) => match resolve(value)? {
            Object::Integer(n) => Ok(n),
            _ => Err(invalid()),
        },
    };
    let defaults = PredictorParms::default();
    Predictor::from_parms(PredictorParms {
        predictor: int("Predictor", defaults.predictor)?,
        colors: int("Colors", defaults.colors)?,
        bits_per_component: int("BitsPerComponent", defaults.bits_per_component)?,
        columns: int("Columns", defaults.columns)?,
    })
}

/// Applies `filters` in order to `data`, never producing more than
/// `max_output` bytes from any one of them.
pub(crate) fn decode(data: &[u8], filters: &[Filter], max_output: usize) -> Result<Vec<u8>> {
    let mut decoded = data.to_vec();
    for filter in filters {
        decoded = match filter {
            Filter::Flate(predictor) => unpredict(inflate(&decoded, max_output)?, *predictor)?,
        };
    }
    Ok(decoded)
}

fn unpredict(data: Vec<u8>, predictor: Predictor) -> Result<Vec<u8>> {
    match predictor {
        Predictor::None => Ok(data),
        Predictor::Png {
            bytes_per_pixel,
            row_bytes,
        } => unpredict_png(&data, bytes_per_pixel, row_bytes),
    }
}

/// Undoes PNG row filters. A partial last row, common in real files, is dropped.
fn unpredict_png(data: &[u8], bytes_per_pixel: usize, row_bytes: usize) -> Result<Vec<u8>> {
    let rows = data.chunks_exact(row_bytes + 1);
    let mut out = Vec::with_capacity(rows.len() * row_bytes);
    let mut previous = vec![0; row_bytes];
    for row in rows {
        let (row_type, encoded) = (row[0], &row[1..]);
        let mut current = vec![0u8; row_bytes];
        for i in 0..row_bytes {
            let left = if i >= bytes_per_pixel {
                current[i - bytes_per_pixel]
            } else {
                0
            };
            let up = previous[i];
            let up_left = if i >= bytes_per_pixel {
                previous[i - bytes_per_pixel]
            } else {
                0
            };
            let prediction = match row_type {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => paeth(left, up, up_left),
                _ => return Err(Error::new(0, ErrorKind::InvalidPredictor)),
            };
            current[i] = encoded[i].wrapping_add(prediction);
        }
        out.extend_from_slice(&current);
        previous = current;
    }
    Ok(out)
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

fn inflate(data: &[u8], max_output: usize) -> Result<Vec<u8>> {
    decompress_to_vec_zlib_with_limit(data, max_output).map_err(|error| {
        let kind = match error.status {
            TINFLStatus::HasMoreOutput => ErrorKind::DecodedTooLarge,
            _ => ErrorKind::InvalidFlate,
        };
        Error::new(0, kind)
    })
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
        for png_type in 10..=15 {
            assert!(Predictor::from_parms(parms(png_type)).is_ok(), "{png_type}");
        }
        let kind = |parms| Predictor::from_parms(parms).expect_err("should fail").kind;
        assert_eq!(kind(parms(2)), ErrorKind::UnsupportedFilter);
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
