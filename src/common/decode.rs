//! Decoding support shared by all symbologies.
//!
//! Decoders read a symbol back from its modules, the same `&[bool]` layout
//! that [`encode_into`](crate::common::traits::BarcodeEncoder::encode_into)
//! writes, and write the data into a caller-provided byte buffer. Like the
//! encoders they are `no_std` and do not allocate.
//!
//! ```rust
//! use barcodes::common::decode::BarcodeDecoder;
//! use barcodes::common::traits::BarcodeEncoder;
//! use barcodes::twod::datamatrix::Gs1DataMatrix;
//!
//! let mut buf = [false; 144 * 144];
//! let symbol = Gs1DataMatrix::encode_into("(01)12345678901231(10)ABC123", &mut buf).unwrap();
//!
//! let mut out = [0u8; 64];
//! let decoded = Gs1DataMatrix::decode_into(symbol, &buf, &mut out).unwrap();
//! assert_eq!(decoded.identifier.as_str(), "]d2");
//! assert_eq!(&out[..decoded.len], b"011234567890123110ABC123");
//! ```
//!
//! [`ImageDecoder`] reads the same symbols from an 8-bit grayscale image.
//! Here a symbol drawn at 3 pixels per module stands in for a scan:
//!
//! ```rust
//! use barcodes::common::decode::{ImageDecoder, ImageView};
//! use barcodes::common::traits::BarcodeEncoder;
//! use barcodes::common::types::Encoded;
//! use barcodes::ean_upc::ean13::Ean13;
//!
//! let mut bars = [false; 95];
//! let Encoded::Linear { len, .. } = Ean13::encode_into("5901234123457", &mut bars).unwrap()
//! else { unreachable!() };
//! let (scale, quiet, height) = (3, 11, 40);
//! let width = (len + 2 * quiet) * scale;
//! let mut pixels = [255u8; (95 + 22) * 3 * 40];
//! for y in 0..height {
//!     for x in 0..width {
//!         let m = x / scale;
//!         if m >= quiet && m - quiet < len && bars[m - quiet] {
//!             pixels[y * width + x] = 0;
//!         }
//!     }
//! }
//!
//! let image = ImageView::new(&pixels, width, height).unwrap();
//! let mut out = [0u8; 16];
//! let decoded = Ean13::decode_image(&image, &mut out).unwrap();
//! assert_eq!(&out[..decoded.len], b"5901234123457");
//! ```
#![forbid(unsafe_code)]

use core::fmt;

use super::types::Encoded;

