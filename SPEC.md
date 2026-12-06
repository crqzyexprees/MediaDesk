## Mermaid Diagram

**Type:** flowchart

```mermaid
flowchart LR
    subgraph PRE["Startup Preflight (before any window)"]
        DOC["doctor: webkit2gtk-4.1, gstreamer, bwrap, GDK_BACKEND"]
        REEXEC["re-exec GDK_BACKEND=x11"]
        CA["tier 2: build CA bundle, set SSL_CERT_FILE"]
    end

    subgraph UI["Native Window (tao + GTK3)"]
        SHELL["Shell WebView<br/>tabs / search / results"]
        SITE1["Site WebView 1"]
        SITE2["Site WebView 2"]
        SITE3["Site WebView 3"]
        SHELL -.->|"bounds toggle"| SITE1
        SHELL -.->|"bounds toggle"| SITE2
        SHELL -.->|"bounds toggle"| SITE3
    end

    subgraph SESSION["WebKitNetworkSession (shared, one instance)"]
        PROXYCFG["set_proxy_settings<br/>127.0.0.1:PORT + ignore-hosts"]
        JAR["shared cookie jar"]
    end

    subgraph IPC["IPC Bus"]
        BUS(("ipc"))
    end

    subgraph CORE["Core Engine"]
        RECIPES["Recipe Store"]
        EXTRACT["Extractor"]
        RATE["Rate Limiter"]
        UA["UA Overrider"]
    end

    subgraph NET["Network Filtering"]
        PROXY["hudsucker on 127.0.0.1:0"]
        BLOCK["CONNECT Host Blocker"]
        MITM["TLS MITM (optional)"]
        ADBLOCK["Adblock Engine"]
        COSMETIC["Cosmetic CSS Injector"]
    end

    subgraph LISTS["Filter Lists"]
        EASYLIST["EasyList"]
        EASYPRIV["EasyPrivacy"]
        UBLOCK["uBlock Lists"]
        CUSTOM["Custom per-site Lists"]
    end

    PICKER["Element Picker Overlay"]

    subgraph DB["SQLite DB (FTS5)"]
        T_SITES[("sites")]
        T_RECIPES[("recipes")]
        T_MEDIA[("media")]
        T_TAGS[("tags")]
        T_HISTORY[("history")]
        T_FAV[("favorites")]
        T_HOSTS[("blocked_hosts")]
    end

    INHIBIT["D-Bus screensaver inhibit"]
    INTERNET["Internet (upstream)"]

    DOC --> REEXEC --> CA --> PROXYCFG
    PROXYCFG --> PROXY
    PROXY --> BLOCK --> MITM --> INTERNET
    MITM --> ADBLOCK
    ADBLOCK --> COSMETIC
    COSMETIC -->|"inject CSS"| SITE1
    EASYLIST --> ADBLOCK
    EASYPRIV --> ADBLOCK
    UBLOCK --> ADBLOCK
    CUSTOM --> ADBLOCK
    ADBLOCK -->|"blocked hosts"| T_HOSTS

    SESSION --- SITE1
    SESSION --- SITE2
    SESSION --- SITE3
    JAR --- SESSION

    SHELL <--> BUS
    BUS <--> RECIPES
    BUS <--> EXTRACT
    BUS <--> RATE
    BUS <--> UA

    PICKER -->|"inject overlay"| SITE1
    PICKER -->|"writes recipe"| RECIPES
    RECIPES <--> T_RECIPES
    EXTRACT --> T_MEDIA
    T_MEDIA --- T_TAGS
    T_MEDIA --- T_HISTORY
    T_MEDIA --- T_FAV
    SITE1 --> INHIBIT
```


Below is the complete spec, Linux-only, paste-ready as `SPEC.md`. Build strictly in the order in §20.

---

# SPEC.md — MediaDesk

A single-user Linux desktop application that aggregates media listings from many independently-configured websites into one searchable local library, opens each site's own page in an ad-filtered embedded WebKit view, and lets the user add new sites without recompiling.

**Target platform:** Linux, X11/XWayland, GTK 3 + WebKitGTK 4.1. Nothing else.

**Status:** greenfield. Milestones in §20 are sequential and gated on acceptance criteria.

---

## 1. Purpose

One window. One search box. Many sites.

