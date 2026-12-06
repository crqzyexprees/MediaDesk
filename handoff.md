# Handoff

> **Next AI:** Before changing files or running implementation commands, restate in chat the goal and acceptance criteria, completed work, remaining steps, and main risks. Wait for the user's confirmation or further instruction. Then continue at **Resume point** using the recorded decisions and ordered steps; do not restart from scratch or replace the approach without user direction or evidence that it cannot work.

## Goal
- Goal: Polish MediaDesk (Linux GTK3 + WebKitGTK 4.1 media aggregator/player) across reliability, performance, UI/UX, multi-user isolation, collections/link importing, universal site search, and native playback controls.
- Acceptance criteria: All workspace unit tests, `cargo fmt`, and `cargo clippy --workspace --all-targets -- -D warnings` pass; release binaries in `target/release/` are up to date; search scopes (`All sources`, `All collections`, single collection) with 16-website paging and per-website switches work end-to-end; remaining release criteria in `NEXT-STEPS.md` (Xvfb smoke tests, gallery playback verification, AppImage rebuild) are tracked.
- Constraints / priorities: Linux X11/XWayland + GTK3 + WebKitGTK 4.1 only; strict shell CSP; never leak data across user profiles; always deny WebKit camera/mic/permission requests; build directly into `target/` (`CARGO_TARGET_DIR="$PWD/target"`) because the sandboxed shell env can set `CARGO_TARGET_DIR` to a temp cache dir.

## Decisions
- Choice: Per-user SQLite DB (`library.db` for Default, `profiles/<id>/library.db` for other users) + per-user WebKit dir (`profiles/<id>/webkit`) + PBKDF2-HMAC-SHA256 PIN hashes via `ring` in `profiles.json` (`0600`) | Reason: Full isolation of collections, websites, history, favorites, themes, and cookies while keeping `library.db` 100% backward-compatible with existing data and smoke tests.
- Choice: Set `WEBKIT_DISABLE_DMABUF_RENDERER=1` on Wayland+XWayland (`src/main.rs`) and `novalidate` on shell forms (`ui/index.html`) | Reason: Prevents WebKitGTK 2.54.3 XWayland pointer-grab/render freezes.
- Choice: Focus Player mode enabled automatically on load + Direct Stream standalone HTML5 player (`yt-dlp` / DOM `<video>` / direct media URL) + custom dark GTK3 CSS playback bar | Reason: Plays videos cleanly inside MediaDesk without surrounding website clutter while preserving site cookies/iframe players.
- Choice: Universal collection site search (`desktop/src/universal.rs`) running up to 4 offscreen filtered WebViews concurrently with search-box discovery, fallback URL probing, and homepage/listing link rejection | Reason: Lets users search pulled/uploaded websites without writing hand-crafted recipes first.
- Choice: Three Search scopes (`All sources` default, `All collections`, single Collection) defined in `GLOSSARY.md` and `src/search.rs`, with 16-website paging (`search_more`) and global Saved website on/off switches (`saved_websites.enabled`) | Reason: Fixes the "All collections" bug cleanly while keeping large website lists responsive and giving users clear control over which Sources are searched.

