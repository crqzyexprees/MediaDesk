# MediaDesk next steps

The preview can search Internet Archive, play a result in a filtered tab, and save it to the local library. The release requires verified search and playback for Internet Archive and all eight original gallery sites.

## Improvements from the December 6, 2026 review

### Fix first

- [x] **1. Preserve video identity in picker-generated recipes.** The picker uses `anchor.pathname`, so `/watch?v=1` and `/watch?v=2` share an ID. One search can discard the second video. A later search can overwrite the first video's library row, including the title and URL shown for an existing favorite. Preserve identifying query parameters in new and existing picker-generated recipes. Test that both videos survive a search and a refresh, and that a favorite still opens the intended video. [Picker](desktop/src/picker.rs) and [storage](src/storage.rs).
- [x] **2. Make older favorites and history reachable.** The library query returned only 200 of 201 favorites in the review. Add a **Load more** action to both views. Verify that all 201 entries can be reached in order without duplicates. [Library query](src/storage.rs) and [library UI](ui/index.html).
- [x] **3. Apply verified domain moves to saved items.** A favorite absent from the recovery search still opens its old URL. Resolve the active domain mapping when opening a saved item and use the resolved URL for playback tracking. Test by opening that favorite after a successful recovery. [Domain mapping](src/domains.rs) and [desktop playback](desktop/src/main.rs).
- [x] **4. Install the recipe that passed live validation.** The CLI and validator read the input path separately. An edit between reads can make the validator check a different version from the one installed. Validate a private snapshot and install from that same snapshot. Test an edit to the original file during validation. [CLI installer](src/recipes_cli.rs) and [desktop validator](desktop/src/main.rs).

### Improve next

- [x] **5. Release unused search time when a query is canceled.** The rate limiter reserves a start time before waiting. Repeated cancellations during that wait delay the final query even though the earlier requests never ran. Record the start when extraction begins. Test rapid query edits with a slow recipe and verify the interval between actual requests. [Rate limiter](desktop/src/extract.rs).
- [x] **6. Reduce playback polling work.** Every 330 ms the tracker scans the page, accessible frames, and shadow trees for a player, even while paused. Measure the cost on a large paused page. Reuse the selected player while it remains usable and verify that tracking follows a replacement player mid-session. [Playback tracker](desktop/src/playback.rs).
- [x] **7. Show the downloader's failure reason.** The monitor replaces the last diagnostic with “Download failed” when yt-dlp exits unsuccessfully. Retain the last stderr diagnostic and show it with the failure status. Check with a subprocess that prints an error and exits unsuccessfully. [Download monitor](desktop/src/download.rs).

### Release and verification

- [x] **Open bug:** Searching under **Search sites** with **All collections** selected (`collection_id: None`) only searches enabled recipes (Internet Archive) and does not include enabled saved websites from the user's collections (`desktop/src/main.rs`). Fixed with three Search scopes (`All sources`, `All collections`, single collection), 16-website paging (`Search N more websites`), and per-website on/off switches (`GLOSSARY.md`, `src/search.rs`, `src/storage.rs`, `desktop/src/main.rs`, `ui/index.html`).

The gallery release check remains open. For Internet Archive and each of the eight original gallery sites, verify that a user can search, open a result, play it, and seek in the ordinary filtered tab.

Both preview AppImage checksums matched during this review. The existing debug CLI passed static validation for the bundled recipe and all six drafts. `cargo fmt --all -- --check` reported differences in `desktop/src/main.rs` and `src/storage.rs`. The workspace tests could not start because `rcgen` was uncached and registry DNS was unavailable. Xvfb was unavailable for a desktop or live playback rerun.

## 1. Prove playback