The user adds sites by URL or from a bundled directory. The app extracts listings from those sites, indexes them locally, and presents them as a unified grid. Clicking a result opens the real site page in an embedded webview with third-party ads and trackers filtered out, and the site's own player runs untouched. The app never reimplements a player and never re-hosts media.

## 2. Non-goals

- Not a downloader (optional `yt-dlp` shell-out only, §17.4).
- No accounts, no sync, no server component.
- No mobile, no browser extension.
- No macOS or Windows support. No portability shims.
- No native Wayland support in v1 (XWayland only, see §14).
- No Flatpak in v1.
- No bypassing of paywalls or logins beyond a persistent cookie jar.

## 3. Glossary

| Term | Meaning |
|---|---|
| **Recipe** | A declarative JSON document describing how to search and extract from one site |
| **Kind** | `vod`, `hls`, `progressive`, `gif`, `gallery` — drives player and extraction profile |
| **Gate** | A required click or wait before a page yields usable content |
| **Chrome** | The app's own UI webview, distinct from site webviews |
| **Session** | The single shared `WebKitNetworkSession` that carries the proxy and cookie jar |
| **Validate** | The pass/fail check that a recipe still matches live markup |

## 4. Architecture

The diagram above is authoritative. Summary:

- Preflight runs before any window exists, and may re-exec the process pinned to X11.
- `tao` owns one native window; GTK 3 provides the widget tree.
- One **chrome webview** renders local UI assets over a custom protocol.
- Site pages are **child webviews**, one per tab, hidden by setting zero bounds. Max 8 live; destroy on close.
- **One** `WebKitNetworkSession` is created at startup, carries the loopback proxy configuration, and is shared by the chrome webview and every child webview. A webview not bound to it is a bug.
- All traffic flows through a **localhost proxy** applying host blocking, optional TLS interception, and cosmetic CSS.
- Extraction runs as JS inside the live child webview via `run_javascript`, so the app inherits real cookies, real JS, real challenge clearance, and no bot fingerprint.
- Everything typed crosses an **IPC bus** with tagged request/response envelopes.

## 5. Stack

```toml
wry            = "0.50"
tao            = "0.34"
gtk            = "0.18"
webkit2gtk     = { version = "2.0", features = ["v2_40"] }
glib           = "0.20"
gio            = "0.20"
zbus           = "4"
hudsucker      = { version = "0.24", features = ["rcgen-ca", "http2"] }
adblock        = "0.10"
rusqlite       = { version = "0.32", features = ["bundled", "fts5"] }
reqwest        = { version = "0.12", features = ["stream", "cookies"] }
tokio          = { version = "1", features = ["full"] }
serde          = { version = "1", features = ["derive"] }
serde_json     = "1"
url            = "2"
regex          = "1"
directories    = "5"
anyhow         = "1"
thiserror      = "1"
tracing        = "0.1"
tracing-subscriber = "0.3"
```

Pin `adblock`, `wry`, and `webkit2gtk` exactly. All three move fast.

`webkit2gtk` is a direct dependency, not merely transitive: the proxy attaches through its network-session API, which `wry` does not expose.

## 6. Repository layout

```
Cargo.toml
SPEC.md
src/
  main.rs                 preflight, event loop, window, app state
  cli.rs                  subcommand dispatch
  platform/preflight.rs   dependency, backend, sandbox checks
  platform/session.rs     WebKitNetworkSession creation + proxy attach
  platform/ca.rs          tier-2 bundle assembly, SSL_CERT_FILE
  platform/inhibit.rs     D-Bus screensaver inhibit
  webview/shell.rs        chrome webview, IPC dispatch
  webview/tab.rs          child webview lifecycle, bounds, session binding
  webview/inject.rs       init scripts: anti-adblock shim, cosmetic CSS, picker
  net/proxy.rs            hudsucker server, block decisions, upstream forward
  net/adblock.rs          engine wrapper, list load/refresh, cosmetic generation
  net/limits.rs           per-host rate limiter, concurrency semaphore
  engine/recipe.rs        schema types, load, validate, gallery
  engine/extract.rs       script exec, scroll driver, post-processors
  engine/picker.rs        overlay injection, selector scoring
  engine/validate.rs      static + live validation
  engine/prompt.rs        LLM prompt generation
  db/mod.rs               connection, migrations
  db/queries.rs           all SQL
  ipc/mod.rs              envelope types
recipes/                  shipped gallery (§11)
lists/                    bundled seed blocklist
ui/                       chrome assets
packaging/                AppImage recipe, .desktop file
tests/                    recipe fixtures, proxy unit tests
```

