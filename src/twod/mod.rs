//! Two-dimensional barcode encoders.
//!
//! - [`pdf417`]    — PDF417 (stacked 2D barcode)
//! - [`datamatrix`] — Data Matrix ECC 200
//! - [`aztec`]     — Aztec Code
//! - [`qrcode`]    — QR Code
#![forbid(unsafe_code)]

pub mod aztec;
mod aztec_decode;
mod aztec_detect;
pub mod datamatrix;
mod datamatrix_decode;
mod datamatrix_detect;
pub mod pdf417;
mod pdf417_decode;
mod pdf417_detect;
mod pdf417_table;
pub mod qrcode;
mod qrcode_decode;
mod qrcode_detect;
