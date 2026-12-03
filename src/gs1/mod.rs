//! GS1 barcode encoders.
//!
//! - [`gs1_128`] — GS1-128 (Code 128 with Application Identifiers)
//! - [`databar`] — GS1 DataBar Omnidirectional, Stacked, Stacked Omnidirectional, Limited
//! - [`databar_expanded`]: GS1 DataBar Expanded and Expanded Stacked
//! - [`element_string`]: parsing and writing GS1 element strings (AI data)
#![forbid(unsafe_code)]

pub mod databar;
mod databar_decode;
pub mod databar_expanded;
pub mod element_string;
pub mod gs1_128;

pub use element_string::{
    AiSegment, MAX_SEGMENTS, ai_length, fixed_data_length, parse_element_string,
    parse_parenthesized, write_element_string,
};