## 7. Core types

```rust
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind { Vod, Hls, Progressive, Gif, Gallery }

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Author { Hand, Picker, Llm }

#[derive(Serialize, Deserialize)]
pub struct Recipe {
    pub schema: u16,                        // must equal CURRENT_SCHEMA (1)
    pub id: String,                         // slug, unique
    pub label: String,
    #[serde(rename = "match")]
    pub match_hosts: Vec<String>,           // glob, e.g. "*.example.cc"
    pub media_kind: MediaKind,
    pub search_url: Option<String>,         // must contain "{q}"
    pub listing_url: Option<String>,
    pub scroll: Option<ScrollSpec>,
    pub extract: String,                    // JS expression yielding [Item]
    pub post: Vec<PostStep>,
    pub player: PlayerSpec,
    pub gate: Option<GateSpec>,
    pub antiadblock: Option<AntiAdblockSpec>,
    pub sources: Option<SourceSpec>,
    #[serde(default)] pub adblock: AdblockOverride,
    #[serde(default)] pub headers: HeaderOverride,
    pub rate: RateSpec,
    pub author: Author,
    pub verified_at: Option<i64>,           // unix seconds
}

#[derive(Serialize, Deserialize)]
pub struct ScrollSpec { pub selector: String, pub max_pages: u8, pub settle_ms: u64 }

#[derive(Serialize, Deserialize)]
pub struct PlayerSpec { pub url_pattern: String, pub autoplay: bool, pub fullscreen_ok: bool }

#[derive(Serialize, Deserialize)]
pub struct GateSpec { pub wait_for: Vec<String>, pub max_hops: u8, pub settle_ms: u64 }

#[derive(Serialize, Deserialize)]
pub struct AntiAdblockSpec { pub spoof: Vec<String>, pub fallback_reload: bool }

#[derive(Serialize, Deserialize)]
pub struct SourceSpec { pub tab_selector: String, pub quality_order: Vec<String> }

#[derive(Serialize, Deserialize, Default)]
pub struct AdblockOverride { pub extra_block: Vec<String>, pub hide: Vec<String> }

#[derive(Serialize, Deserialize, Default)]
pub struct HeaderOverride { pub user_agent: Option<String>, pub referer: Option<String> }

#[derive(Serialize, Deserialize)]
pub struct RateSpec { pub min_interval_ms: u64, pub max_concurrent: u8 }

#[derive(Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub url: String,
    pub title: String,
    pub thumb: Option<String>,
    pub duration: Option<f64>,
    pub tags: Vec<String>,
    pub parent: Option<String>,             // show id, for episode records
}
```

`extract` must evaluate to an array of `Item`-shaped objects. Missing `id`, `url`, or `title` on any element is a validation failure, not a warning.

## 8. Recipe validation rules

Reject on load with a precise error if any hold:

1. `schema != CURRENT_SCHEMA`.
2. `id` not matching `^[a-z0-9-]{2,40}$`, or duplicate.
3. `match_hosts` empty.
4. Neither `search_url` nor `listing_url` present.
5. `search_url` present without `{q}`.
6. `extract` not shaped as a JS expression (must start with `(` and end with `)` or `)()`).
7. `player.url_pattern` empty.
8. `media_kind == Hls` and `player.autoplay == false`.
9. `rate.min_interval_ms < 300`.
10. Any `post` step references an unknown op.

## 9. Network layer

**Proxy attach is per-session, never per-process.** Do not use `http_proxy`/`https_proxy`: WebKitGTK honours them inconsistently across versions and they leak into subprocesses. Use the network session API.

```rust
// platform/session.rs — called once at startup, before any webview exists
let session = webkit2gtk::NetworkSession::new("mediadesk", /* ephemeral */ None, /* data */ None);
let proxy = webkit2gtk::NetworkProxySettings::new(Some("127.0.0.1"), Some(port), None, None, None);
proxy.add_ignore_host("localhost");
proxy.add_ignore_host("127.0.0.1");
session.set_proxy_settings(Some(&proxy));
```