/// Why a symbol could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// No symbol of this symbology was found in the modules.
    NotFound,
    /// The symbol was read but its check digit or checksum does not match.
    Checksum,
    /// The modules have the shape of the symbology but do not form a valid
    /// symbol.
    Format(&'static str),
    /// Too many damaged codewords for the error correction to repair.
    TooManyErrors,
    /// The output buffer is too small for the decoded data.
    BufferTooSmall,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::NotFound => write!(f, "no symbol found"),
            DecodeError::Checksum => write!(f, "checksum mismatch"),
            DecodeError::Format(msg) => write!(f, "invalid symbol: {msg}"),
            DecodeError::TooManyErrors => write!(f, "too many errors to correct"),
            DecodeError::BufferTooSmall => write!(f, "output buffer too small"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for DecodeError {}

/// AIM symbology identifier (ISO/IEC 15424) of a decoded symbol, such as
/// `]E0` for EAN-13 or `]d2` for GS1 DataMatrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identifier([u8; 3]);

impl Identifier {
    pub(crate) const fn new(code: u8, modifier: u8) -> Self {
        Identifier([b']', code, modifier])
    }

    /// The identifier as text, e.g. `"]C1"`.
    pub fn as_str(&self) -> &str {
        // Built from ASCII bytes only.
        core::str::from_utf8(&self.0).unwrap_or("]??")
    }
}

impl fmt::Display for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The result of a successful decode: the data is in `out[..len]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    /// Number of bytes written to the output buffer.
    pub len: usize,
    /// AIM symbology identifier. GS1 data is marked by `]C1` (GS1-128),
    /// `]e0` (GS1 DataBar), `]d2` (GS1 DataMatrix), `]Q3` (GS1 QR Code) or
    /// `]z1` (GS1 Aztec Code); its FNC1 separators are written as GS (0x1D).
    pub identifier: Identifier,
}

/// A decoder that reads a symbol back from its modules.
pub trait BarcodeDecoder {
    /// Decode the symbol described by `symbol` from `modules` (the layout
    /// [`encode_into`](crate::common::traits::BarcodeEncoder::encode_into)
    /// writes) into `out`.
    ///
    /// Linear decoders accept light modules (a quiet zone) on either side of
    /// the symbol.
    ///
    /// # Errors
    ///
    /// See [`DecodeError`].
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError>;
}

/// An 8-bit grayscale image (0 is black, 255 is white), borrowed from the
/// caller, for [`ImageDecoder`].
#[derive(Debug, Clone, Copy)]
pub struct ImageView<'a> {
    pixels: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
}

impl<'a> ImageView<'a> {
    /// An image of `width` × `height` pixels stored row by row without
    /// padding. Returns `None` if a side is 0 or `pixels` is too short.
    pub fn new(pixels: &'a [u8], width: usize, height: usize) -> Option<Self> {
        Self::with_stride(pixels, width, height, width)
    }

    /// Like [`new`](Self::new), with rows starting `stride` bytes apart.
    pub fn with_stride(
        pixels: &'a [u8],
        width: usize,
        height: usize,
        stride: usize,
    ) -> Option<Self> {
        if width == 0 || height == 0 || stride < width {
            return None;
        }
        let needed = (height - 1).checked_mul(stride)?.checked_add(width)?;
        (pixels.len() >= needed).then_some(ImageView {
            pixels,
            width,
            height,
            stride,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    pub(crate) fn get(&self, x: usize, y: usize) -> u8 {
        self.pixels[y * self.stride + x]
    }
}

/// A decoder that reads a symbol from a grayscale image.
///
/// A clean, upright image (a rendered symbol or a straight scan) is read
/// first by measuring the symbol from its bounding box. Otherwise the symbol
/// is searched for in the whole image with a global threshold, a local one
/// (for uneven lighting), and a local one on the negated image (for light
/// symbols on a dark background):
///
/// - linear symbols on rows and columns, in either direction, accepted once
///   two scan lines agree; a long symbol tilted by more than a few degrees
///   is not crossed whole by any line;
/// - QR Code, Data Matrix and Aztec Code by their finder patterns, at any
///   angle and with moderate perspective, among other content;
/// - PDF417 by its start and stop patterns, near any quarter turn;
/// - the 4-state postal symbols near any quarter turn, tilted up to 6°;
/// - stacked DataBar near any quarter turn, on a plain background.
///
/// One symbol is decoded per call. The sampled modules go to the
/// symbology's [`BarcodeDecoder`].
pub trait ImageDecoder {
    /// Decode the symbol in `image` into `out`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::NotFound`] if no symbol of this symbology is found,
    /// otherwise as [`BarcodeDecoder::decode_into`].
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError>;
}

/// Byte output with overflow reported as [`DecodeError::BufferTooSmall`].
pub(crate) struct ByteOut<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> ByteOut<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        ByteOut { buf, len: 0 }
    }

    pub(crate) fn push(&mut self, b: u8) -> Result<(), DecodeError> {
        *self
            .buf
            .get_mut(self.len)
            .ok_or(DecodeError::BufferTooSmall)? = b;
        self.len += 1;
        Ok(())
    }

    pub(crate) fn extend(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        bytes.iter().try_for_each(|&b| self.push(b))
    }

    /// Drops trailing `byte`s written after position `start`.
    pub(crate) fn trim_trailing(&mut self, start: usize, byte: u8) {
        while self.len > start && self.buf[self.len - 1] == byte {
            self.len -= 1;
        }
    }

    /// In the bytes written after `start`, replaces `%%` with `%` and a single
    /// `%` with `fnc1` (QR Code alphanumeric mode in GS1 or FNC1 mode).
    pub(crate) fn replace_percent_with_fnc1(&mut self, start: usize, fnc1: u8) {
        let (mut r, mut w) = (start, start);
        while r < self.len {
            let b = self.buf[r];
            if b == b'%' {
                if r + 1 < self.len && self.buf[r + 1] == b'%' {
                    self.buf[w] = b'%';
                    r += 2;
                } else {
                    self.buf[w] = fnc1;
                    r += 1;
                }
            } else {
                self.buf[w] = b;
                r += 1;
            }
            w += 1;
        }
        self.len = w;
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn finish(self, identifier: Identifier) -> Decoded {
        Decoded {
            len: self.len,
            identifier,
        }
    }
}

/// The modules of a linear symbol with light modules trimmed from both ends.
pub(crate) fn linear_row(symbol: Encoded, modules: &[bool]) -> Result<&[bool], DecodeError> {
    let Encoded::Linear { len, .. } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let row = modules.get(..len).ok_or(DecodeError::NotFound)?;
    let start = row.iter().position(|&m| m).ok_or(DecodeError::NotFound)?;
    let end = row.iter().rposition(|&m| m).map_or(start, |e| e + 1);
    Ok(&row[start..end])
}
