//! SVG rendering convenience for the owned [`BarcodeOutput`] (requires `alloc`).
#![forbid(unsafe_code)]

use alloc::string::String;
use core::fmt::Write;

use super::svg;
use super::types::BarcodeOutput;

impl BarcodeOutput {
    /// Render this barcode as an SVG string.
    ///
    /// For linear barcodes a module is 2 px wide and the bars are
    /// [`LinearBarcode::height`](super::types::LinearBarcode) modules high. For
    /// matrix barcodes each module is rendered as a 4 × 4 px square. The quiet
    /// zone on every side is 11 modules for linear and 4 modules for matrix
    /// barcodes. Linear barcodes with a `text` label render it centered beneath
    /// the bars.
    ///
    /// This is a thin `alloc` wrapper over the allocation-free writers in
    /// [`crate::common::svg`].
    ///
    /// # Example
    ///
    /// ```rust
    /// use barcodes::ean_upc::ean13::Ean13;
    /// use barcodes::common::traits::BarcodeEncoder;
    ///
    /// let svg = Ean13::encode("5901234123457").unwrap().to_svg_string();
    /// assert!(svg.starts_with("<svg "));
    /// ```
    pub fn to_svg_string(&self) -> String {
        let mut out = String::new();
        // Writing into a String is infallible.
        match self {
            BarcodeOutput::Linear(lb) => {
                let _ = svg::write_linear(&lb.bars, lb.height, &mut out);
                if let Some(ref text) = lb.text {
                    let _ = write_caption(&mut out, &lb.bars, lb.height, text);
                }
            }
            BarcodeOutput::Matrix(mb) => {
                for row in &mb.modules {
                    debug_assert_eq!(row.len(), mb.width);
                }
                let modules = mb.modules.concat();
                let _ = svg::write_matrix(&modules, mb.width, &mut out);
            }
        }
        out
    }
}

/// Append a centered caption to a linear SVG (before the closing `</svg>`).
fn write_caption(out: &mut String, bars: &[bool], height: u32, text: &str) -> core::fmt::Result {
    let quiet = svg::LINEAR_QUIET_MODULES * svg::BAR_WIDTH;
    let total_width = bars.len() as u32 * svg::BAR_WIDTH + 2 * quiet;
    let total_height = height * svg::BAR_WIDTH + 2 * quiet;
    // Baseline inside the bottom quiet zone, clear of the bars.
    let text_y = total_height - 6;
    // Re-open by trimming the closing tag written by `write_linear`.
    let closing = "</svg>";
    if out.ends_with(closing) {
        out.truncate(out.len() - closing.len());
    }
    write!(
        out,
        r#"<text x="{}" y="{text_y}" font-family="monospace" font-size="12" text-anchor="middle" fill="black">{text}</text></svg>"#,
        total_width / 2,
    )
}