Bind the proxy to `127.0.0.1:0` and read the assigned port. Never a fixed port. Store the session in app state; every `WebView` is created against it. Add a debug assertion that no webview is created without it.

**Tier 1 (always on).** Host matching inside `should_intercept_connect`. Blocked → immediate tunnel close, never a timeout; players stall waiting on dead ad calls. Allowlist check first, then block, then forward.

**Tier 2 (opt-in, Linux-specific).** `RcgenAuthority`. Trust it two ways, in preference order:

1. **No-sudo, default.** Concatenate the current system CA bundle with the generated CA into `~/.local/share/mediadesk/ca-bundle.pem`, then set `SSL_CERT_FILE` to that path **before** the session is created. glib-networking honours it. Hash the system bundle on every start and rebuild if it changed, so distro CA updates are not masked.
2. **System, documented, needs root.** Copy the CA to `/etc/pki/trust/anchors/` + `update-ca-certificates` (Debian) or `/etc/pki/ca-trust/source/anchors/` + `update-ca-trust` (Fedora). Provide install and uninstall.

Store CA and key in `~/.local/share/mediadesk/` with mode `0600`. Regenerate rather than migrate if unreadable.

**Tier 3 (always on).** Cosmetic filtering: `url_cosmetic_resources()` per navigation, compiled to `{ display: none !important }` CSS, injected as an init script. Per-recipe `adblock.hide` selectors append.

**Tier-2 body rewrites must preserve `Content-Length`.**

## 10. Anti-adblock layer

Injected before any site script:

```js
Object.defineProperty(window, 'canRunAds', { get: () => true, set: () => {} });
window.adblockDetected = false;
window.adBlockEnabled = false;
const s = document.createElement('style');
s.textContent = '#adblock-bait,.ad-banner,[id*="bait"]{display:block!important;height:90px!important}';
document.addEventListener('DOMContentLoaded', () => document.head.append(s));
```

Append each `antiadblock.spoof` snippet. If `player` never initialises within 8s and `fallback_reload` is set: disable adblock for that tab, reload once, set a tab badge.

## 11. Bundled gallery

Ship one validated file per site, all `author: hand`:

`lookmovie2.to`, `fmovies.co`, `soap2day.day`, `rivestream.app`, `onionplay.io`, `goojara.to`, `projectfreetv.sx`, `m4uhd.page`

Plus `recipes/_template.json` with every field present and commented.

## 12. Extraction engine

1. Resolve target URL from recipe + query.
2. Navigate, wait for `DOMContentLoaded`.
3. Run gates: for each `wait_for` selector, poll up to 10s, click, wait `settle_ms`.
4. If `scroll` present, loop: scroll, wait `settle_ms`, stop at `max_pages` or when count stops growing.
5. `run_javascript(extract)`.
6. Apply `post` steps in order.
7. Normalise: absolutise URLs, trim, drop entries missing required fields, dedupe on `id`.
8. Upsert into `media` with `first_seen`/`last_seen`.

Post-step ops: `regex {field, pattern, group}`, `json_path {field, path}`, `prefix {field, value}`, `strip {field, chars}`.

## 13. Element picker

Toolbar toggle injects an overlay. User clicks, in order: a result card, the title node, the thumbnail node. The overlay:

1. Walks up to the nearest ancestor matching `li,article,div[data-*]`.
2. Builds a selector preferring `[data-id]`, `[data-video-id]`, then stable classes (reject hashed classes matching `/[a-z]+-[a-z0-9]{6,}/`), then `:nth-of-type`.
3. Scores candidates by document-wide uniqueness; takes the highest.
4. Emits a draft `extract` body and posts the recipe to the shell.

Drafts are always `author: picker` and unverified until validated.

## 14. Platform requirements

| Concern | Requirement |
|---|---|
| Toolkit | GTK 3 + WebKitGTK 4.1 (`webkit2gtk-4.1`), version ≥ 2.40 |
| Display server | **X11 pinned.** Re-exec with `GDK_BACKEND=x11` if unset or `wayland`. XWayland is fine; native Wayland is not supported in v1 |
| Compositing | On artefacts, set `WEBKIT_DISABLE_COMPOSITING_MODE=1` and retry once |
| Sandbox | Requires `bubblewrap`. If absent, set `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1` and warn |
| MSE / HLS | `gstreamer1.0-plugins-bad`, `gstreamer1.0-libav`, `gstreamer1.0-plugins-good` |
| CA trust | §9 tier 2 via `SSL_CERT_FILE` bundle |
| Audio | PipeWire or PulseAudio, no action |
| Screen blanking | `org.freedesktop.ScreenSaver.Inhibit` during playback; release on pause/close |
| Paths | `directories`: config `~/.config/mediadesk`, data `~/.local/share/mediadesk` |
| Signing | none |

