"""Run after cargo build --workspace, from an X11/XWayland session."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import os
import sqlite3
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]

class Fixture(BaseHTTPRequestHandler):
    resource_requests = []
    page_requests = []
    def do_GET(self):
        if self.path == "/blocked-script.js":
            type(self).resource_requests.append(self.path)
        type(self).page_requests.append(self.path)
        body = b"""<!doctype html><title>Testing filters</title>
            <div data-ad-slot="demo">hide</div><div class="site-ad">hide</div>
            <div class="other-ad">keep</div>
            <script src="/blocked-script.js"></script>
            <script>
            window.onload = async () => {
                const shown = s => getComputedStyle(document.querySelector(s)).display !== 'none';
                if (shown('[data-ad-slot]') || shown('.site-ad') || !shown('.other-ad')) {
                    await fetch('/failed?visible=' + [shown('[data-ad-slot]'),shown('.site-ad'),shown('.other-ad')].join(','));
                    document.title = 'Cosmetic filtering failed';
                    return;
                }
                try { await fetch('http://tracker.mediadesk.invalid/pixel', {mode:'no-cors'}); }
                catch (error) { /* A local refusal can surface as a network error. */ }
                document.title = 'MediaDesk smoke fixture';
            };
            </script>"""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server, tempfile.TemporaryDirectory() as data:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    config = Path(data, "config", "mediadesk")
    config.mkdir(parents=True)
    state = Path(data, "mediadesk")
    state.mkdir()
    (state / "subscribed-hosts.txt").write_text("tracker.mediadesk.invalid\n")
    (config / "hosts.txt").write_text("# Optional personal rules\nhttps://invalid.test\n")
    (config / "filters.txt").write_text("127.0.0.1##.site-ad\nexample.org##.other-ad\n/blocked-script.js$script\n")
    env = dict(os.environ, XDG_CONFIG_HOME=str(config.parent), XDG_DATA_HOME=data, GDK_BACKEND="wayland",
               MEDIADESK_SMOKE_URL=f"http://127.0.0.1:{server.server_port}/")
    binary = os.environ.get("MEDIADESK_TEST_BIN", ROOT / "target/debug/mediadesk")
    address = env["MEDIADESK_SMOKE_URL"] + "saved-website"
    saved = dict(env, MEDIADESK_SMOKE_URL=address, MEDIADESK_SMOKE_WEBSITE="1")
    for args, environment in ((["run"], env), (["open", env["MEDIADESK_SMOKE_URL"] + "?direct=1"], env),
                              (["run"], saved), (["run"], saved)):
        result = subprocess.run([binary, *args], env=environment,
                                capture_output=True, text=True, timeout=45)
        print(result.stdout, end="")
        print(result.stderr, end="")
        result.check_returncode()
        assert "hosts.txt. Invalid host on line 2" in result.stderr, result.stderr
        assert not Fixture.resource_requests, "Blocked script reached the HTTP server"
        if "Proxy blocked requests: 1" not in result.stdout or "tab destroyed" not in result.stdout or any(
            warning in result.stderr for warning in ("Gtk-WARNING", "Gtk-CRITICAL")
        ):
            raise SystemExit("Window acceptance check failed")
    assert Fixture.page_requests.count("/saved-website") == 2, Fixture.page_requests
    with sqlite3.connect(state / "library.db") as db:
        assert db.execute("SELECT label,url FROM saved_websites").fetchall() == [
            ("Fixture website", address),
        ]
    print("PASS: saved a website through Sites and reopened it after restarting.")
