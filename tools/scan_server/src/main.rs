//! A small HTTP and HTTPS server for trying the barcodes image decoders
//! from a phone.
//!
//! Run it with `cargo run --release` in this directory and open the printed
//! address on a phone in the same network. The page takes a photo (or picks
//! one), or reads frames from the live camera, draws them into a canvas,
//! converts them to grayscale in the browser and posts the raw pixels here;
//! the symbologies' `ImageDecoder`s are tried and the results are shown. The
//! browser does the JPEG or HEIC decoding, so the server needs no image
//! library.
//!
//! Some browsers offer the live camera only on https pages (or localhost),
//! so the same page is also served over https, with a self-signed
//! certificate made at start for this machine's local address. When the
//! camera is not available on the http page, the page moves to the https
//! one; the browser warns about the certificate first.
//!
//! Arguments: [http port, default 8080] [https port, default 8443].
//!
//! This is a separate crate so that its TLS dependencies stay out of the
//! library's builds.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, UdpSocket};
use std::sync::Arc;
use std::time::Instant;

use barcodes::common::decode::{DecodeError, Decoded, ImageDecoder, ImageView};

const PAGE: &str = include_str!("index.html");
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

fn respond(stream: &mut impl Write, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

/// Serves one request on `stream` (plain or TLS). The page learns the https
/// port so it can move there for the camera.
fn handle<S: Read + Write>(stream: S, https_port: u16) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
    );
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
    let page_path = path.split('?').next().unwrap_or("");
    match (method.as_str(), page_path) {
        ("GET", "/") => {
            let page = PAGE.replace("{{HTTPS_PORT}}", &https_port.to_string());
            respond(
                reader.get_mut(),
                "200 OK",
                "text/html; charset=utf-8",
                page.as_bytes(),
            )
        }
        ("POST", "/decode") => {
            let query = path.split_once('?').map_or("", |(_, q)| q);
            let has = |kv: &str| query.split('&').any(|x| x == kv);
            let (first, postal) = (has("first=1"), !has("postal=0"));
            if width == 0 || height == 0 || width * height > MAX_PIXELS || length != width * height
            {
                return respond(
                    reader.get_mut(),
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
            respond(
                reader.get_mut(),
                "200 OK",
                "application/json",
                reply.as_bytes(),
            )
        }
        _ => respond(
            reader.get_mut(),
            "404 Not Found",
            "text/plain",
            b"not found",
        ),
    }
}

/// This machine's address on the local network: the source address the
/// system would use to reach a public address. A UDP "connect" only picks
/// the route; nothing is sent.
fn local_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// TLS settings with a self-signed certificate for `ip`, localhost and
/// 127.0.0.1, made fresh at each start.
fn tls_config(ip: Option<IpAddr>) -> Result<Arc<rustls::ServerConfig>, Box<dyn std::error::Error>> {
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if let Some(ip) = ip {
        names.push(ip.to_string());
    }
    let certified = rcgen::generate_simple_self_signed(names)?;
    let cert = rustls::pki_types::CertificateDer::from(certified.cert.der().to_vec());
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certified.key_pair.serialize_der().into());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)?;
    Ok(Arc::new(config))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let http_port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(8080);
    let https_port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(8443);
    let ip = local_ip();
    let config = tls_config(ip)?;
    let http = TcpListener::bind(("0.0.0.0", http_port))?;
    let https = TcpListener::bind(("0.0.0.0", https_port))?;
    let host = ip.map_or("localhost".to_string(), |ip| ip.to_string());
    println!("Open http://{host}:{http_port}/ on a phone in the same network.");
    println!(
        "For the live camera the page moves to https://{host}:{https_port}/ (self-signed certificate)."
    );

    std::thread::spawn(move || {
        for stream in https.incoming() {
            let Ok(tcp) = stream else { continue };
            let config = config.clone();
            // One thread per connection: a browser checking the certificate
            // can leave a handshake hanging.
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else {
                    return;
                };
                let tls = rustls::StreamOwned::new(conn, tcp);
                if let Err(e) = handle(tls, https_port) {
                    eprintln!("https request failed: {e}");
                }
            });
        }
    });
    for stream in http.incoming() {
        match stream {
            Ok(s) => {
                if let Err(e) = handle(s, https_port) {
                    eprintln!("request failed: {e}");
                }
            }
            Err(e) => eprintln!("connection failed: {e}"),
        }
    }
    Ok(())
}
