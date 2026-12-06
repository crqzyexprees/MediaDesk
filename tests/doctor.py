"""Verify the CLI diagnostics and exit codes using the installed runtimes."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("MEDIADESK_TEST_BIN", ROOT / "target/debug/mediadesk")

def doctor(env, code):
    result = subprocess.run([BINARY, "doctor", "--json"],
                            env=env, text=True, capture_output=True)
    report = json.loads(result.stdout)
    assert result.returncode == code, report
    checks = {c["name"]: c["status"] for c in report["checks"]}
    assert set(checks) == {"gtk", "webkit", "gstreamer", "display", "bubblewrap"}
    return checks

with tempfile.TemporaryDirectory() as bin_dir:
    Path(bin_dir, "gst-inspect-1.0").symlink_to(shutil.which("gst-inspect-1.0"))
    env = dict(os.environ, PATH=bin_dir, DISPLAY=":0")
    assert doctor(env, 1)["bubblewrap"] == "warning"
    assert doctor(dict(env, DISPLAY=""), 4)["display"] == "error"
    # A corrupt copy in the loader search path simulates an unavailable WebKit ABI.
    Path(bin_dir, "libwebkit2gtk-4.1.so.0").write_bytes(b"")
    assert doctor(dict(env, LD_LIBRARY_PATH=bin_dir), 4)["webkit"] == "error"
print("PASS: five dependency classes, warning and blocking exit codes")
