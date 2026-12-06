"""Check the existing gallery drafts with the real MediaDesk WebKit player."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
binary = os.environ.get("MEDIADESK_TEST_BIN", root / "target/release/mediadesk")
pages = {
    "fmovies": "https://ww.fmoviess.org/film/the-matrix-1967/",
    "goojara": "https://ww1.goojara.to/myPGm2",
    "lookmovie2": "https://www.lookmovie2.to/movies/view/0133093-the-matrix-1999",
    "m4uhd": "https://ww2.m4uhd.page/watch-movie-clayface-2026-306234.html",
    "projectfreetv": "https://projectfreetv.sx/watch/silo-season-2/67386d2ffac5eb24f6ef35da",
    "rivestream": "https://www.rivestream.app/detail?type=movie&id=9761",
}
probe = (root / "tests/fixtures/gallery-playback.js").read_text().strip()
with tempfile.TemporaryDirectory(prefix="mediadesk-gallery-") as directory:
    paths = []
    for name, page in pages.items():
        recipe = json.loads((root / "recipes/drafts" / (name + ".json")).read_text())
        recipe.update(
            id=name + "-playback-probe", search_url=None, listing_url=page, extract=probe
        )
        path = Path(directory, name + ".json")
        path.write_text(json.dumps(recipe), encoding="utf-8")
        paths.append(path)
    raise SystemExit(
        subprocess.run([binary, "validate", *paths, "--live", "--visible", "--json"]).returncode
    )
