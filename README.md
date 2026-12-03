# Barcodes

[![Crates.io](https://img.shields.io/crates/v/barcodes.svg)](https://crates.io/crates/barcodes)
[![Docs.rs](https://docs.rs/barcodes/badge.svg)](https://docs.rs/barcodes)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-edition_2024-orange.svg)]()

A **universal bar/QR code generation library** for Rust, supporting many symbologies.  
Zero external dependencies, pure `no_std`, and **zero heap allocation** by default.

## Features

- **Zero heap allocation** by default — encoders write into a caller-provided
  `&mut [bool]` buffer via [`encode_into`](#zero-allocation-core); pure `no_std`,
  no `alloc` required
- Zero external dependencies (default)
- Optional `alloc` feature for owned-output convenience (`encode()` +
  `to_svg_string()`)
- Optional image output (PNG, GIF, WebP) via `image` feature
- Supports 25+ barcode symbologies and GS1 variants: linear, 2D, and postal
- Decoders for every supported symbology, from module grids or grayscale images

## Installation

Add `barcodes` to your `Cargo.toml`.

**Default (pure `no_std`, zero allocation):**

```toml
[dependencies]
barcodes = "0.3"
```

**With owned output + SVG string convenience (`alloc`):**

```toml
[dependencies]
barcodes = { version = "0.3", features = ["alloc"] }
```

**With image output (PNG/GIF/WebP — implies `std`):**

```toml
[dependencies]
barcodes = { version = "0.3", features = ["image"] }
```

## Zero-allocation core

Every encoder implements
[`BarcodeEncoder::encode_into`](https://docs.rs/barcodes/latest/barcodes/common/traits/trait.BarcodeEncoder.html),
which writes the symbol's modules into a caller-provided buffer and returns an
`Encoded` describing the written region — no heap, no `alloc`:

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::common::types::Encoded;
use barcodes::ean_upc::ean13::Ean13;

let mut buf = [false; 128]; // stack buffer, one bool per module
let Encoded::Linear { len, height } = Ean13::encode_into("5901234123457", &mut buf).unwrap()
else { unreachable!() };

let bars = &buf[..len]; // true = dark module, false = light
assert_eq!(bars.len(), 95);
let _ = height;
```

2D symbologies return `Encoded::Matrix { width, height }`; their modules fill
`buf[..width * height]` in row-major order.

Render to SVG without allocating via [`common::svg`](https://docs.rs/barcodes/latest/barcodes/common/svg/index.html),
which streams into any `core::fmt::Write` sink.

> The `alloc` feature adds the convenience `Encoder::encode()` (returning an
> owned `BarcodeOutput`) and `.to_svg_string()`. The examples below use it.

> **Upgrading from 0.1.x?** `encode()` / `to_svg_string()` now live behind the
> `alloc` feature. Enable `features = ["alloc"]` to keep the old code unchanged,
> or switch to the zero-allocation `encode_into` shown above. See
> [CHANGELOG.md](CHANGELOG.md#migration-from-01x).

## Decoding

Every encoder type also implements
[`BarcodeDecoder`](https://docs.rs/barcodes/latest/barcodes/common/decode/trait.BarcodeDecoder.html).
It reads a symbol back from its modules, in the layout `encode_into` writes,
and writes the data into a caller-provided byte buffer. Decoders do not
allocate either.

```rust
use barcodes::common::decode::BarcodeDecoder;
use barcodes::common::traits::BarcodeEncoder;
use barcodes::twod::datamatrix::Gs1DataMatrix;

let mut buf = [false; 144 * 144];
let symbol = Gs1DataMatrix::encode_into("(01)12345678901231(10)ABC123", &mut buf).unwrap();

let mut out = [0u8; 64];
let decoded = Gs1DataMatrix::decode_into(symbol, &buf, &mut out).unwrap();
assert_eq!(decoded.identifier.as_str(), "]d2");
assert_eq!(&out[..decoded.len], b"011234567890123110ABC123");
```

The result carries the AIM symbology identifier (ISO/IEC 15424), such as
`]E0` for EAN-13 or `]d2` for GS1 DataMatrix. GS1 data uses GS (`0x1D`) as the
separator, so it can be passed to `gs1::parse_element_string`. QR Code, Data
Matrix, Aztec Code and PDF417 correct damaged codewords with Reed-Solomon.
Data after an ECI is returned as raw bytes, without character set conversion.

Every type also implements
[`ImageDecoder`](https://docs.rs/barcodes/latest/barcodes/common/decode/trait.ImageDecoder.html),
which reads the symbol from an 8-bit grayscale image:

```rust
use barcodes::common::decode::{ImageDecoder, ImageView};
use barcodes::ean_upc::ean13::Ean13;

// `pixels`: one byte per pixel, row by row (for example `to_luma8()` of the
// `image` crate).
let image = ImageView::new(&pixels, width, height).unwrap();
let mut out = [0u8; 64];
let decoded = Ean13::decode_image(&image, &mut out).unwrap();
```

The symbol can be anywhere in the image, dark on light or light on dark,
with uneven lighting. QR Code, Data Matrix and Aztec Code are found at any
angle and with moderate perspective; linear symbols, PDF417, the postal
symbols and stacked DataBar near any quarter turn (long linear symbols only
slightly tilted, stacked DataBar on a plain background). One symbol is
decoded per call.

## Supported symbologies

Every symbology has an encoder and a decoder. The last column is the AIM
symbology identifier the decoder reports for plain data; the modifier changes
with an ECI, FNC1 or structured append (for example `]Q2` for QR Code with an
ECI). ISO/IEC 15424 defines no identifier for the postal symbols, so they
report `]X0`.

| Symbology                           | Module                            | Decoder identifier |
| ----------------------------------- | --------------------------------- | ------------------ |
| QR Code (Model 2)                   | `barcodes::twod::qrcode`          | `]Q1`              |
| EAN-13                              | `barcodes::ean_upc::ean13`        | `]E0`              |
| EAN-8                               | `barcodes::ean_upc::ean8`         | `]E4`              |
| UPC-A                               | `barcodes::ean_upc::upca`         | `]E0`              |
| UPC-E                               | `barcodes::ean_upc::upce`         | `]E0`              |
| EAN-2 and EAN-5 add-ons             | `barcodes::ean_upc::addon`        | `]E1`, `]E2`       |
| Code 128 (A/B/C)                    | `barcodes::linear::code128`       | `]C0`              |
| Code 39                             | `barcodes::linear::code39`        | `]A0`              |
| Code 93                             | `barcodes::linear::code93`        | `]G0`              |
| Codabar (NW-7)                      | `barcodes::linear::codabar`       | `]F0`              |
| ITF (Interleaved 2 of 5)            | `barcodes::linear::itf`           | `]I0`              |
| ITF-14                              | `barcodes::linear::itf`           | `]I1`              |
| GS1-128                             | `barcodes::gs1::gs1_128`          | `]C1`              |
| GS1 DataBar Omnidirectional         | `barcodes::gs1::databar`          | `]e0`              |
| GS1 DataBar Stacked                 | `barcodes::gs1::databar`          | `]e0`              |
| GS1 DataBar Stacked Omnidirectional | `barcodes::gs1::databar`          | `]e0`              |
| GS1 DataBar Limited                 | `barcodes::gs1::databar`          | `]e0`              |
| GS1 DataBar Expanded                | `barcodes::gs1::databar_expanded` | `]e0`              |
| GS1 DataBar Expanded Stacked        | `barcodes::gs1::databar_expanded` | `]e0`              |
| GS1 DataMatrix                      | `barcodes::twod::datamatrix`      | `]d2`              |
| GS1 QR Code                         | `barcodes::twod::qrcode`          | `]Q3`              |
| GS1 Aztec Code                      | `barcodes::twod::aztec`           | `]z1`              |
| PDF417                              | `barcodes::twod::pdf417`          | `]L2`              |
| Data Matrix (ECC 200)               | `barcodes::twod::datamatrix`      | `]d1`              |
| Aztec Code                          | `barcodes::twod::aztec`           | `]z0`              |
| USPS Intelligent Mail (IMb)         | `barcodes::postal::imb`           | `]X0`              |
| Royal Mail RM4SCC                   | `barcodes::postal::rm4scc`        | `]X0`              |

## Usage

### QR Code

QR implements [`BarcodeEncoder`](#zero-allocation-core) like every other
symbology, so the uniform zero-allocation API works too (defaults: ECC Medium,
automatic version and mask):

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::common::types::Encoded;
use barcodes::twod::qrcode::QrCode;

let mut buf = [false; 177 * 177]; // fits the largest QR (version 40)
let Encoded::Matrix { width, height } =
    QrCode::encode_into("https://example.com", &mut buf).unwrap()
else { unreachable!() };
// buf[y * width + x] == true → dark module
let _ = height;
```