**Preflight runs before any window is created** and fails loudly with exact distro packages:

```
Debian/Ubuntu: sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  gstreamer1.0-plugins-bad gstreamer1.0-libav bubblewrap build-essential pkg-config
Fedora:        sudo dnf install webkit2gtk4.1-devel gtk3-devel libsoup3-devel \
  gstreamer1-plugins-bad-free gstreamer1-libav bubblewrap
Arch:          sudo pacman -S webkit2gtk-4.1 gtk3 libsoup3 \
  gst-plugins-bad gst-libav bubblewrap base-devel
```

Refuse to start if `webkit2gtk-4.1` is missing or older than 2.40, or if the gstreamer plugins are absent. Missing `bubblewrap` is a warning only.

## 15. CLI surface

```
mediadesk run
mediadesk doctor [--json]
mediadesk new <url> [--out <path>] [--html-sample]
mediadesk validate <recipe...> [--static] [--live] [--json]
mediadesk lists sync [--force]
mediadesk recipes test-all
mediadesk ca install | uninstall | status
```

`validate` exit codes: `0` pass, `2` partial (items found, fields missing), `3` fail.
`doctor` exit codes: `0` pass, `1` warnings only, `4` blocking failure.

Run `doctor` before filing any bug and include `--json` output.

## 16. LLM authoring workflow

`mediadesk new` prints a filled prompt: the schema block, a truncated live HTML sample, and the extraction contract. The response is pasted back or written via `--out`.

- Drafts are `author: llm`, `verified_at: null`.
- Unverified recipes carry a warning badge and never auto-enable.
- Five sites per batch; repair rate degrades beyond that.
- Repair loop: `validate --static` → `validate --live` → edit → repeat. Report exact failing selector counts, never "it's broken".

## 17. Persistence

```sql
CREATE TABLE sites(id TEXT PRIMARY KEY, label TEXT, base_url TEXT,
  enabled INTEGER DEFAULT 1, adblock_mode TEXT DEFAULT 'on', added_at INTEGER);
CREATE TABLE recipes(id TEXT PRIMARY KEY, site_id TEXT, json TEXT,
  author TEXT, verified_at INTEGER, updated_at INTEGER);
CREATE TABLE media(id INTEGER PRIMARY KEY, site_id TEXT, external_id TEXT,
  url TEXT, title TEXT, thumb TEXT, duration REAL, parent TEXT,
  first_seen INTEGER, last_seen INTEGER, UNIQUE(site_id, external_id));
CREATE TABLE tags(id INTEGER PRIMARY KEY, name TEXT UNIQUE);
CREATE TABLE media_tags(media_id INTEGER, tag_id INTEGER, PRIMARY KEY(media_id, tag_id));
CREATE TABLE history(media_id INTEGER, played_at INTEGER, position_s REAL, completed INTEGER);
CREATE TABLE favorites(media_id INTEGER PRIMARY KEY, added_at INTEGER);
CREATE TABLE collections(id INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE collection_items(collection_id INTEGER, media_id INTEGER);
CREATE TABLE blocked_hosts(host TEXT PRIMARY KEY, source TEXT, enabled INTEGER DEFAULT 1);
CREATE TABLE domain_map(canonical TEXT PRIMARY KEY, current_domain TEXT, checked_at INTEGER);
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
CREATE VIRTUAL TABLE media_fts USING fts5(title, tags, content='media', content_rowid='id');
```

DB lives at `~/.local/share/mediadesk/library.db`, mode `0600`. `first_seen`/`last_seen` drive freshness ranking. Never dedupe on URL.

### 17.4 Optional downloads

Shell out to `yt-dlp` with the recipe's referer, into `~/MediaDesk/downloads/<site>/`. Track state in `settings`. Absent binary is not an error.

## 18. UI

