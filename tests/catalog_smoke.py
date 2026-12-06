"""Exercise recipe validation, native playback, and storage against a local catalog."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import os
import re
import shutil
import sqlite3
import subprocess
import tempfile
import threading
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("MEDIADESK_TEST_BIN", ROOT / "target/debug/mediadesk")
PRIVATE_DISPLAY = os.environ.get("MEDIADESK_TEST_PRIVATE_X11") == "1"


class Catalog(BaseHTTPRequestHandler):
    clip = b""
    range_responses = 0
    playback = None
    player_ready = threading.Event()
    click_to_play = False
    retry = False
    retry_attempts = 0
    load_only = False
    failed_catalog_ports = set()

    def reply(self, body, content_type, status=200, headers=()):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for header, value in headers:
            self.send_header(header, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def media(self):
        clip = type(self).clip
        size = len(clip)
        headers = [("Accept-Ranges", "bytes")]
        request_range = self.headers.get("Range")
        if request_range is None:
            self.reply(clip, "video/mp4", headers=headers)
            return
        match = re.fullmatch(r"bytes=(\d*)-(\d*)", request_range)
        if match and any(match.groups()):
            first, last = match.groups()
            if first:
                start = int(first)
                end = min(int(last), size - 1) if last else size - 1
            else:
                start, end = max(0, size - int(last)), size - 1
            if 0 <= start <= end < size:
                headers.append(("Content-Range", f"bytes {start}-{end}/{size}"))
                type(self).range_responses += 1
                self.reply(clip[start:end + 1], "video/mp4", 206, headers)
                return
        headers.append(("Content-Range", f"bytes */{size}"))
        self.reply(b"", "video/mp4", 416, headers)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        request = urlsplit(self.path)
        if request.path == "/" and self.server.server_port in type(self).failed_catalog_ports:
            self.reply(b"Catalog temporarily unavailable", "text/plain", 503)
            return
        if request.path == "/clip.mp4":
            if type(self).retry and type(self).retry_attempts == 1:
                self.reply(b"First playback failure", "text/plain", 503)
                return
            self.media()
            return
        if request.path == "/playback-result":
            type(self).playback = parse_qs(request.query)
            self.reply(b"", "text/plain")
            return
        if request.path == "/player-ready":
            type(self).player_ready.set()
            self.reply(b"", "text/plain")
            return
        if request.path == "/blocked-fixture.js":
            self.reply(b"window.unblockedFixture = true;", "text/javascript")
            return
        if request.path == "/watch/a":
            body = (ROOT / "tests/fixtures/playback.html").read_bytes()
            if type(self).click_to_play:
                body = body.replace(b"<title>Testing playback</title>",
                                    b"<script>window.fixtureClickToPlay=true;</script><title>Testing playback</title>")
            if type(self).load_only:
                body = body.replace(b"<title>Testing playback</title>",
                                    b"<script>window.fixtureLoadOnly=true;</script><title>Testing playback</title>")
            if type(self).retry:
                type(self).retry_attempts += 1
                marker = b"<script>window.fixtureRetry=" + str(type(self).retry_attempts).encode() + b";</script>"
                body = body.replace(b"<title>Testing playback</title>", b"<title>Testing retry</title>" + marker)
            self.reply(body, "text/html")
            return
        body = b"""<!doctype html><title>Catalog fixture</title>
        <button id="first" onclick="this.hidden=true; second.hidden=false">First</button>
        <button id="second" hidden onclick="this.remove(); items.hidden=false">Second</button>
        <div id="items" hidden><a href="/watch/a"> Fixture film </a></div>"""
        self.reply(body, "text/html")


def run_player_fixture(env):
    env = dict(env, MEDIADESK_SMOKE_PICKER="1", MEDIADESK_SMOKE_CONTROLS="1")
    if not PRIVATE_DISPLAY:
        return subprocess.run([BINARY, "run"], env=env, capture_output=True, text=True, timeout=65)
    xdotool = shutil.which("xdotool")
    if xdotool is None:
        raise SystemExit("Install xdotool to exercise playback on the private X11 display")
    Catalog.click_to_play = True
    with subprocess.Popen([BINARY, "run"], env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as app:
        try:
            assert Catalog.player_ready.wait(timeout=25), Catalog.playback
            windows = subprocess.check_output(
                [xdotool, "search", "--onlyvisible", "--name", "^MediaDesk$"],
                env=env, text=True, timeout=5,
            ).splitlines()
            assert len(windows) == 1, f"Expected a single MediaDesk test window, found {windows}"
            subprocess.run([xdotool, "windowfocus", "--sync", windows[0], "key", "space"],
                           env=env, check=True, timeout=5)
            stdout, stderr = app.communicate(timeout=45)
            return subprocess.CompletedProcess(app.args, app.returncode, stdout, stderr)
        finally:
            Catalog.click_to_play = False
            if app.poll() is None:
                app.kill()
                app.communicate()


with ThreadingHTTPServer(("127.0.0.1", 0), Catalog) as server, tempfile.TemporaryDirectory() as path:
    clip = Path(path, "clip.mp4")
    subprocess.run(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi",
         "-i", "testsrc2=duration=9:size=160x90:rate=24", "-an", "-c:v",
         "libx264", "-threads", "1", "-pix_fmt", "yuv420p", "-movflags", "+faststart", clip],
        check=True, timeout=20,
    )
    Catalog.clip = clip.read_bytes()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    host = f"127.0.0.1:{server.server_port}"
    recipe = {
        "schema": 1, "id": "catalog-fixture", "label": "Fixture",
        "match": ["127.0.0.1"], "media_kind": "vod",
        "search_url": f"http://{host}/?q={{q}}",
        "extract": """(() => Array.from(document.querySelectorAll('#items:not([hidden]) a'))
            .flatMap(a => [{id:'film',title:a.textContent,url:a.href},
                           {id:'film',title:a.textContent,url:a.href}]))()""",
        "player": {"url_pattern": f"^http://{host}/watch/", "autoplay": False, "fullscreen_ok": True},
        "gate": {"wait_for": ["#first:not([hidden])", "#second:not([hidden])"], "max_hops": 2, "settle_ms": 50},
        "post": [{"op":"strip", "field":"title", "chars":" "}],
        "rate": {"min_interval_ms": 300, "max_concurrent": 1}, "author": "hand",
        "adblock": {"hide": ["#fixture-promo"], "extra_block": ["/blocked-fixture.js$script"]},
    }
    recipe_path = Path(path, "test.json")
    env = dict(os.environ, XDG_DATA_HOME=path, XDG_CONFIG_HOME=path)

    def validate(mode, expected):
        recipe_path.write_text(json.dumps(recipe), encoding="utf-8")
        checked = subprocess.run(
            [BINARY, "validate", recipe_path, mode, "--query", "a & b", "--json"],
            env=env, capture_output=True, text=True, timeout=65,
        )
        assert checked.returncode == expected, (checked.stdout, checked.stderr)
        return json.loads(checked.stdout)["recipes"][0]["result"]

    assert validate("--static", 0)["status"] == "pass"
    result = validate("--live", 0)
    assert result["items"] == 1 and result["invalid"] == 0, result
    assert result["sample"]["title"] == "Fixture film", result
    assert result["sample"]["url"].endswith("/watch/a"), result
    installed = subprocess.run(
        [BINARY, "validate", recipe_path, "--live", "--install", "--json"], env=env,
        capture_output=True, text=True, timeout=65,
    )
    assert installed.returncode == 0, (installed.stdout, installed.stderr)
    desktop_env = dict(env, MEDIADESK_SMOKE_URL=f"http://{host}/", MEDIADESK_SMOKE_SOURCE=recipe["id"])
    app = run_player_fixture(desktop_env)
    assert app.returncode == 0 and "tab destroyed" in app.stdout, (app.stdout, app.stderr)
    assert "PASS: playback bar" in app.stdout, (app.stdout, app.stderr)
    drafts = list(Path(path, "mediadesk/drafts").glob("*.json"))
    assert len(drafts) == 1, (drafts, app.stdout, app.stderr)
    (picker_draft,) = drafts
    picked = json.loads(picker_draft.read_text())
    assert picked["author"] == "picker" and picked["verified_at"] is None
    assert "article[data-video-id]" in picked["extract"] and "strong:nth-of-type(1)" in picked["extract"]
    assert Catalog.playback == {"status": ["pass"]}, Catalog.playback
    assert Catalog.range_responses > 0, "WebKit did not make a successful range request"
    with sqlite3.connect(Path(path, "mediadesk/library.db")) as db:
        assert db.execute("SELECT title FROM media JOIN history ON media.id=history.media_id").fetchall() == [("Fixture film",)]
        position, completed = db.execute("SELECT position_s, completed FROM history").fetchone()
        assert position >= 4 and not completed, (position, completed)
        assert db.execute("PRAGMA user_version").fetchone() == (2,)
        assert db.execute("SELECT title FROM media JOIN favorites ON media.id=favorites.media_id").fetchall() == [("Fixture film",)]
        indexed = db.execute("SELECT title FROM media_fts WHERE media_fts MATCH 'fixture'").fetchall()
        assert indexed == [("Fixture film",)], indexed
        assert db.execute("SELECT name FROM collections").fetchall() == [("Smoke collection",)]
        # Recreate the old column layout while retaining real data, then reopen
        # it with the desktop app to exercise the upgrade and its backup.
        db.executescript("""
            ALTER TABLE history DROP COLUMN position_s;
            ALTER TABLE history DROP COLUMN completed;
            PRAGMA user_version=1;
        """)
    Catalog.load_only = True
    upgraded = subprocess.run([BINARY, "run"], env=desktop_env, capture_output=True, text=True, timeout=65)
    assert upgraded.returncode == 0 and "tab destroyed" in upgraded.stdout, (upgraded.stdout, upgraded.stderr)
    with sqlite3.connect(Path(path, "mediadesk/library.db")) as db:
        assert db.execute("PRAGMA user_version").fetchone() == (2,)
        assert db.execute("SELECT name FROM collections").fetchall() == [("Smoke collection",)]
        assert db.execute("SELECT COUNT(*) FROM favorites").fetchone() == (1,)
        assert db.execute("SELECT COUNT(*) FROM history").fetchone() == (1,)
    (backup,) = Path(path, "mediadesk").glob("library-before-v2-*.db")
    with sqlite3.connect(backup) as db:
        assert db.execute("PRAGMA user_version").fetchone() == (1,)
        assert db.execute("SELECT COUNT(*) FROM history").fetchone() == (1,)
        assert db.execute("SELECT COUNT(*) FROM favorites").fetchone() == (1,)
    installed_path = Path(json.loads(installed.stdout)["recipes"][0]["result"]["installed"])
    installed_recipe = json.loads(installed_path.read_text())
    installed_recipe["antiadblock"] = {"fallback_reload": True}
    installed_path.write_text(json.dumps(installed_recipe))
    Catalog.retry = True
    Catalog.playback = None
    retry = subprocess.run([BINARY, "run"], env=desktop_env, capture_output=True, text=True, timeout=45)
    assert retry.returncode == 0 and "tab destroyed" in retry.stdout, (retry.stdout, retry.stderr)
    assert retry.stderr.count("Retrying stalled playback once") == 1, retry.stderr
    assert Catalog.retry_attempts == 2 and Catalog.playback == {"status": ["ready"]}, (
        Catalog.retry_attempts, Catalog.playback
    )
    Catalog.retry = False
    picked_live = subprocess.run(
        [BINARY, "validate", picker_draft, "--live", "--json"],
        env=env, capture_output=True, text=True, timeout=45,
    )
    assert picked_live.returncode == 0, (picked_live.stdout, picked_live.stderr)
    picked_item = json.loads(picked_live.stdout)["recipes"][0]["result"]["sample"]
    assert picked_item["title"] == "Fixture film" and picked_item["url"].endswith("/watch/a"), picked_item
    recipe["extract"] = recipe["extract"].replace("]))()", ", {id:'invalid'}]))()")
    assert validate("--live", 2)["invalid"] == 1
    original = installed_path.read_bytes()
    replacement = [BINARY, "validate", recipe_path, "--live", "--install", "--replace", "--json"]
    failed = subprocess.run(replacement, env=env, capture_output=True, text=True, timeout=65)
    assert failed.returncode == 2 and installed_path.read_bytes() == original
    recipe["extract"] = recipe["extract"].replace(", {id:'invalid'}", "")
    recipe["label"] = "Moved fixture"
    recipe_path.write_text(json.dumps(recipe), encoding="utf-8")
    moved = subprocess.run(replacement, env=env, capture_output=True, text=True, timeout=65)
    assert moved.returncode == 0, (moved.stdout, moved.stderr)
    backup = Path(json.loads(moved.stdout)["recipes"][0]["result"]["backup"])
    assert backup.read_bytes() == original and json.loads(installed_path.read_text())["label"] == "Moved fixture"
    recipe["schema"] = 2
    assert "schema" in validate("--static", 3)["error"]

    with ThreadingHTTPServer(("127.0.0.1", 0), Catalog) as rejected, \
         ThreadingHTTPServer(("127.0.0.1", 0), Catalog) as recovered:
        for site in (rejected, recovered):
            threading.Thread(target=site.serve_forever, daemon=True).start()
        Catalog.failed_catalog_ports = {server.server_port, rejected.server_port}
        config = Path(path, "mediadesk/domains.json")
        start = f"http://{host}"
        stale = f"http://127.0.0.1:{rejected.server_port}"
        replacement_origin = f"http://127.0.0.1:{recovered.server_port}"
        current_bytes = installed_path.read_bytes()

        def search_recovery(to, expect_results):
            config.write_text(json.dumps({recipe["id"]: {"from": start, "to": to}}))
            run = subprocess.run(
                [BINARY, "run"], env=dict(desktop_env, MEDIADESK_SMOKE_EMPTY_OK="1"),
                capture_output=True, text=True, timeout=45,
            )
            expected = "tab destroyed" if expect_results else "finished without results"
            assert run.returncode == 0 and expected in run.stdout, (run.stdout, run.stderr)
            with sqlite3.connect(Path(path, "mediadesk/library.db")) as db:
                state = json.loads(db.execute("SELECT state FROM domain_recovery WHERE id=?", (recipe["id"],)).fetchone()[0])
                url = db.execute("SELECT url FROM media").fetchone()[0]
            assert installed_path.read_bytes() == current_bytes
            return state, url

        first, url = search_recovery(stale, False)
        assert first["failures"] == 1 and first["tried"] is None and url.startswith(start), first
        second, url = search_recovery(stale, False)
        assert second["active"] is None and second["review"] and url.startswith(start), second
        third, url = search_recovery(replacement_origin, True)
        assert third["active"]["to"] == replacement_origin and third["review"] is None, third
        assert url == replacement_origin + "/watch/a", url
        fourth, url = search_recovery(replacement_origin, True)
        assert fourth["active"] == third["active"] and url.startswith(replacement_origin)

    Catalog.failed_catalog_ports.clear()
    source_ids = [f"catalog-source-{index}" for index in range(3)]
    labels = [f"Catalog source {index}" for index in range(3)]
    installed_recipe = json.loads(original)
    for source_id, label in zip(source_ids, labels):
        installed_path.with_name(source_id + ".json").write_text(
            json.dumps(dict(installed_recipe, id=source_id, label=label))
        )
    multi = subprocess.run(
        [BINARY, "run"], env=dict(desktop_env, MEDIADESK_SMOKE_SOURCE=",".join(source_ids)),
        capture_output=True, text=True, timeout=45,
    )
    assert multi.returncode == 0, (multi.stdout, multi.stderr)
    marker = "Search result sections with items: "
    sections = [line.removeprefix(marker) for line in multi.stdout.splitlines() if line.startswith(marker)]
    assert len(sections) == 1 and sorted(json.loads(sections[0])) == labels, (multi.stdout, multi.stderr)

print("PASS: recipe gates and validation, MP4 playback/seek/pause, element picking, tab cleanup, playback history, library migration, the one-time filter retry, domain recovery, and three-source search")