Use `encode_text` directly when you need to control the error-correction level,
version range, or mask:

```rust
use barcodes::twod::qrcode::{QrCode, QrCodeEcc, Version, EncodeTextOptions};

let mut outbuffer = vec![0u8; Version::MAX.buffer_len()];
let mut tempbuffer = vec![0u8; Version::MAX.buffer_len()];

let qr = QrCode::encode_text(
    "Hello, World!",
    &mut tempbuffer,
    &mut outbuffer,
    EncodeTextOptions {
        ecl: QrCodeEcc::Low,
        minversion: Version::MIN,
        maxversion: Version::MAX,
        mask: None,
        boostecl: true,
    },
).unwrap();

println!("Version: {}", qr.version().value());
```

### EAN-13

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::ean13::Ean13;

// 13 digits (check digit validated) or 12 digits (check digit auto-computed)
let output = Ean13::encode("5901234123457").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### UPC-A

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::upca::UpcA;

let output = UpcA::encode("012345678905").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Code 128

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::code128::Code128;

let output = Code128::encode("Hello, World!").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Code 39

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::code39::Code39;

let output = Code39::encode("HELLO WORLD").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Code 93

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::code93::Code93;

let output = Code93::encode("CODE93").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Codabar (NW-7)

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::codabar::Codabar;