## Completed
- Resolved all 7 Dec 6 review items in `NEXT-STEPS.md` (picker query-param IDs, 200+ item pagination with Load more, active domain moves on saved items, atomic recipe live-validation snapshot install, rate-limiter cancel fix, cached playback polling, downloader stderr failure diagnostics + graceful `SIGTERM` cancel).
- Fixed bugs & performance: broken FTS5 `Saved results` query (`ambiguous column name: title`), SQLite WAL mode + indexes + N+1 favorite check, playback completion at `0.0`, IPC limit raised to 512 KB, inspected HTTPS default-port `Host` header + upstream TLS connection reuse + proxy semaphore backpressure, precompiled post-step regexes, event-driven `LoadWait`, and `StartupWMClass=mediadesk` / `MEDIADESK_TEST_BIN` in `tests/doctor.py`.
- Redesigned UI (`ui/index.html`): 5 themes (`Midnight`, `OLED`, `Nord`, `Sunset`, `Daylight`), 6 accent colors, animations, Left/Top/Right navigation bar positioning, collapsible sidebar (`Ctrl+B`), clickable MediaDesk home logo, duration pills, history clear/remove, collection rename/delete.
- Added multi-user profiles & PIN lock (`desktop/src/profiles.rs`): `+ Add user…` modal in profile switcher, user rename/delete in Settings, PBKDF2 PIN lock screen, `Ctrl+L` lock, auto-lock inactivity timer, per-user WebKit storage isolation.
- Added Collections link management & universal search: add single link, pull links from a directory page with review modal (`desktop/src/pull.rs`), upload `.txt`/`.csv` or paste links, per-website Turn on/off + Turn all on/off + live filter + Export `.csv`, optional `search_url` template, universal search (`desktop/src/universal.rs`) with homepage/listing link filtering.
- Upgraded player chrome (`desktop/src/controls.rs`, `desktop/src/playback.rs`, `desktop/src/stream.rs`, `desktop/src/main.rs`): multi-tab browsing (up to 8 live tabs), Focus player auto-enabled by default with right-aligned toggle, Direct stream standalone player, VLC/Netflix-style icon playback bar (`▶/⏸`, `↺10`, `↻10`, seek bar, volume slider, `CC` captions, speed pill, PiP float, standard fullscreen icon + cinema fullscreen hiding top bars), and denied all WebKit permission requests + disabled `enable_media_stream` across all WebViews.
- Fixed the "All collections" search bug & added Search scopes + paging: documented terminology in `GLOSSARY.md`, added `src/search.rs` (`SearchScope`, `WebsitePages` with page size 16), added `saved_websites.enabled` migration + `scope_websites`/`scope_site_ids` queries and 11 new unit tests in `src/storage.rs`, wired `search_more`/`set_website_enabled`/`websitesSearched`/`websitesTotal` in `desktop/src/main.rs`, removed the hard-coded 16-site cap in `desktop/src/catalog.rs`, and updated `ui/index.html` with the scope menu (defaulting and resetting to `All sources` on user switch), `Searched X of Y websites` status, `Search N more websites` append button, and Saved website Turn on/off buttons on the Sites screen.
- Validation: `cargo fmt --all` -> pass; `cargo clippy --workspace --all-targets --offline -- -D warnings` -> pass (0 warnings); `cargo test --workspace --offline` -> 34 passed, 0 failed, 1 ignored; `node --check` on `ui/index.html` script -> pass; `CARGO_TARGET_DIR="$PWD/target" cargo build --workspace --release --offline` -> pass.