Tab strip with per-tab adblock indicator and reload; search box with 400 ms debounce; results streamed per-site, six sites concurrent, cancel button; grid cards open a player tab; Sites manager (enable, disable, edit recipe, per-site blocklist, delete); Settings (proxy port, tier-2 toggle, list updater with counts, picker toggle, downloads); History and Favorites views.

Chrome assets served from `mediadesk://` so they render offline and cannot be blocked.

## 19. Domain resolution

Weekly: fetch the directory page, parse entries, upsert `domain_map`. When a recipe's host fails DNS or returns 5xx twice, rewrite the host from `canonical`, re-validate, and flag the recipe for review on failure.

## 20. Milestones

Each is done only when its acceptance criteria pass.

| # | Deliverable | Acceptance |
|---|---|---|
| 0 | Preflight + `doctor` | All five dependency classes reported; missing `webkit2gtk` exits 4 with the apt line; missing `bubblewrap` exits 1; version < 2.40 rejected |
| 1 | Window, chrome webview, one child tab | Launches; UI renders; hardcoded URL loads in child webview; re-exec to X11 verified by reading `GDK_BACKEND` at runtime; tab close destroys the widget with no GTK warning on stderr |
| 2 | Session + proxy + host blocklist | Proxy settings applied to the shared session; a webview created without the session is caught by test; blocked host absent from network log; blocked request resolves < 50 ms; match/allowlist unit tests |
| 3 | Adblock engine + cosmetic CSS | Lists load; a known ad selector hidden on a live page; per-site override applies |
| 4 | Anti-adblock shim + gate handler | Bait page reports ads present; 2-hop gate recipe reaches content; fallback reload fires and logs |
| 5 | Schema, validation, CLI `new`/`validate` | 10 rule tests pass; exit codes correct against fixtures |
| 6 | Extraction engine + scroll driver | 20+ items from a live page; dedupes; post-steps transform correctly |
| 7 | SQLite, search fan-out, grid, player tab | Search across 3 recipes returns sectioned results; clicking plays |
| 8 | Element picker | Produces a working recipe on an unseen page |
| 9 | History, favorites, collections, FTS | All views functional; FTS ranked hits |
| 10 | CA tier 2, domain resolver, settings, downloads | `ca install` bundle contains system CAs plus local CA; `ca uninstall` restores prior behaviour; dead domain self-heals |

## 21. Risks

- **Native Wayland.** Child-webview geometry and stacking break opaquely. Pin X11; no Wayland work in v1.
- **`SSL_CERT_FILE` is process-wide.** It affects every child process. Build from the live system store, re-hash each start.
- **Sandbox vs loopback proxy.** If bwrap blocks the proxy, requests hang rather than fail. The `bubblewrap` check and ignore-hosts list are both load-bearing.
- **Distro drift.** WebKitGTK 4.1 is absent on older LTS. Detect and name the version requirement; do not crash on a symbol error.
- **Rule rot.** Weekly sync, per-site overrides outside the binary, validate gate.
- **Anti-adblock escalation.** Always keep the fallback reload; never ship a recipe that hard-fails without adblock.
- **Webview memory.** Cap 8 live tabs; destroy on close; no background retention.
- **`adblock` API churn.** Pin it; wrap it in `net/adblock.rs` so upgrades touch one file.

## 22. Definition of done

On a clean Debian 12 container with only the §14 packages installed: `doctor` passes, the app launches under XWayland, a picked site plays with ads filtered, results land in history, and no step requires `sudo`. Fresh clone → `cargo build --release` → working app with no manual source edits.

## 23. Packaging

Single `AppImage` from a release build plus `ui/`, `recipes/`, `lists/`. No Flatpak in v1: its sandbox fights both the loopback proxy and `SSL_CERT_FILE`.

Ship `packaging/mediadesk.desktop` with `Exec=mediadesk run` and `StartupWMClass=mediadesk`; install to `~/.local/share/applications/`. No systemd unit.

Print the `webkit2gtk` ABI the build targets in `doctor --json` so users can tell whether their distro will run it.

---

Two checks worth doing before milestone 2 rather than after: confirm your `webkit2gtk-4.1` is ≥ 2.40 (older builds lack `set_proxy_settings` on the session), and confirm you can spawn a `WebKitNetworkSession` in a throwaway GTK window. If either fails the proxy design changes, and that is much cheaper to learn at hour one.