// Digits and -$:/.+ ; A/B start/stop guards are added automatically
let output = Codabar::encode("1234567").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### ITF (Interleaved 2 of 5)

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::itf::Itf;

let output = Itf::encode("12345678").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### GS1-128

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::gs1::gs1_128::Gs1_128;

let output = Gs1_128::encode("(01)12345678901231(10)ABC123").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### GS1 element strings

Parse the raw data a scanner returns (no parentheses, GS `0x1D` after each
variable-length AI) and write it back. Neither function allocates; `String` is
used here only to collect the output.

```rust
use barcodes::gs1::{AiSegment, MAX_SEGMENTS, parse_element_string, write_element_string};

let raw = "90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111";
let mut segments = [AiSegment::default(); MAX_SEGMENTS];
let n = parse_element_string(raw, &mut segments).unwrap();
for seg in &segments[..n] {
    println!("({}) {}", seg.ai, seg.data); // (90) NIE-CONTOH, (10) B-CONTOH, (17) 291031, ...
}

let mut out = String::new();
write_element_string(&segments[..n], &mut out).unwrap();
assert_eq!(out, raw);
```

`parse_parenthesized` reads the `(01)...(10)...` form into the same `AiSegment`
array.

### GS1 DataMatrix, GS1 QR Code and GS1 Aztec Code

`Gs1DataMatrix`, `Gs1QrCode` and `Gs1Aztec` (in `barcodes::twod::aztec`) take
parenthesized input like `Gs1_128`, or segments from `parse_element_string`
through `encode_segments_into`:

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::gs1::{AiSegment, MAX_SEGMENTS, parse_element_string};
use barcodes::twod::datamatrix::Gs1DataMatrix;
use barcodes::twod::qrcode::Gs1QrCode;

let output = Gs1DataMatrix::encode("(01)12345678901231(17)291031(10)ABC123").unwrap();
let svg = output.to_svg_string();
println!("{svg}");

let raw = "90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111";
let mut segments = [AiSegment::default(); MAX_SEGMENTS];
let n = parse_element_string(raw, &mut segments).unwrap();
let mut buf = [false; 177 * 177];
let encoded = Gs1QrCode::encode_segments_into(&segments[..n], &mut buf).unwrap();
println!("{encoded:?}");
```

### EAN-8

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::ean8::Ean8;

let output = Ean8::encode("96385074").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### UPC-E

Input is 6 digits (number system 0), 7 digits (number system 0 or 1 and the
6 digits) or 8 digits (with the check digit, which is verified). The 6 digits
must be the zero-suppressed form of a UPC-A number.

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::upce::UpcE;

let output = UpcE::encode("04252614").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### ITF-14

13 digits (the check digit is computed) or 14 digits (verified). The result is a
matrix that already contains the bearer bar box and quiet zones:

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::linear::itf::Itf14;

let output = Itf14::encode("1234567890123").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### EAN-2 and EAN-5 add-ons

The add-on is encoded on its own; print it to the right of the EAN-13, UPC-A or
UPC-E symbol with a gap of light modules (Zint uses 7 to 12, or 9 to 12 after
UPC-A):

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::addon::{Ean2, Ean5};

let issue = Ean2::encode("05").unwrap().to_svg_string();
let price = Ean5::encode("52495").unwrap().to_svg_string();
println!("{issue}\n{price}");
```

### GS1 DataBar Omnidirectional

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::gs1::databar::DataBar;

let output = DataBar::encode("0950110153001").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### GS1 DataBar Stacked, Stacked Omnidirectional and Limited

The same GTIN input as `DataBar`. Stacked and Stacked Omnidirectional return a
matrix with the rows and separator rows at their specified heights. Limited
needs indicator digit 0 or 1:

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::gs1::databar::{DataBarLimited, DataBarStacked, DataBarStackedOmni};

