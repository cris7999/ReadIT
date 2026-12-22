//! Image data as the file holds it: the formats that only images use.

use crate::object::Dictionary;

/// The data of an image, with its filters applied up to `codec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageData {
    pub data: Vec<u8>,
    /// What is left to decode; `None` if `data` already is samples.
    pub codec: Option<ImageCodec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageCodec {
    pub format: ImageFormat,
    /// Its entry in `/DecodeParms`; empty if there is none.
    pub parms: Dictionary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Jpeg2000,
    Jbig2,
    /// CCITT groups 3 and 4.
    Fax,
}

impl ImageFormat {
    /// The format a filter called `name` decodes.
    pub(crate) fn named(name: &[u8]) -> Option<Self> {
        match name {
            b"DCTDecode" | b"DCT" => Some(ImageFormat::Jpeg),
            b"JPXDecode" => Some(ImageFormat::Jpeg2000),
            b"JBIG2Decode" => Some(ImageFormat::Jbig2),
            b"CCITTFaxDecode" | b"CCF" => Some(ImageFormat::Fax),
            _ => None,
        }
    }
}
