//! Generate a PNG and an SVG for every symbology, plus an `index.html` that
//! shows them side by side, so they can be checked by eye or with a decoder.
//! Not part of the library; run with the `image` feature:
//!
//! ```sh
//! cargo run --example gen_all --features image
//! ```
//!
//! Output goes to `generated_barcodes/` (gitignored).

use std::fmt::Write as _;

use barcodes::common::errors::EncodeError;
use barcodes::common::traits::BarcodeEncoder;
use barcodes::common::types::{BarcodeOutput, Encoded, LinearBarcode, MatrixBarcode};
use barcodes::ean_upc::{
    addon::{Ean2, Ean5},
    ean8::Ean8,
    ean13::Ean13,
    upca::UpcA,
    upce::UpcE,
};
use barcodes::gs1::databar::{DataBar, DataBarLimited, DataBarStacked, DataBarStackedOmni};
use barcodes::gs1::databar_expanded::{DataBarExpanded, DataBarExpandedStacked};
use barcodes::gs1::{AiSegment, MAX_SEGMENTS, gs1_128::Gs1_128, parse_element_string};
use barcodes::linear::{
    codabar::Codabar,
    code39::Code39,
    code93::Code93,
    code128::Code128,
    itf::{Itf, Itf14},
};
use barcodes::postal::{imb::Imb, rm4scc::Rm4scc};
use barcodes::twod::aztec::{Aztec, Gs1Aztec};
use barcodes::twod::datamatrix::{DataMatrix, Gs1DataMatrix, Shape};
use barcodes::twod::pdf417::Pdf417;
use barcodes::twod::qrcode::{Gs1QrCode, QrCode};

const OUT_DIR: &str = "generated_barcodes";

/// The raw GS1 element string from the KOPLER example (GS = 0x1D).
const KOPLER: &str = "90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111";

/// Collected entries for `index.html`: (section, name, input description).
struct Gallery {
    entries: Vec<(&'static str, String, String)>,
    section: &'static str,
}

impl Gallery {
    /// Writes `out` as `{name}.png` and `{name}.svg` and records it.
    fn write(
        &mut self,
        name: &str,
        input: &str,
        out: Result<BarcodeOutput, EncodeError>,
        module: u32,
    ) {
        match out {
            Ok(out) => {
                let img = out.to_image(module);
                img.save(format!("{OUT_DIR}/{name}.png")).unwrap();
                std::fs::write(format!("{OUT_DIR}/{name}.svg"), out.to_svg_string()).unwrap();
                let dims = match &out {
                    BarcodeOutput::Linear(lb) => format!("{} modules", lb.bars.len()),
                    BarcodeOutput::Matrix(mb) => format!("{}x{} modules", mb.width, mb.height),
                };
                println!("  OK   {name:<24} {dims}");
                self.entries
                    .push((self.section, name.to_string(), format!("{input} ({dims})")));
            }
            Err(e) => println!("  FAIL {name:<24} {e:?}"),
        }
    }

    fn save<E: BarcodeEncoder<Input = str>>(&mut self, name: &str, data: &str, module: u32) {
        self.write(name, &format!("{data:?}"), E::encode(data), module);
    }

