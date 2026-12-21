//! Stream filters: turn the raw bytes of a stream into its data (ISO 32000-2 §7.4).

use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

use crate::error::{Error, ErrorKind, Result};

/// Most bytes one stream may decode to: a few bytes of a hostile file can
/// inflate to gigabytes (a "decompression bomb").
pub(crate) const MAX_DECODED: usize = 256 * 1024 * 1024;

/// A filter of `/Filter` that ReadIT can apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    Flate,
}

/// Applies `filters` in order to `data`, never producing more than
/// `max_output` bytes from any one of them.
pub(crate) fn decode(data: &[u8], filters: &[Filter], max_output: usize) -> Result<Vec<u8>> {
    let mut decoded = data.to_vec();
    for filter in filters {
        decoded = match filter {
            Filter::Flate => inflate(&decoded, max_output)?,
        };
    }
    Ok(decoded)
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

    fn zlib(data: &[u8]) -> Vec<u8> {
        compress_to_vec_zlib(data, 6)
    }

    #[test]
    fn no_filter_leaves_the_data_as_it_is() {
        assert_eq!(decode(b"raw", &[], MAX_DECODED), Ok(b"raw".to_vec()));
    }

    #[test]
    fn flate_inflates_zlib_data_once_per_filter() {
        let data = b"BT /F1 12 Tf (Hello) Tj ET";
        assert_eq!(
            decode(&zlib(data), &[Filter::Flate], MAX_DECODED),
            Ok(data.to_vec())
        );
        let twice = zlib(&zlib(data));
        assert_eq!(
            decode(&twice, &[Filter::Flate, Filter::Flate], MAX_DECODED),
            Ok(data.to_vec())
        );
    }

    #[test]
    fn corrupt_flate_data_is_rejected() {
        let error = decode(b"not zlib at all", &[Filter::Flate], MAX_DECODED).expect_err("corrupt");
        assert_eq!(error.kind, ErrorKind::InvalidFlate);
    }

    #[test]
    fn output_past_the_limit_is_rejected_and_up_to_it_accepted() {
        let bomb = zlib(&[0; 1000]);
        let error = decode(&bomb, &[Filter::Flate], 999).expect_err("too large");
        assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
        assert_eq!(
            decode(&bomb, &[Filter::Flate], 1000).map(|d| d.len()),
            Ok(1000)
        );
    }
}