- Extend the desktop catalog fixture to serve an MP4 with byte ranges. Use the normal search and result-opening path. Require the playback clock to advance, a seek to complete, pause to stop playback, and tab close to destroy the view.
- Reproduce the live issue on Internet Archive with [Elephants Dream](https://archive.org/details/ElephantsDream). Compare the ordinary session, a session without cosmetic rules, and a session that also bypasses the loopback proxy. Capture player events and request failures. Correct the first layer that fails.
- If the detail page fails and the official embed plays and seeks, use that embed for playback while storing the detail URL as the item's library link. Verify the normal filtered configuration after any fix.

## 2. Finish the player and library

- Store playback progress and completion when the site exposes playback state. Migrate the existing SQLite library without losing history, favorites, or collections. Hold the screen blanking inhibitor while playing and release it on pause, end, close, or error.
- Apply per-recipe filters. For sites that opt in, retry once with tab content filters disabled and the host blocker active. Show the filtering state in the tab.
- Verify that picker output can pass live validation, that adding and removing collection items persists across restarts, and that downloads show progress and handle cancellation and a missing yt-dlp.

## 3. Finish the first release

- Verify all original gallery sites. Where an original site moves, use an explicit domain map and keep its last validated recipe if the replacement address fails. Require a live search and playable item from all nine sources and a single search with results from three sources.
- Implement HTTPS inspection for explicitly selected hosts with app-managed trust. Keep it disabled by default. Verify trust removal, rejection of invalid upstream certificates, and ordinary browsing with inspection off.
- Build the AppImage on Debian 12. Verify the packaged search, playback, seek, history, and restart path on Debian 12 and Fedora. Keep the current Fedora AppImage labeled as a preview until the release criteria pass.

## Checkpoint

- **Playback verified:** the Fedora desktop fixture plays, seeks and pauses a real MP4, verifies a byte range, and closes the tab. The visible Archive diagnostic also plays and seeks Elephants Dream using the site's Play control under normal filtering. Keep the normal Archive detail URL.
- **Library verified:** playback position is saved. The version 1 to 2 upgrade preserved old history and favorites in a private backup. A storage test added and removed a collection item across restarts. Fedora D-Bus monitoring observed three idle inhibits and three matching releases during the desktop fixture.
- **Filters and picker verified:** per-recipe rules blocked the fixture script and hid its promotion. A controlled failure triggered one retry with tab content rules removed and the shared host proxy active. The updated Fedora and Debian previews passed the desktop fixture, including live extraction with the picker-generated draft. Download process tests covered progress, cancellation, and missing yt-dlp. A real provider download is still unverified.
- **Gallery started:** `recipes/drafts/` has LookMovie2, Goojara, and M4UHD recipes. Live extraction returned 9 search results for LookMovie2 and 7 and 45 listing items for Goojara and M4UHD. None is enabled or playback verified. Keep all eight original gallery entries required. In the public checks, two original domains did not resolve and Soap2Day returned a security check.
- **Packaging:** the app menu uses the updated Fedora binaries. The Fedora preview AppImage and checksum are in `dist/`. The separate Debian 12 preview compiled using `packaging/Containerfile.debian12`. Its packaged dependency checks and full desktop catalog test passed in a Debian 12 container using the Fedora host XWayland display and software rendering. A clean Debian desktop installation and live site playback there remain separate checks.
- **Playback bar:** the Fedora build now offers play/pause, a timeline, mute, speed, full-screen tab viewing, and a floating tab. The real desktop fixture verified that playback continues while floating and after docking, alongside seek, speed, mute, and pause. The floating window carries the existing site tab. Cross-origin and protected players may still require their own controls.
- **Domain recovery verified:** an explicit replacement keeps a backup and swaps the installed recipe only after a clean live pass. An opt-in domain map retries after two DNS or HTTP 5xx failures. The local fixture rejected a broken replacement, saved the working candidate, and reused it after restart without editing the recipe file. No remote directory is configured by default.
- **Earlier artifacts:** the playback bar and domain recovery were first packaged in the Fedora preview before the HTTPS changes.

## Gallery playback checkpoint | December 4, 2026

- The three draft item pages opened in visible MediaDesk validation windows. None exposed an HTML video that the playback probe could observe, so none passed the play-and-seek check. This result does not establish that the players are broken in an interactive tab. All three drafts remain disabled.
- The page inspection found Streamplay links on Goojara, a Playback Issues link and Google frames on LookMovie2, and an iframe with no initial source on the M4UHD sample. The next check should use the sites' own Play controls in a normal MediaDesk tab, which can load cross-origin player frames that the recipe validator may block.
- Repeat the automated check from the repository with `xvfb-run -a python3 tests/gallery_playback.py`. To promote a draft, require a successful interactive playback and seek before installing or bundling it. Keep the original gallery requirement.

## Download and HTTPS inspection checkpoint | December 4, 2026

- `mediadesk open URL` opens the normal filtered tab without installing a recipe. The revised window fixture passed for both desktop launch paths.
- The download backend downloaded the Creative Commons film [Elephants Dream](https://orange.blender.org/download/) from Internet Archive through the same yt-dlp invocation used by the download button. It reported progress and saved the expected 47,065,346-byte MP4. FFprobe identified H.264 video and AAC audio.
- Exact-host HTTPS inspection is opt-in in Settings. It uses in-memory certificates scoped to MediaDesk's WebKit context and validates upstream certificates against the platform trust store. Clearing the selection and restarting disables it. This implementation avoids the SSL certificate bundle and system CA installation described in the original spec.
- The workspace test suite passed. The TLS transport fixture verified same-host filtering, cross-host rejection, byte ranges and media response lengths. The desktop HTTPS fixture loaded an inspected page, verified upstream certificate rejection, and confirmed strict TLS after removing the setting.
- The public recheck saw an Fmovies redirect to `ww.fmoviess.org` and HTTP 200 from ProjectFreeTV. OnionPlay and Rivestream still fail DNS resolution and Soap2Day returns HTTP 403.
- Fmovies returned 48 valid listing items and four results for “The Matrix”. ProjectFreeTV returned 60 listing items and seven results for “Silo”. Both are disabled drafts awaiting verified playback and seeking.
- One live “The Matrix” search rendered 30 Internet Archive results, five LookMovie2 results, and four Fmovies results in separate sections in a temporary profile. The catalog smoke test also verifies three distinct result sections from controlled local fixtures. The permanent source configuration remains unchanged.
- The final Fedora preview replayed and sought in the live Internet Archive film on a private virtual display. The five gallery probes reached their detail pages, but WebKit did not expose a playable video to the probe. Interactive checks in the ordinary filtered tab remain open.
- Both preview AppImages were rebuilt and their SHA-256 checksums verified. The extracted Fedora and Debian packages passed the desktop catalog suite under private Xvfb displays, including playback, seek, window lifecycle, picker, history, migration, retry, domain recovery, and three-source search. They also passed both launch paths and the HTTPS inspection fixture. An intermittent autoplay error on Fedora cleared in a rerun with a private D-Bus session. The Debian binaries ran in the Debian 12 container. A separate Debian desktop installation with hardware graphics remains untested.
- Run future desktop checks on a private virtual X11 display. See [README.md](README.md) for the headless commands. A signed Fedora Xvfb package was unpacked to a temporary folder for these runs.

## Saved websites and release checks | December 5, 2026

- **Sites → Add website** saves an address and optional name in the library. **Open** uses the ordinary filtered tab with the existing player controls. **Remove** deletes the saved entry. The headless window test saved a site, reopened it after a restart, and verified that filtering stayed active. A separate Xvfb test clicked the saved site's own Play button, then used the native MediaDesk controls to pause and seek from 0.6 to 10.7 seconds.
- `www.rivestream.app` and `watch.rivestream.app` responded over HTTPS. The new disabled RiveStream draft extracted 20 movie listings through the original domain. Playback and search remain unverified for RiveStream. OnionPlay's original domain still failed DNS resolution, and Soap2Day's original domain returned HTTP 403.
- Ordinary filtered-tab checks showed LookMovie2's Play path returning HTTP 502 and ProjectFreeTV selecting a host without presenting a player. Fmovies, Goojara, and M4UHD still lack verified playback and seeking. None of these draft recipes was enabled.
- A standalone Debian 12 VM with Weston and XWayland reproduced a startup crash in the dependency check. MediaDesk now retains the GTK and WebKit library handles for the life of the launcher process. The rebuilt Debian AppImage ran through FUSE in the guest and passed dependency checks, saved-site reopening, and HTTPS inspection. Fedora WebKitGTK 2.54.3 rejected the catalog fixture's scripted autoplay in the private-display environment. The click-driven saved-site test passed on the same packaged Fedora build.
- Standalone Debian acceptance passed on the guest's own Weston/XWayland session with software rendering and an unprivileged desktop user. The complete packaged catalog test passed, covering video, seek, pause, history, migration, retry, domain recovery, and three-source search. The guest shut down cleanly after reporting success.
- Both preview AppImages and their checksums were refreshed. The Fedora app-menu installation includes **Add website**. The original gallery remains a release requirement and the unverified recipes remain disabled.

## Headless playback verification | December 5, 2026

- The Fedora catalog test now starts its local clip by focusing the fixture's Play button and pressing Space on a private X11 display. Two runs of the packaged Fedora catalog suite passed, including playback, seek, pause, and history. The full headless run also passed dependency diagnostics, saved-site reopening, and HTTPS inspection. Use the private display command in [README.md](README.md).
- The revised catalog suite also passed with the packaged Debian build inside the Debian 12 container, using a private Xvfb display.
- The disabled RiveStream recipe passed live listing and search checks. It returned 20 movie listings, 20 results for “The Matrix”, and two for “Elephants Dream”. The query uses RiveStream's public search field. The gallery playback check now includes the “Elephants Dream” item.
