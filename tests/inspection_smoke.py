"""Verify app-scoped HTTPS trust in a real WebKitGTK session."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import os
import ssl
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
HOST = "127.0.0.2"
BINARY = os.environ.get("MEDIADESK_TEST_BIN", ROOT / "target/debug/mediadesk")


class Origin(BaseHTTPRequestHandler):
    requests = 0

    def do_GET(self):
        type(self).requests += 1
        body = b"<!doctype html><title>MediaDesk HTTPS fixture</title>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer((HOST, 0), Origin) as origin:
    temporary = Path(directory)
    cert = temporary / "upstream.crt"
    key = temporary / "upstream.key"
    subprocess.run(
        ["openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
         "-x509", "-nodes", "-days", "1", "-subj", "/CN=MediaDesk test origin",
         "-addext", f"subjectAltName=IP:{HOST}",
         "-addext", "basicConstraints=critical,CA:FALSE",
         "-keyout", key, "-out", cert],
        check=True, capture_output=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    origin.socket = tls.wrap_socket(origin.socket, server_side=True)
    threading.Thread(target=origin.serve_forever, daemon=True).start()

    config = temporary / "config" / "mediadesk"
    config.mkdir(parents=True)
    selection = config / "https-inspection-hosts.txt"
    selection.write_text(HOST + "\n")
    url = f"https://{HOST}:{origin.server_port}/"
    draft = temporary / "tls-fixture.json"
    draft.write_text(json.dumps({
        "schema": 1, "id": "tls-fixture", "label": "TLS Fixture", "match": [HOST],
        "media_kind": "vod", "listing_url": url,
        "extract": "(() => document.title === 'MediaDesk HTTPS fixture' "
                   "? [{id:'fixture', title:document.title, url:location.href}] : [])()",
        "player": {"url_pattern": "^" + url.replace(".", "\\.").replace("/", "\\/"),
                   "autoplay": False, "fullscreen_ok": True},
        "rate": {"min_interval_ms": 500, "max_concurrent": 1},
        "author": "hand",
    }))
    env = dict(os.environ, XDG_CONFIG_HOME=str(config.parent), XDG_DATA_HOME=directory)
    env.pop("SSL_CERT_FILE", None)
    env.pop("SSL_CERT_DIR", None)

    def validate(environment):
        return subprocess.run(
            [BINARY, "validate", draft, "--live", "--json", "--trace-resources"],
            env=environment, capture_output=True, text=True, timeout=35,
        )

    inspected = validate(dict(env, SSL_CERT_FILE=str(cert)))
    assert inspected.returncode == 0 and Origin.requests == 1, inspected.stdout + inspected.stderr
    print("PASS: WebKit loaded an inspected HTTPS page with a verified upstream.")

    upstream_rejected = validate(env)
    assert upstream_rejected.returncode == 3 and Origin.requests == 1, (
        upstream_rejected.stdout + upstream_rejected.stderr
    )
    print("PASS: an untrusted upstream certificate prevented HTTP requests.")

    selection.write_text("")
    disabled = validate(env)
    assert disabled.returncode == 3 and Origin.requests == 1, disabled.stdout + disabled.stderr
    print("PASS: a fresh WebKit session with inspection off rejected the test certificate.")