    /// For APIs outside `BarcodeEncoder`: `encode` writes into a buffer.
    fn save_with(
        &mut self,
        name: &str,
        input: &str,
        module: u32,
        encode: impl Fn(&mut [bool]) -> Result<Encoded, EncodeError>,
    ) {
        let mut buf = vec![false; 200_000];
        let out = encode(&mut buf).map(|r| match r {
            Encoded::Linear { len, height } => BarcodeOutput::Linear(LinearBarcode {
                bars: buf[..len].to_vec(),
                height,
                text: None,
            }),
            Encoded::Matrix { width, height } => BarcodeOutput::Matrix(MatrixBarcode {
                modules: buf[..width * height]
                    .chunks(width)
                    .map(<[bool]>::to_vec)
                    .collect(),
                width,
                height,
            }),
        });
        self.write(name, input, out, module);
    }
}

fn main() {
    std::fs::create_dir_all(OUT_DIR).unwrap();
    println!("Generating barcodes into {OUT_DIR}/ ...\n");
    let mut g = Gallery {
        entries: Vec::new(),
        section: "",
    };
    let mut segs = [AiSegment::default(); MAX_SEGMENTS];
    let n = parse_element_string(KOPLER, &mut segs).unwrap();
    let kopler = &segs[..n];

    g.section = "Retail";
    println!("[{}]", g.section);
    g.save::<Ean13>("ean13", "5901234123457", 3);
    g.save::<Ean8>("ean8", "96385074", 3);
    g.save::<UpcA>("upca", "03600029145", 3);
    g.save::<UpcE>("upce", "01234505", 3);
    g.save::<UpcE>("upce_7_digits", "1123450", 3);
    g.save::<Ean2>("ean2", "05", 3);
    g.save::<Ean5>("ean5", "52495", 3);

    g.section = "Linear";
    println!("\n[{}]", g.section);
    g.save::<Code128>("code128", "Hello128", 2);
    g.save::<Code128>("code128_mixed", "abc\tdef 1234567890", 2);
    g.save::<Code39>("code39", "CODE39", 2);
    g.save::<Code93>("code93", "CODE93", 2);
    g.save::<Codabar>("codabar", "40156", 2);
    g.save::<Itf>("itf", "1234567890", 2);
    g.save::<Itf14>("itf14", "1540014128876", 2);

    g.section = "GS1";
    println!("\n[{}]", g.section);
    g.save::<Gs1_128>("gs1_128", "(01)09501101530003(17)291031(10)ABC123", 2);
    g.save_with("gs1_128_kopler", "KOPLER element string", 2, |b| {
        Gs1_128::encode_segments_into(kopler, b)
    });
    g.save::<DataBar>("databar_omni", "0950110153001", 3);
    g.save::<DataBarStacked>("databar_stacked", "0950110153001", 4);
    g.save::<DataBarStackedOmni>("databar_stacked_omni", "0950110153001", 3);
    g.save::<DataBarLimited>("databar_limited", "1501234567890", 3);
    g.save::<DataBarExpanded>(
        "databar_expanded",
        "(01)98898765432106(3202)012345(15)991231",
        2,
    );
    g.save::<DataBarExpandedStacked>(
        "databar_expanded_stacked",
        "(01)98898765432106(3202)012345(15)991231(10)ABC123",
        2,
    );
    g.save_with(
        "databar_expanded_stacked_3cols",
        "same input, 3 columns",
        2,
        |b| {
            let mut s = [AiSegment::default(); MAX_SEGMENTS];
            let n = barcodes::gs1::parse_parenthesized(
                "(01)98898765432106(3202)012345(15)991231(10)ABC123",
                &mut s,
            )?;
            DataBarExpandedStacked::encode_segments_into(&s[..n], 3, b)
        },
    );
    g.save_with("gs1_datamatrix_kopler", "KOPLER element string", 5, |b| {
        Gs1DataMatrix::encode_segments_into(kopler, b)
    });
    g.save_with("gs1_qr_kopler", "KOPLER element string", 5, |b| {
        Gs1QrCode::encode_segments_into(kopler, b)
    });
    g.save_with("gs1_aztec_kopler", "KOPLER element string", 5, |b| {
        Gs1Aztec::encode_segments_into(kopler, b)
    });

    g.section = "2D";
    println!("\n[{}]", g.section);
    g.save::<QrCode>("qr_code", "https://crates.io/crates/barcodes", 4);
    let long_text: String = (0..1200).map(|i| (b'A' + (i % 26) as u8) as char).collect();
    g.save::<QrCode>("qr_code_large", &long_text, 2);
    g.save::<DataMatrix>("datamatrix", "Hello DataMatrix 2026", 5);
    g.save_with(
        "datamatrix_rectangle",
        "\"Hello DM\", Shape::Rectangle",
        5,
        |b| DataMatrix::encode_into_with_shape("Hello DM", Shape::Rectangle, b),
    );
    let dm_text: String = (0..1500).map(|i| (b'a' + (i % 26) as u8) as char).collect();
    g.save::<DataMatrix>("datamatrix_144x144", &dm_text, 2);
    g.save::<Pdf417>("pdf417", "PDF417 test payload, larger data works too!", 2);
    let digits: String = (0..600).map(|i| (b'0' + (i % 10) as u8) as char).collect();
    g.save::<Pdf417>("pdf417_digits", &digits, 2);
    g.save::<Aztec>("aztec", "HELLO AZTEC 2026", 5);
    let az_text: String = (0..1800).map(|i| (b'!' + (i % 90) as u8) as char).collect();
    g.save::<Aztec>("aztec_32_layers", &az_text, 2);

    g.section = "Postal";
    println!("\n[{}]", g.section);
    g.save::<Imb>("imb", "01234567094987654321-01234567891", 3);
    g.save::<Rm4scc>("rm4scc", "SN34RD1A", 3);

    let mut html = String::from(
        "<!doctype html><meta charset=\"utf-8\"><title>barcodes gallery</title>\
         <style>body{font:14px system-ui,sans-serif;margin:16px;background:#f4f4f4}\
         figure{display:inline-block;vertical-align:top;margin:8px;padding:8px;background:#fff;border:1px solid #ccc}\
         figcaption{font-size:12px;max-width:420px;word-break:break-all}img{max-width:420px;display:block;margin:4px 0}</style>",
    );
    let mut section = "";
    for (sec, name, input) in &g.entries {
        if *sec != section {
            section = sec;
            let _ = write!(html, "<h2>{section}</h2>");
        }
        let _ = write!(
            html,
            "<figure><img src=\"{name}.png\" alt=\"{name} PNG\"><img src=\"{name}.svg\" alt=\"{name} SVG\">\
             <figcaption><b>{name}</b><br>{}</figcaption></figure>",
            input.replace('<', "&lt;").replace('\t', "\\t")
        );
    }
    std::fs::write(format!("{OUT_DIR}/index.html"), html).unwrap();
    println!(
        "\nDone: {} symbols. Open {OUT_DIR}/index.html (PNG above, SVG below each one).",
        g.entries.len()
    );
}
