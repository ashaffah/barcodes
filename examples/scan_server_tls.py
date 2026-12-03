"""HTTPS front for the scan_server example, for the live camera on phones.

Some browsers allow camera access only on https pages (or localhost), and
scan_server speaks plain http. The scan_server page says when the camera is
not available; only then is this script needed. This script makes a self-signed certificate
for this machine's local address with openssl, serves https on a port of
its own and passes every request on to scan_server.

    cargo run --release --example scan_server        # terminal 1
    python3 examples/scan_server_tls.py              # terminal 2

Open the printed https address on the phone. The certificate is not signed
by a known authority, so the browser warns first; accept the warning for
this address to continue. The certificate lasts 7 days and is kept in a
temporary directory that is removed when the script stops.

Arguments: [https port, default 8443] [scan_server port, default 8080].
Python standard library only.
"""

import http.server
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

HTTPS_PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8443
BACKEND = f"http://127.0.0.1:{int(sys.argv[2]) if len(sys.argv) > 2 else 8080}"
FORWARDED = ("Content-Type", "X-Width", "X-Height")


def local_ip():
    # The address the system would use to reach a public address. A UDP
    # "connect" only picks the route; nothing is sent.
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("192.0.2.1", 80))
        return s.getsockname()[0]
    finally:
        s.close()


class Proxy(http.server.BaseHTTPRequestHandler):
    def forward(self, method):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else None
        headers = {k: self.headers[k] for k in FORWARDED if self.headers.get(k)}
        request = urllib.request.Request(BACKEND + self.path, data=body, headers=headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=60) as reply:
                status, kind, data = reply.status, reply.headers.get("Content-Type", ""), reply.read()
        except urllib.error.HTTPError as e:
            status, kind, data = e.code, e.headers.get("Content-Type", ""), e.read()
        except OSError as e:
            status, kind, data = 502, "text/plain", f"scan_server not reachable: {e}".encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.forward("GET")

    def do_POST(self):
        self.forward("POST")

    def log_message(self, fmt, *args):
        pass


def main():
    ip = local_ip()
    with tempfile.TemporaryDirectory() as tmp:
        cert, key = os.path.join(tmp, "cert.pem"), os.path.join(tmp, "key.pem")
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "7",
             "-keyout", key, "-out", cert, "-subj", "/CN=scan-server-test",
             "-addext", f"subjectAltName=IP:{ip},DNS:localhost"],
            check=True, capture_output=True,
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        server = http.server.ThreadingHTTPServer(("0.0.0.0", HTTPS_PORT), Proxy)
        server.socket = context.wrap_socket(server.socket, server_side=True)
        print(f"Open https://{ip}:{HTTPS_PORT}/ on the phone (forwarding to {BACKEND}).", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
