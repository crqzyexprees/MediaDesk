# MediaDesk

MediaDesk opens the Internet Archive moving image collection in a filtered site tab on Linux. Choose **Browse Internet Archive** to browse, or run `mediadesk open URL` to open an HTTP or HTTPS link in a filtered tab. Use **Reload** to retry a page or **Close tab** to return to the library.

Build both executables together. GTK 3, WebKitGTK 4.1 development files, pkg-config, a C compiler, and Rust are required.

```sh
cargo build --workspace --release --locked
./target/release/mediadesk doctor --json
./target/release/mediadesk lists sync
./target/release/mediadesk run
```

## Filtering

The app's WebKit data manager routes HTTP and HTTPS through a proxy on a randomly assigned loopback port. Blocked hosts receive a local refusal before DNS lookup or upstream connection. Allowed HTTPS uses a byte tunnel by default. The proxy streams HTTP response bodies after receiving their headers. Localhost and the standard IPv4 and IPv6 loopback addresses connect directly. WebKit also applies request and cosmetic rules to each site tab.

Bundled rules work offline. The optional `lists sync` command uses curl to import unconditional whole-domain rules from the EasyList ad server list, EasyPrivacy tracking server list, and uBlock Origin privacy list. It skips other subscription syntax, including path-based and conditional rules. A successful refresh replaces the cached snapshot as one operation. The CLI reuses it for seven days unless you pass `--force`.

Add personal host rules to `~/.config/mediadesk/hosts.txt`, one domain per line. Domains include subdomains. For example, `@@video.example.org` allows that host through the proxy. For WebKit rules, add supported Adblock Plus filters to `~/.config/mediadesk/filters.txt`, such as `example.org##.sponsored-card`. Restart the app to load changes. If an optional rules file cannot be read or loaded, the library shows the file and the error. Bundled filtering stays active. The app respects XDG config and data paths.

The native proxy uses Hyper. The shared WebKit context is configured via its WebsiteDataManager before the first page is loaded. Site data is stored separately from the user's normal browser.

Under **Settings → HTTPS inspection**, enter exact hostnames, one per line, save, and restart MediaDesk. Inspection is off by default. Each selected host gets a temporary certificate trusted by the app's WebKit context for that host. The proxy validates upstream certificates against the platform trust store and applies the bundled and personal network rules to requests with referrers. Connections handled by inspection use HTTP/1.1 and reject protocol upgrades. To disable inspection, clear the host list, save, and restart. The app generates fresh keys in memory on each launch.

## Verification

```sh
cargo build --workspace --locked
cargo test --workspace --locked
```

The transport tests cover HTTP forwarding, CONNECT tunneling, host exceptions, upstream isolation, HTTPS media ranges and the 50 ms blocking threshold.

Run the desktop checks on a private virtual display to keep test windows off your desktop. Use `xorg-x11-server-Xvfb` on Fedora or `xvfb` and `xauth` on Debian. Install `xdotool` so the catalog fixture can press its Play button on the private display.

```sh
xvfb-run -a dbus-run-session -- sh -ec '
    python3 tests/doctor.py
    python3 tests/window_smoke.py
    MEDIADESK_TEST_PRIVATE_X11=1 python3 tests/catalog_smoke.py
    python3 tests/inspection_smoke.py
'
```

The catalog test uses FFmpeg with libx264 to generate a local MP4 and verifies playback, seeking, and pause in the player tab. The window smoke test verifies filtering and tab destruction for both launch commands. The HTTPS fixture uses OpenSSL to create a temporary test certificate and checks upstream validation and inspection disablement in WebKit. Select a release binary for the desktop smoke tests with `MEDIADESK_TEST_BIN`.

The first release requires verified search and playback across the full original gallery. See [SPEC.md](SPEC.md) for the original design and [NEXT-STEPS.md](NEXT-STEPS.md) for the current checkpoint.

## Catalog and library

Enter a title in **Search sites**. Search results are stored in the local SQLite library. **Saved results** searches the local index. **History** records opened items and the last observed position for accessible players and **Favorites** and **Collections** organize them. The Sites screen lists the installed sources and can disable or enable search on verified recipes.

