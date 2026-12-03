//! # barcodes
//!
//! A universal bar/QR code generation library supporting many symbologies.
//!
//! ## Zero-allocation core
//!
//! By default the crate is pure `no_std` and performs **no heap allocation**.
//! Encoders write their module data into a caller-provided `&mut [bool]` buffer
//! via [`BarcodeEncoder::encode_into`](common::traits::BarcodeEncoder::encode_into).
//!
//! Enable the optional `alloc` feature for the convenience
//! [`BarcodeEncoder::encode`](common::traits::BarcodeEncoder::encode) method
//! (returns an owned [`BarcodeOutput`](common::types::BarcodeOutput)) and SVG
//! string rendering.  The `image` feature (implies `std`) adds raster output.
//!
//! ## Decoding
//!
//! Every encoder type also implements
//! [`BarcodeDecoder`](common::decode::BarcodeDecoder), which reads a symbol
//! back from its modules into a byte buffer, and
//! [`ImageDecoder`](common::decode::ImageDecoder), which reads it from a
//! grayscale image. Neither allocates. See [`common::decode`].
//!
//! ## Modules
//!
//! - [`common`]  — shared traits, types, errors, and output helpers
//! - [`ean_upc`] — EAN-13, EAN-8, UPC-A, UPC-E, EAN-2/EAN-5 add-on encoders and decoders
//! - [`linear`]  — Code 128, Code 39, Code 93, Codabar, ITF, ITF-14 encoders and decoders
//! - [`gs1`]     — GS1-128 and GS1 DataBar family encoders and decoders, GS1 element strings
//! - [`twod`]    — PDF417, Data Matrix, Aztec Code, QR Code encoders and decoders
//! - [`postal`]  — USPS IMb and Royal Mail RM4SCC encoders and decoders
#![forbid(unsafe_code)]
#![no_std]
// Some docs link to items that exist only with the `alloc` or `image`
// feature. Those links are checked by `cargo doc --all-features` (also what
// docs.rs builds); without the features they cannot resolve.
#![cfg_attr(
    not(all(feature = "alloc", feature = "image")),
    allow(rustdoc::broken_intra_doc_links)
)]

#[cfg(feature = "alloc")]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod common;
pub mod ean_upc;
pub mod gs1;
pub mod linear;
pub mod postal;
pub mod twod;

/// QR Code encoder. Same module as [`twod::qrcode`], kept at this path for
/// code written against 0.2.4 and earlier.
pub use twod::qrcode;
