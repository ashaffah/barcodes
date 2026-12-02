//! Postal barcode encoders.
//!
//! - [`imb`]    — USPS Intelligent Mail Barcode (IMb)
//! - [`rm4scc`] — Royal Mail 4-State Customer Code (RM4SCC)
#![forbid(unsafe_code)]

mod decode;
pub mod imb;
mod imb_table;
pub mod rm4scc;