let stacked = DataBarStacked::encode("0950110153001").unwrap().to_svg_string();
let omni = DataBarStackedOmni::encode("0950110153001").unwrap().to_svg_string();
let limited = DataBarLimited::encode("1501234567890").unwrap().to_svg_string();
println!("{stacked}\n{omni}\n{limited}");
```

### GS1 DataBar Expanded and Expanded Stacked

Any GS1 element string up to 74 numeric or 41 alphanumeric characters.
`DataBarExpandedStacked::encode` uses 2 columns (4 segments) per row;
`encode_segments_into` takes the column count (1 to 11):

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::gs1::databar_expanded::{DataBarExpanded, DataBarExpandedStacked};

let input = "(01)98898765432106(3202)012345(15)991231(10)ABC123";
let expanded = DataBarExpanded::encode(input).unwrap().to_svg_string();
let stacked = DataBarExpandedStacked::encode(input).unwrap().to_svg_string();
println!("{expanded}\n{stacked}");
```

### PDF417

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::twod::pdf417::Pdf417;

let output = Pdf417::encode("Hello, PDF417!").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Data Matrix

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::twod::datamatrix::DataMatrix;

let output = DataMatrix::encode("Hello DM").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

Sizes go up to 144×144. Square symbols are the default; pass a `Shape` to allow
rectangular ones:

```rust
use barcodes::common::types::Encoded;
use barcodes::twod::datamatrix::{DataMatrix, Shape};

let mut buf = [false; 16 * 48];
let r = DataMatrix::encode_into_with_shape("Hello DM", Shape::Rectangle, &mut buf).unwrap();
assert_eq!(r, Encoded::Matrix { width: 32, height: 8 });
```

### Aztec Code

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::twod::aztec::Aztec;

let output = Aztec::encode("HELLO AZTEC").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### USPS Intelligent Mail Barcode (IMb)

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::postal::imb::Imb;

let output = Imb::encode("01234567094987654321").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

### Royal Mail RM4SCC

```rust
use barcodes::common::traits::BarcodeEncoder;
use barcodes::postal::rm4scc::Rm4scc;

let output = Rm4scc::encode("EC1A1BB").unwrap();
let svg = output.to_svg_string();
println!("{svg}");
```

## Image Output

Enable the `image` feature to generate raster images (PNG, GIF, WebP). Linear
symbols get an 11-module quiet zone on every side and matrix symbols a
4-module one, the same as the SVG output.

```rust
// Requires `image` feature enabled
use barcodes::common::traits::BarcodeEncoder;
use barcodes::ean_upc::ean13::Ean13;

let output = Ean13::encode("5901234123457").unwrap();
let img = output.to_image(2); // module_size = 2px
img.save("ean13.png").unwrap();
```

For QR Code:

```rust
use barcodes::twod::qrcode::{QrCode, QrCodeEcc, Version, EncodeTextOptions};

let mut outbuffer = vec![0u8; Version::MAX.buffer_len()];
let mut tempbuffer = vec![0u8; Version::MAX.buffer_len()];

let qr = QrCode::encode_text(
    "Hello, World!",
    &mut tempbuffer,
    &mut outbuffer,
    EncodeTextOptions {
        ecl: QrCodeEcc::Low,
        minversion: Version::MIN,
        maxversion: Version::MAX,
        mask: None,
        boostecl: true,
    },
).unwrap();

let img = qr.to_image(4); // module_size = 4px
img.save("qrcode.png").unwrap();
```

## `no_std` and features

This library is pure `no_std` by default and performs **no heap allocation** —
the default build does not even link `alloc`, so any accidental allocation is a
compile error.

| Feature     | Adds                                                  | Implies |
| ----------- | ----------------------------------------------------- | ------- |
| _(default)_ | zero-alloc `encode_into` + `core::fmt::Write` SVG     | —       |
| `alloc`     | owned `encode()` → `BarcodeOutput`, `to_svg_string()` | —       |
| `std`       | `std::error::Error` for `EncodeError`, `DecodeError`  | `alloc` |
| `image`     | raster output `to_image()` (PNG/GIF/WebP)             | `std`   |

## Modules Overview

| Module              | Description                                      |
| ------------------- | ------------------------------------------------ |
| `barcodes::common`  | Shared traits, types, errors, and output helpers |
| `barcodes::ean_upc` | EAN-13, EAN-8, UPC-A, UPC-E, EAN-2/EAN-5 add-ons |
| `barcodes::linear`  | Code 128, Code 39, Code 93, Codabar, ITF, ITF-14 |
| `barcodes::gs1`     | GS1-128, GS1 DataBar family, element strings     |
| `barcodes::twod`    | PDF417, Data Matrix, Aztec Code, QR Code         |
| `barcodes::postal`  | USPS IMb, Royal Mail RM4SCC                      |

`barcodes::qrcode` still works and points to the same module as
`barcodes::twod::qrcode`.

## Contributing

Contributions are welcome! To get started:

1. Fork the repo
2. Create a feature branch
3. Run `cargo test` and `cargo clippy`
4. Submit a pull request

## License

MIT — see [LICENSE](LICENSE) for details.