## Workspace map
- `GLOSSARY.md`: Domain language for Sources, Recipes, Saved websites, Collections, and Search scopes; created.
- `src/main.rs`: CLI entry point & launcher (`WEBKIT_DISABLE_DMABUF_RENDERER=1` on XWayland); modified.
- `src/search.rs`: `SearchScope` (`AllSources`, `AllCollections`, `Collection(i64)`) and `WebsitePages` (16-website paging) with unit tests; created.
- `src/storage.rs`: SQLite schema (WAL, indexes, `settings`, `collection_websites` with `enabled`, `saved_websites.enabled` + `search_url`), scope queries, pagination, bulk import, `save_universal`, FTS5 fix, unit tests; modified.
- `src/recipe.rs`: Recipe validation/normalization with precompiled regexes and unit tests; modified.
- `src/recipes_cli.rs`: Atomic snapshot live validation & install; modified.
- `src/lists.rs`: Deduplicated `app_dir` and unique temp filename; modified.
- `src/domains.rs`: Domain mapping/sync; modified.
- `desktop/Cargo.toml`: Added direct `ring = "0.17"` dependency (already in `Cargo.lock`); modified.
- `desktop/src/main.rs`: Multi-tab `App` (max 8), per-user WebKit context, profiles/lock, Focus Player auto-mode, Direct Stream wiring, dark GTK3 CSS, permission denials, Search scopes + `search_more` + `set_website_enabled` + `done` counts; modified.
- `desktop/src/profiles.rs`: Multi-user profile store, DB/WebKit paths, PBKDF2-HMAC-SHA256 PIN hashing & tests; created.
- `desktop/src/pull.rs`: Hardened event-driven offscreen link extractor with adblock filters & popup/permission blocking; created.
- `desktop/src/universal.rs`: Automatic search-box discovery, fallback URL probing, media-card scoring, homepage/listing link filtering & tests; created.
- `desktop/src/stream.rs`: Direct media URL detection, `yt-dlp --get-url` resolver, standalone HTML5 player HTML & tests; created.
- `desktop/src/playback.rs`: Cached player polling, `Skip`/`Volume`/`Captions` controls, Focus Player mode, DOM `<video>` URL extraction; modified.
- `desktop/src/controls.rs`: VLC/Netflix-style icon playback bar with volume slider, `±10s`, `CC`, speed, PiP, fullscreen; modified.
- `desktop/src/catalog.rs`: Combined recipe + universal website search (`SearchJob`), hard-coded 16-site cap removed in favor of `WebsitePages`; modified.
- `desktop/src/proxy.rs`: Default-port `Host` header fix, upstream TLS keep-alive reuse, semaphore backpressure; modified.
- `desktop/src/extract.rs`: Rate-limiter cancel fix, event-driven `LoadWait`, permission denial; modified.
- `desktop/src/download.rs`: Stderr diagnostic retention on failure, graceful `SIGTERM` cancellation; modified.
- `desktop/src/picker.rs`: Query-parameter ID preservation (`anchor.pathname + anchor.search`); modified.
- `ui/index.html`: Themed/animated UI, Left/Top/Right/hidden nav, profile switcher & Add User/Lock/Pulled Links modals, collection importer/filter/bulk toggles/export, Search scope menu (`All sources`, `All collections`, collections), `Searched X of Y websites` + `Search N more websites`, Sites Turn on/off toggle; modified.
- `packaging/mediadesk.desktop`: Added `StartupWMClass=mediadesk`; modified.
- `tests/doctor.py`: Respects `MEDIADESK_TEST_BIN`; modified.
- `NEXT-STEPS.md`: Project roadmap & Dec 6 review checklist (items 1–7 and open search scope bug checked off); modified.
- `target/release/mediadesk` & `target/release/mediadesk-window`: Fresh release binaries; generated.

## Open issues and risks
- **Desktop Xvfb smoke tests not re-run yet:** `xvfb-run` is not installed on this host, so `tests/window_smoke.py`, `tests/catalog_smoke.py`, and `tests/inspection_smoke.py` have not been executed against the redesigned UI, multi-tab changes, and Search scopes/paging.
- **Release AppImage & gallery verification still open:** `dist/*.AppImage` are still from Dec 5, and the 8 original gallery drafts in `recipes/drafts/` remain unverified for interactive playback (`NEXT-STEPS.md`).
- **Build target dir gotcha:** In Cursor's shell environment, `CARGO_TARGET_DIR` may point to `/tmp/cursor-sandbox-cache/...`; always pass `CARGO_TARGET_DIR="$PWD/target"` when updating `./target/debug/` or `./target/release/`.

## Resume point
- Stopped at: Finished Search scopes, 16-website paging, Sites Turn on/off UI, full workspace checks, release binary rebuild, and doc updates (`NEXT-STEPS.md`, `handoff.md`).
- State: done
- Blocker: None

## Next steps
1. Install `xorg-x11-server-Xvfb` / `xdotool` (or run on a virtual X11 display) and execute `tests/window_smoke.py`, `tests/catalog_smoke.py`, and `tests/inspection_smoke.py` against `MEDIADESK_TEST_BIN=target/release/mediadesk`.
2. Rebuild the Fedora / Debian 12 AppImages in `dist/` via `packaging/build-appimage.sh` once smoke tests pass.
3. Continue interactive gallery playback verification for the 8 original gallery drafts in `recipes/drafts/` per `NEXT-STEPS.md`.
