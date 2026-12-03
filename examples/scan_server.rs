//! A small HTTP server for trying the image decoders from a phone.
//!
//! Run it with `cargo run --release --example scan_server` and open the
//! printed address on a phone in the same network. The page takes a photo
//! (or picks one), or reads frames from the live camera, draws them into a
//! canvas, converts them to grayscale in the browser and posts the raw
//! pixels here; the symbologies' `ImageDecoder`s are tried and the results
//! are shown. The browser does the JPEG or HEIC decoding, so the server
//! needs no image library.
//!
//! Some browsers allow the live camera only on https pages (or localhost);
//! the page says so when the camera is not available. Then run
//! `python3 examples/scan_server_tls.py` as well and open the https address
//! it prints.
//!
//! An optional argument sets the port (default 8080).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::Instant;

use barcodes::common::decode::{DecodeError, Decoded, ImageDecoder, ImageView};

const PAGE: &str = include_str!("scan_server.html");
/// Largest image accepted, in pixels (the page scales photos down first).
const MAX_PIXELS: usize = 4096 * 4096;

type Reader = fn(&ImageView<'_>, &mut [u8]) -> Result<Decoded, DecodeError>;

fn readers() -> Vec<(&'static str, Reader)> {
    use barcodes::ean_upc::{addon, ean8, ean13, upce};
    use barcodes::gs1::{databar, databar_expanded};
    use barcodes::linear::{codabar, code39, code93, code128, itf};
    use barcodes::postal::{imb, rm4scc};
    use barcodes::twod::{aztec, datamatrix, pdf417, qrcode};
    vec![
        ("QR Code", <qrcode::QrCode as ImageDecoder>::decode_image),
        ("Data Matrix", datamatrix::DataMatrix::decode_image),
        ("Aztec Code", aztec::Aztec::decode_image),
        ("PDF417", pdf417::Pdf417::decode_image),
        ("EAN-13 / UPC-A", ean13::Ean13::decode_image),
        ("EAN-8", ean8::Ean8::decode_image),
        ("UPC-E", upce::UpcE::decode_image),
        ("EAN-5", addon::Ean5::decode_image),
        ("EAN-2", addon::Ean2::decode_image),
        ("Code 128 / GS1-128", code128::Code128::decode_image),
        ("Code 39", code39::Code39::decode_image),
        ("Code 93", code93::Code93::decode_image),
        ("Codabar", codabar::Codabar::decode_image),
        ("ITF-14", itf::Itf14::decode_image),
        ("ITF", itf::Itf::decode_image),
        ("GS1 DataBar", databar::DataBar::decode_image),
        ("GS1 DataBar Limited", databar::DataBarLimited::decode_image),
        (
            "GS1 DataBar Expanded",
            databar_expanded::DataBarExpanded::decode_image,
        ),
        ("GS1 DataBar Stacked", databar::DataBarStacked::decode_image),
        (
            "GS1 DataBar Stacked Omni",
            databar::DataBarStackedOmni::decode_image,
        ),
        (
            "GS1 DataBar Expanded Stacked",
            databar_expanded::DataBarExpandedStacked::decode_image,
        ),
        ("USPS IMb", imb::Imb::decode_image),
        ("Royal Mail RM4SCC", rm4scc::Rm4scc::decode_image),
    ]
}

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Tries the readers on the grayscale pixels; returns the JSON reply. With
/// `first`, stops at the first symbol found (for camera frames); without
/// `postal`, skips the 4-state postal readers, the slowest when nothing is
/// there.
fn decode_all(pixels: &[u8], width: usize, height: usize, first: bool, postal: bool) -> String {
    let Some(image) = ImageView::new(pixels, width, height) else {
        return r#"{"error":"bad image size"}"#.to_string();
    };
    let mut found = Vec::new();
    let mut out = vec![0u8; 8192];
    let total = Instant::now();
    for (name, read) in readers() {
        if !postal && (name == "USPS IMb" || name == "Royal Mail RM4SCC") {
            continue;
        }
        if first && !found.is_empty() {
            break;
        }
        let start = Instant::now();
        if let Ok(d) = read(&image, &mut out) {
            let data = &out[..d.len];
            // GS (0x1D) separates GS1 fields; show it visibly.
            let text = String::from_utf8_lossy(data).replace('\u{1d}', "<GS>");
            let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
            found.push(format!(
                r#"{{"format":{},"identifier":{},"text":{},"hex":"{}","ms":{}}}"#,
                json_string(name),
                json_string(d.identifier.as_str()),
                json_string(&text),
                hex,
                start.elapsed().as_millis()
            ));
        }
    }
    format!(
        r#"{{"width":{width},"height":{height},"ms":{},"results":[{}]}}"#,
        total.elapsed().as_millis(),
        found.join(",")
    )
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn handle(stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (mut length, mut width, mut height) = (0usize, 0usize, 0usize);
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h == "\r\n" {
            break;
        }
        let (k, v) = h.split_once(':').unwrap_or(("", ""));
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = v.parse().unwrap_or(0),
            "x-width" => width = v.parse().unwrap_or(0),
            "x-height" => height = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let mut stream = stream;
    match (method, path) {
        ("GET", "/") => respond(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            PAGE.as_bytes(),
        ),
        ("POST", p) if p == "/decode" || p.starts_with("/decode?") => {
            let query = p.split_once('?').map_or("", |(_, q)| q);
            let flag = |name: &str| query.split('&').any(|kv| kv == format!("{name}=1"));
            let (first, postal) = (flag("first"), !query.split('&').any(|kv| kv == "postal=0"));
            if width == 0 || height == 0 || width * height > MAX_PIXELS || length != width * height
            {
                return respond(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    br#"{"error":"bad image"}"#,
                );
            }
            let mut pixels = vec![0u8; length];
            reader.read_exact(&mut pixels)?;
            let reply = decode_all(&pixels, width, height, first, postal);
            if !first || !reply.contains("\"results\":[]") {
                println!("{width}x{height}: {reply}");
            }
            respond(&mut stream, "200 OK", "application/json", reply.as_bytes())
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

/// This machine's address on the local network: the source address the
/// system would use to reach a public address. A UDP "connect" only picks
/// the route; nothing is sent.
fn local_ip() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    match local_ip() {
        Some(ip) => println!("Open http://{ip}:{port}/ on a phone in the same network."),
        None => println!("Listening on port {port}."),
    }
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                if let Err(e) = handle(s) {
                    eprintln!("request failed: {e}");
                }
            }
            Err(e) => eprintln!("connection failed: {e}"),
        }
    }
    Ok(())
}