To browse a site you add yourself, open **Sites**, paste its address, optionally give it a name, and choose **Add website**. Use **Open** under **Saved websites** to browse it in the filtered tab. Use a full `http://` address for sites that require plain HTTP. Saved websites persist across restarts. To include that site's catalog in **Search sites**, add a validated recipe using the picker or recipe commands below.

```sh
mediadesk new https://example.org/catalog --out catalog.json
mediadesk validate catalog.json --static
mediadesk validate catalog.json --live --query "sample" --json
mediadesk validate catalog.json --live --query "sample" --install
mediadesk recipes test-all --query "film" --json
```

An extraction expression returns an array of objects with an ID, title and media page URL. The optional gate and scroll fields control page interactions. Review recipe JavaScript before running live validation. The install command requires a clean live pass and creates a new file without overwriting an existing recipe. Restart MediaDesk to load it. If a site moves, edit a copy of its recipe and keep its ID. Run `mediadesk validate candidate.json --live --install --replace` to replace the installed recipe after a clean live pass. The command retains the previous file as a backup. For a live playback diagnostic, run `mediadesk validate tests/fixtures/archive-playback.json --live --visible --trace-resources --json` from the repository. The optional `--network host-only` or `--network direct` modes affect only the ephemeral validation session. The picker saves a draft under the app's XDG config directory in `drafts/`. Edit the draft to add site search if needed.

Enable downloads in **Settings** to show the player tab's download button. Downloads use the installed `yt-dlp` and save under `~/MediaDesk/downloads/<host>/`.

## Playback controls and recovery

A desktop playback bar appears in the site tab when MediaDesk can see an HTML media player. It offers play and pause, seeking when supported, mute, speed, full-screen tab viewing, and an always-on-top floating tab. If a site blocks autoplay, start the video from the site's own Play button first. Some cross-origin frames and protected players remain accessible only through their built-in controls.

Domain recovery is opt-in. Put explicitly trusted moves in `~/.config/mediadesk/domains.json`:

```json
{"my-recipe": {"from": "https://original.example", "to": "https://moved.example"}}
```

The ID must match an enabled recipe. After two DNS or HTTP 5xx failures, MediaDesk tries the candidate with the existing recipe and its normal filters. It saves the new address only after a search returns valid catalog results. An invalid candidate is flagged for review, leaving the last working address active. Automatic checks update addresses only. Use the explicit recipe replacement command when the site also changed its paths or selectors. Set `domain-directory.url` in the app's config directory to refresh the same JSON format weekly from a trusted HTTPS endpoint. Local entries take precedence. The Sites view shows recovered addresses and candidates that need review. Remove an unwanted candidate from the map and use `mediadesk recipes reset-domain ID` to restore the recipe’s original address.

## AppImage build

On an x86-64 Debian 12 build system with the Rust toolchain, the platform build dependencies from SPEC.md, `libsqlite3-dev`, and a trusted appimagetool executable, run:

```sh
APPIMAGETOOL=/path/to/appimagetool packaging/build-appimage.sh
```

The script places the AppImage and its SHA-256 checksum in `dist/`. The app uses the host GTK, WebKitGTK, and GStreamer runtimes. Test the artifact on Debian and Fedora before distributing it.

To build the Debian 12 preview on a Fedora host, use the container recipe and package its binaries:

```sh
podman build -f packaging/Containerfile.debian12 -t localhost/mediadesk-debian12:preview .
mkdir -p dist/debian12-bin
podman run --rm --network none localhost/mediadesk-debian12:preview \
    tar -C /work/target/release -cf - mediadesk mediadesk-window |
    tar -C dist/debian12-bin -xf -
MEDIADESK_BIN_DIR=dist/debian12-bin \
    MEDIADESK_APPIMAGE_OUTPUT=dist/MediaDesk-x86_64-debian12.AppImage \
    APPIMAGETOOL=/path/to/appimagetool packaging/build-appimage.sh
```

For offline packaging, set `APPIMAGE_RUNTIME` to a verified x86-64 runtime file.
