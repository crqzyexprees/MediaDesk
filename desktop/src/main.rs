mod catalog;
mod controls;
mod download;
mod extract;
mod filter;
mod inhibit;
mod inspection;
mod picker;
mod playback;
mod profiles;
mod proxy;
mod pull;
mod stream;
mod universal;

use gtk::prelude::*;
use mediadesk::{
    app_dir,
    recipe::{self, Recipe},
    search::{SearchScope, WebsitePages},
    storage::Library,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::unix::WindowExtUnix,
    window::{Fullscreen, Window, WindowBuilder},
};
use webkit2gtk::{
    NetworkProxyMode, NetworkProxySettings, PermissionRequestExt, SettingsExt,
    UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime,
    WebContextExt, WebViewExt, WebsiteDataManagerExt,
};
use wry::{
    http::{Request, Response},
    WebContext, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
};

const SHELL: &str = "mediadesk://app/index.html";
const COLLECTION: &str = "https://archive.org/details/movies";
const MAX_IPC_BYTES: usize = 524_288;
const MAX_TABS: usize = 8;

const ANTIADBLOCK_SHIM: &str = r#"
try {
    Object.defineProperty(window, 'canRunAds', { get: () => true, set: () => {} });
} catch (_) {}
window.adblockDetected = false;
window.adBlockEnabled = false;
const __mdBait = document.createElement('style');
__mdBait.textContent = '#adblock-bait,.ad-banner,[id*="bait"]{display:block!important;height:90px!important}';
if (document.head) document.head.append(__mdBait);
else document.addEventListener('DOMContentLoaded', () => document.head?.append(__mdBait), { once: true });
"#;

const GTK_CHROME_CSS: &str = r#"
.md-tab-strip {
    background-color: #090d12;
    border-bottom: 1px solid rgba(255, 255, 255, 0.07);
    padding: 4px 8px;
}
.md-toolbar {
    background-color: #0d1219;
    border-bottom: 1px solid rgba(255, 255, 255, 0.07);
    padding: 4px 10px;
}
.md-player-bar {
    background-color: #0a0e14;
    border-top: 1px solid rgba(255, 255, 255, 0.08);
    padding: 6px 12px;
}
.md-tab-strip button,
.md-toolbar button,
.md-player-bar button {
    background-image: none;
    background-color: transparent;
    color: #cbd5e1;
    border: 1px solid transparent;
    border-radius: 7px;
    padding: 4px 9px;
    min-height: 26px;
    min-width: 26px;
    box-shadow: none;
    text-shadow: none;
    -gtk-icon-shadow: none;
}
.md-tab-strip button:hover,
.md-toolbar button:hover,
.md-player-bar button:hover {
    background-color: rgba(255, 255, 255, 0.09);
    color: #f8fafc;
}
.md-icon-btn {
    padding: 4px 7px;
    font-size: 14px;
}
.md-pill-btn {
    background-color: rgba(255, 255, 255, 0.05);
    border-color: rgba(255, 255, 255, 0.08);
    font-size: 12px;
    font-weight: 600;
    padding: 4px 10px;
}
.md-tab-active,
.md-active {
    background-color: rgba(52, 211, 153, 0.16);
    border-color: rgba(52, 211, 153, 0.35);
    color: #6ee7b7;
}
.md-tab-close {
    padding: 2px 6px;
    color: #64748b;
}
.md-tab-close:hover {
    color: #f87171;
    background-color: rgba(248, 113, 113, 0.14);
}
.md-time {
    color: #cbd5e1;
    font-family: monospace;
    font-size: 12px;
    padding: 0 4px;
}
.md-muted {
    color: #8b98a8;
    font-size: 12px;
}
scale.md-seek trough,
scale.md-volume trough {
    background-color: rgba(255, 255, 255, 0.14);
    border: none;
    border-radius: 999px;
    min-height: 5px;
}
scale.md-seek highlight,
scale.md-volume highlight {
    background-color: #34d399;
    border: none;
    border-radius: 999px;
}
scale.md-seek slider,
scale.md-volume slider {
    background-image: none;
    background-color: #f8fafc;
    border: 2px solid #34d399;
    border-radius: 999px;
    min-width: 13px;
    min-height: 13px;
    margin: -4px;
    box-shadow: 0 1px 6px rgba(0, 0, 0, 0.5);
}
"#;

fn install_gtk_theme() {
    if let Some(screen) = gtk::gdk::Screen::default() {
        let provider = gtk::CssProvider::new();
        if provider.load_from_data(GTK_CHROME_CSS.as_bytes()).is_ok() {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    }
}

#[derive(Debug)]
pub enum Action {
    Ready,
    Open,
    Reload,
    FocusPlayer,
    AutoFocus(u64),
    FocusResult(u64, Result<bool, String>),
    DirectStream,
    DirectStreamResolved {
        tab_id: u64,
        page_url: String,
        title: String,
        result: Result<String, String>,
    },
    Pick,
    Download,
    DownloadFinished,
    Close,
    SelectTab(u64),
    CloseTab(u64),
    ShowLibrary,
    FixtureLoaded,
    IpcError(String),
    Library(Command),
    Found {
        request: u64,
        recipe: Box<Recipe>,
        result: Result<extract::Extracted, String>,
        recovery: Option<mediadesk::domains::Recovery>,
    },
    UniversalFound {
        request: u64,
        site_id: String,
        site_label: String,
        result: Result<Vec<mediadesk::recipe::Item>, String>,
    },
    SearchDone(u64),
    Playback {
        generation: u64,
        sample: Option<playback::Sample>,
        for_item: bool,
    },
    Media(controls::MediaCommand),
    MediaError(u64, String),
    ListsRefreshed(Result<String, String>),
    PulledLinks {
        collection_id: i64,
        result: Result<Vec<(String, String)>, String>,
    },
}

#[derive(Debug, Deserialize)]
pub struct LinkEntry {
    pub url: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    RefreshLists,
    Search {
        request: u64,
        query: String,
        /// `all-sources` (default), `all-collections`, or `collection` with `collection_id`.
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        collection_id: Option<i64>,
    },
    SearchMore {
        request: u64,
    },
    SetWebsiteEnabled {
        id: i64,
        enabled: bool,
    },
    SmokeSources {
        labels: Vec<String>,
    },
    Cancel,
    View {
        view: String,
        query: String,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        collection_id: Option<i64>,
    },
    Play {
        key: i64,
    },
    Favorite {
        key: i64,
        selected: bool,
    },
    RemoveHistory {
        key: i64,
    },
    ClearHistory,
    Settings,
    Downloads {
        enabled: bool,
    },
    InspectionHosts {
        text: String,
    },
    Sites,
    SetSite {
        id: String,
        enabled: bool,
    },
    AddWebsite {
        url: String,
        label: String,
        #[serde(default)]
        collection_id: Option<i64>,
    },
    OpenWebsite {
        id: i64,
    },
    OpenUrl {
        url: String,
        #[serde(default)]
        label: Option<String>,
    },
    SetWebsiteSearchUrl {
        id: i64,
        search_url: String,
    },
    RemoveWebsite {
        id: i64,
    },
    Collections,
    Collection {
        id: i64,
    },
    CreateCollection {
        name: String,
    },
    RenameCollection {
        id: i64,
        name: String,
    },
    DeleteCollection {
        id: i64,
    },
    CollectionItem {
        id: i64,
        key: i64,
        add: bool,
    },
    CollectionWebsite {
        id: i64,
        website_id: i64,
        add: bool,
    },
    SetCollectionWebsiteEnabled {
        id: i64,
        website_id: i64,
        enabled: bool,
    },
    SetAllCollectionWebsitesEnabled {
        id: i64,
        enabled: bool,
    },
    ExportCollection {
        id: i64,
    },
    BulkAddWebsites {
        #[serde(default)]
        collection_id: Option<i64>,
        links: Vec<LinkEntry>,
    },
    PullLinks {
        url: String,
        collection_id: i64,
    },
    UiPrefs {
        theme: String,
        accent: String,
        nav: String,
        #[serde(default)]
        autolock: u32,
    },
    Lock,
    Unlock {
        pin: String,
    },
    SwitchProfile {
        id: String,
        #[serde(default)]
        pin: Option<String>,
    },
    CreateProfile {
        name: String,
        color: String,
        #[serde(default)]
        pin: Option<String>,
    },
    RenameProfile {
        id: String,
        name: String,
    },
    DeleteProfile {
        id: String,
    },
    SetPin {
        #[serde(default)]
        current_pin: Option<String>,
        #[serde(default)]
        new_pin: Option<String>,
    },
}

struct SmokeConfig {
    url: Option<String>,
    empty_ok: bool,
    controls: bool,
    picker: bool,
    website: bool,
    source: Option<String>,
    query: Option<String>,
    multi: bool,
}

impl SmokeConfig {
    fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let url = env::var("MEDIADESK_SMOKE_URL").ok();
        if url
            .as_ref()
            .is_some_and(|s| !s.starts_with("http://127.0.0.1:"))
        {
            return Err("Smoke fixture must be on the IPv4 loopback interface".into());
        }
        let active = url.is_some();
        let source = url
            .as_ref()
            .and_then(|_| env::var("MEDIADESK_SMOKE_SOURCE").ok());
        let query = source
            .as_ref()
            .map(|_| env::var("MEDIADESK_SMOKE_QUERY").unwrap_or_else(|_| "fixture".to_owned()));
        let multi = source.as_ref().is_some_and(|ids| ids.contains(','));
        Ok(Self {
            url,
            empty_ok: active && env::var_os("MEDIADESK_SMOKE_EMPTY_OK").is_some(),
            controls: active && env::var_os("MEDIADESK_SMOKE_CONTROLS").is_some(),
            picker: active && env::var_os("MEDIADESK_SMOKE_PICKER").is_some(),
            website: active && env::var_os("MEDIADESK_SMOKE_WEBSITE").is_some(),
            source,
            query,
            multi,
        })
    }

    fn active(&self) -> bool {
        self.url.is_some()
    }
}

fn send_shell(shell: &wry::WebView, message: Value) {
    if let Err(error) = shell.evaluate_script(&format!("window.receive({message})")) {
        eprintln!("Cannot update library: {error}");
    }
}

fn set_shell_text(shell: &wry::WebView, id: &str, message: &str) {
    let id = serde_json::to_string(id).expect("serializing a string");
    let message = serde_json::to_string(message).expect("serializing a string");
    if let Err(error) = shell.evaluate_script(&format!(
        "document.getElementById({id}).textContent = {message}"
    )) {
        eprintln!("Cannot update library status: {error}");
    }
}

fn dock_tab(floating: &mut Option<gtk::Window>, stack: &gtk::Stack, site: &gtk::Box) {
    if let Some(window) = floating.take() {
        window.remove(site);
        stack.add_named(site, "site");
        unsafe { window.destroy() };
    }
}

fn floating_fullscreen(window: &gtk::Window) -> bool {
    window
        .window()
        .is_some_and(|native| native.state().contains(gtk::gdk::WindowState::FULLSCREEN))
}

fn save_playback(
    library: &Library,
    item: Option<&mediadesk::storage::Entry>,
    sample: Option<playback::Sample>,
) {
    if let (Some(item), Some(sample)) =
        (item, sample.filter(|sample| sample.started || sample.ended))
    {
        if let Err(error) = library.record_playback(item.key, sample.position, sample.ended) {
            eprintln!("Could not save playback position: {error}");
        }
    }
}

fn configure_proxy(
    session: &webkit2gtk::WebContext,
    proxy: &proxy::Proxy,
) -> Result<(), Box<dyn std::error::Error>> {
    let manager = session
        .website_data_manager()
        .ok_or("Missing WebKit data manager")?;
    let mut settings = NetworkProxySettings::new(
        Some(&format!("http://{}", proxy.address)),
        &["localhost", "127.0.0.1", "::1"],
    );
    manager.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut settings));
    if let Some(inspection) = &proxy.inspection {
        inspection.install(session)?;
    }
    Ok(())
}

fn validate_live(
    args: &[String],
    config: &Path,
    proxy: &proxy::Proxy,
    data: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let [_, id, path, query, network, trace, visibility] = args else {
        return Err("Invalid live validation arguments".into());
    };
    let mut warnings = Vec::new();
    let recipe = if path == "-" {
        recipe::all(config, &mut warnings)
            .into_iter()
            .find(|recipe| &recipe.id == id)
            .ok_or("Recipe was not found")?
    } else {
        Recipe::load(Path::new(path))?
    };
    let session = webkit2gtk::WebContext::new_ephemeral();
    let content = match network.as_str() {
        "filtered" => {
            configure_proxy(&session, proxy)?;
            Some(filter::Filters::load(
                config,
                &data.join("filters"),
                std::slice::from_ref(&recipe),
                &mut warnings,
            )?)
        }
        "host-only" => {
            configure_proxy(&session, proxy)?;
            None
        }
        "direct" => {
            let manager = session
                .website_data_manager()
                .ok_or("Missing WebKit data manager")?;
            manager.set_network_proxy_settings(NetworkProxyMode::NoProxy, None);
            None
        }
        _ => return Err("Unknown diagnostic network mode".into()),
    };
    let clock = extract::RateClock::default();
    let result = gtk::glib::MainContext::default().block_on(extract::run(
        &session,
        content.as_deref(),
        &recipe,
        query,
        &clock,
        trace == "trace",
        visibility == "visible",
    ));
    let report = match result {
        Ok(result) => {
            let status = if result.items.is_empty() {
                "fail"
            } else if result.invalid != 0 {
                "partial"
            } else {
                "pass"
            };
            json!({
                "status": status,
                "items": result.items.len(),
                "invalid": result.invalid,
                "sample": result.items.first(),
            })
        }
        Err(error) => json!({"status": "fail", "error": error.to_string()}),
    };
    println!("{report}");
    Ok(())
}

fn shares_session(view: &webkit2gtk::WebView, session: &webkit2gtk::WebContext) -> bool {
    view.context().as_ref() == Some(session)
}

fn shell_response(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let found = request.uri() == SHELL;
    let body: &[u8] = if found {
        include_bytes!("../../ui/index.html")
    } else {
        b"Page unavailable"
    };
    Response::builder()
        .status(if found { 200 } else { 404 })
        .header("Content-Type", "text/html; charset=utf-8")
        .header(
            "Content-Security-Policy",
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; frame-src 'none'; base-uri 'none'",
        )
        .body(Cow::Borrowed(body))
        .unwrap()
}

fn attach_tab_shortcuts(widget: &impl WidgetExt, sender: EventLoopProxy<Action>) {
    widget.connect_key_press_event(move |_, event| {
        let key = event.keyval();
        let state = event.state();
        let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
        if key == gtk::gdk::keys::constants::F11 {
            let _ = sender.send_event(Action::Media(controls::MediaCommand::FullScreen));
            return gtk::glib::Propagation::Stop;
        }
        if key == gtk::gdk::keys::constants::F5
            || (ctrl
                && matches!(
                    key,
                    gtk::gdk::keys::constants::r | gtk::gdk::keys::constants::R
                ))
        {
            let _ = sender.send_event(Action::Reload);
            return gtk::glib::Propagation::Stop;
        }
        if ctrl
            && matches!(
                key,
                gtk::gdk::keys::constants::w | gtk::gdk::keys::constants::W
            )
        {
            let _ = sender.send_event(Action::Close);
            return gtk::glib::Propagation::Stop;
        }
        gtk::glib::Propagation::Proceed
    });
}

fn attach_antiadblock(view: &webkit2gtk::WebView, spec: &mediadesk::recipe::AntiAdblockSpec) {
    let Some(manager) = view.user_content_manager() else {
        return;
    };
    let mut source = String::from(ANTIADBLOCK_SHIM);
    for snippet in &spec.spoof {
        source.push('\n');
        source.push_str(snippet);
    }
    let script = UserScript::new(
        &source,
        UserContentInjectedFrames::AllFrames,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    );
    manager.add_script(&script);
}

struct SiteTab {
    id: u64,
    view: wry::WebView,
    container: gtk::Box,
    label: String,
    status_label: String,
    original_url: String,
    focused: bool,
    auto_focus: bool,
    direct_stream_active: bool,
    current_item: Option<mediadesk::storage::Entry>,
    retry_allowed: bool,
    stalled_since: Option<Instant>,
    last_sample: Option<playback::Sample>,
    last_save: Instant,
}

struct App {
    window: Window,
    proxy: proxy::Proxy,
    context: WebContext,
    session: webkit2gtk::WebContext,
    site_context: Option<WebContext>,
    site_session: Option<webkit2gtk::WebContext>,
    shell: wry::WebView,
    stack: gtk::Stack,
    site: gtk::Box,
    tab_strip: gtk::Box,
    toolbar: gtk::Box,
    page: gtk::Box,
    close_button: gtk::Button,
    focus_button: gtk::Button,
    stream_button: gtk::Button,
    pick_button: gtk::Button,
    download_button: gtk::Button,
    page_status: gtk::Label,
    source_label: gtk::Label,
    media_controls: controls::Controls,
    sender: EventLoopProxy<Action>,
    config: PathBuf,
    data: PathBuf,
    download_flag: PathBuf,
    downloads_enabled: bool,
    saved_hosts: BTreeSet<String>,
    active_hosts: BTreeSet<String>,
    warnings: Vec<String>,
    recipes: Vec<Recipe>,
    content: Rc<filter::Filters>,
    profiles: profiles::ProfileStore,
    locked: bool,
    library_db: Library,
    smoke: SmokeConfig,
    pending_page: Option<(url::Url, Option<String>)>,
    pending_item: Option<mediadesk::storage::Entry>,
    tabs: Vec<SiteTab>,
    active_tab: Option<usize>,
    next_tab_id: u64,
    search: Option<gtk::glib::JoinHandle<()>>,
    active_request: Option<u64>,
    /// The query and unsearched Saved websites of the latest search.
    website_pages: Option<(String, WebsitePages<mediadesk::storage::SavedWebsite>)>,
    rate_clock: extract::RateClock,
    playback_generation: u64,
    playback_task: Option<gtk::glib::JoinHandle<()>>,
    control_sample: Option<playback::Sample>,
    control_check: Option<u8>,
    control_time: f64,
    floating: Option<gtk::Window>,
    fixture_items: usize,
    idle_inhibitor: inhibit::IdleInhibitor,
    lists_refreshing: bool,
    download_task: Option<gtk::glib::SourceId>,
}

impl App {
    fn active_tab(&self) -> Option<&SiteTab> {
        self.active_tab.and_then(|idx| self.tabs.get(idx))
    }

    fn effective_session(&self) -> &webkit2gtk::WebContext {
        self.site_session.as_ref().unwrap_or(&self.session)
    }

    fn reset_site_context(&mut self, profile_id: &str) {
        if profile_id == "default" || self.smoke.active() {
            self.site_context = None;
            self.site_session = None;
        } else {
            let dir = profiles::ProfileStore::webkit_dir(&self.data, profile_id);
            self.site_context = Some(WebContext::new(Some(dir)));
            self.site_session = None;
        }
    }

    fn ui_prefs(&self) -> (String, String, String, u32) {
        let theme = self
            .library_db
            .get_setting("ui.theme")
            .ok()
            .flatten()
            .filter(|v| {
                matches!(
                    v.as_str(),
                    "midnight" | "oled" | "nord" | "sunset" | "daylight"
                )
            })
            .unwrap_or_else(|| "midnight".into());
        let accent = self
            .library_db
            .get_setting("ui.accent")
            .ok()
            .flatten()
            .filter(|v| {
                matches!(
                    v.as_str(),
                    "emerald" | "indigo" | "violet" | "rose" | "amber" | "sky"
                )
            })
            .unwrap_or_else(|| "emerald".into());
        let nav = self
            .library_db
            .get_setting("ui.nav")
            .ok()
            .flatten()
            .filter(|v| matches!(v.as_str(), "left" | "right" | "top"))
            .unwrap_or_else(|| "left".into());
        let autolock = self
            .library_db
            .get_setting("ui.autolock")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| matches!(v, 0 | 5 | 15 | 30))
            .unwrap_or(0);
        (theme, accent, nav, autolock)
    }

    fn send_ui_prefs(&self) {
        let (theme, accent, nav, autolock) = self.ui_prefs();
        send_shell(
            &self.shell,
            json!({
                "kind": "ui_prefs",
                "theme": theme,
                "accent": accent,
                "nav": nav,
                "autolock": autolock,
            }),
        );
    }

    fn send_profiles(&self, notice: Option<&str>) {
        send_shell(
            &self.shell,
            json!({
                "kind": "profiles",
                "active": self.profiles.active,
                "locked": self.locked,
                "profiles": self.profiles.public_list(),
                "notice": notice,
            }),
        );
    }

    fn send_settings(&self) {
        let (theme, accent, nav, autolock) = self.ui_prefs();
        send_shell(
            &self.shell,
            json!({
                "kind": "settings",
                "downloads": self.downloads_enabled,
                "inspectionHosts": self.saved_hosts,
                "inspectionActive": self.active_hosts,
                "proxyPort": self.proxy.address.port(),
                "hostRules": self.proxy.host_rules,
                "listsRefreshing": self.lists_refreshing,
                "theme": theme,
                "accent": accent,
                "nav": nav,
                "autolock": autolock,
                "activeProfile": self.profiles.active,
                "profiles": self.profiles.public_list(),
            }),
        );
    }

    fn send_sites(&self, notice: Option<&str>) {
        let sites: Vec<_> = self
            .recipes
            .iter()
            .map(|recipe| {
                let verified = recipe.id == "internet-archive" || recipe.verified_at.is_some();
                let domain = self
                    .library_db
                    .domain_recovery(&recipe.id)
                    .unwrap_or_default();
                json!({
                    "id": recipe.id,
                    "label": recipe.label,
                    "verified": verified,
                    "searchable": recipe.search_url.is_some(),
                    "enabled": verified && self.library_db.source_enabled(&recipe.id).unwrap_or(false),
                    "address": domain.active.map(|entry| entry.to),
                    "domain_review": domain.review,
                })
            })
            .collect();
        match self.library_db.saved_websites() {
            Ok(websites) => send_shell(
                &self.shell,
                json!({
                    "kind": "sites",
                    "sites": sites,
                    "websites": websites,
                    "notice": notice,
                }),
            ),
            Err(error) => set_shell_text(
                &self.shell,
                "status",
                &format!("Could not load websites. {error}"),
            ),
        }
    }

    fn cancel_download(&mut self) {
        if let Some(task) = self.download_task.take() {
            task.remove();
        }
        self.download_button.set_label("Download");
    }

    fn shutdown(&mut self) {
        self.idle_inhibitor.set(false);
        for tab in &mut self.tabs {
            save_playback(
                &self.library_db,
                tab.current_item.as_ref(),
                tab.last_sample.take(),
            );
        }
        if let Some(task) = self.playback_task.take() {
            task.abort();
        }
        self.cancel_download();
    }

    fn rebuild_tab_strip(&self) {
        for child in self.tab_strip.children() {
            self.tab_strip.remove(&child);
        }
        if self.tabs.is_empty() {
            self.tab_strip.hide();
            return;
        }
        let back = gtk::Button::with_label("← Library");
        back.style_context().add_class("md-pill-btn");
        let back_sender = self.sender.clone();
        back.connect_clicked(move |_| {
            let _ = back_sender.send_event(Action::ShowLibrary);
        });
        self.tab_strip.pack_start(&back, false, false, 0);
        for (idx, tab) in self.tabs.iter().enumerate() {
            let group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            let title: String = tab.label.chars().take(28).collect();
            let btn = gtk::Button::with_label(&title);
            btn.style_context().add_class("md-pill-btn");
            if Some(idx) == self.active_tab {
                btn.style_context().add_class("md-tab-active");
            }
            let tab_id = tab.id;
            let sel_sender = self.sender.clone();
            btn.connect_clicked(move |_| {
                let _ = sel_sender.send_event(Action::SelectTab(tab_id));
            });
            let close = gtk::Button::with_label("×");
            close.style_context().add_class("md-tab-close");
            close.set_tooltip_text(Some("Close tab"));
            let close_sender = self.sender.clone();
            close.connect_clicked(move |_| {
                let _ = close_sender.send_event(Action::CloseTab(tab_id));
            });
            group.pack_start(&btn, false, false, 0);
            group.pack_start(&close, false, false, 0);
            self.tab_strip.pack_start(&group, false, false, 0);
        }
        self.tab_strip.show_all();
    }

    fn activate_tab_index(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if let Some(task) = self.playback_task.take() {
            task.abort();
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            if i == index {
                tab.container.show_all();
            } else {
                tab.container.hide();
            }
        }
        self.active_tab = Some(index);
        self.control_sample = None;
        self.media_controls
            .update(None, false, self.floating.is_some());
        let tab = &self.tabs[index];
        self.source_label.set_text(&tab.status_label);
        self.focus_button.set_label(if tab.focused {
            "◫ Show page"
        } else {
            "⛶ Focus"
        });
        if tab.focused {
            self.focus_button.style_context().add_class("md-active");
        } else {
            self.focus_button.style_context().remove_class("md-active");
        }
        self.stream_button.set_label(if tab.direct_stream_active {
            "🌐 Webpage"
        } else {
            "⚡ Stream"
        });
        if tab.direct_stream_active {
            self.stream_button.style_context().add_class("md-active");
        } else {
            self.stream_button.style_context().remove_class("md-active");
        }
        self.page_status.set_text("");
        self.page_status.set_tooltip_text(None);
        let target = tab
            .current_item
            .as_ref()
            .and_then(|item| recipe::web_url(&item.url).ok());
        self.playback_generation = self.playback_generation.wrapping_add(1);
        self.playback_task = Some(playback::track(
            tab.view.webview(),
            target,
            self.playback_generation,
            self.sender.clone(),
        ));
        if self.floating.is_none() {
            self.stack.set_visible_child_name("site");
        }
        tab.view.webview().grab_focus();
        self.rebuild_tab_strip();
    }

    fn select_tab(&mut self, id: u64) {
        if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
            self.activate_tab_index(idx);
        }
    }

    fn close_all_tabs(&mut self) {
        while let Some(id) = self.tabs.last().map(|t| t.id) {
            self.close_tab_by_id(id, false);
        }
    }

    fn close_tab(&mut self, exiting_smoke: bool) -> bool {
        let Some(id) = self.active_tab().map(|t| t.id) else {
            return false;
        };
        self.close_tab_by_id(id, exiting_smoke)
    }

    fn close_tab_by_id(&mut self, id: u64, exiting_smoke: bool) -> bool {
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return false;
        };
        let was_active = self.active_tab == Some(idx);
        if was_active {
            self.cancel_download();
            self.idle_inhibitor.set(false);
            if let Some(task) = self.playback_task.take() {
                task.abort();
            }
        }
        let mut removed = self.tabs.remove(idx);
        save_playback(
            &self.library_db,
            removed.current_item.as_ref(),
            removed.last_sample.take(),
        );
        drop(removed.view);
        self.page.remove(&removed.container);
        unsafe { removed.container.destroy() };

        if self.tabs.is_empty() {
            self.active_tab = None;
            self.stack.set_visible_child_name("library");
            dock_tab(&mut self.floating, &self.stack, &self.site);
            self.control_sample = None;
            self.media_controls.update(None, false, false);
            if self.window.fullscreen().is_some() {
                self.window.set_fullscreen(None);
            }
            self.toolbar.show();
            self.rebuild_tab_strip();
            self.shell.webview().grab_focus();
            if exiting_smoke && self.smoke.active() {
                assert!(self.page.children().is_empty());
                println!(
                    "Proxy blocked requests: {}",
                    self.proxy
                        .blocked
                        .load(std::sync::atomic::Ordering::Relaxed)
                );
                println!("PASS: X11 shell rendered, site fixture loaded, tab destroyed.");
                return true;
            }
            return false;
        }

        if was_active {
            let next_idx = idx.min(self.tabs.len() - 1);
            self.activate_tab_index(next_idx);
        } else if let Some(active) = self.active_tab {
            if idx < active {
                self.active_tab = Some(active - 1);
            }
            self.rebuild_tab_strip();
        }
        false
    }

    fn toggle_float(&mut self) {
        if self.active_tab().is_none() {
            return;
        }
        if self.floating.is_some() {
            dock_tab(&mut self.floating, &self.stack, &self.site);
            self.stack.set_visible_child_name("site");
        } else if self.control_sample.is_some() {
            self.window.set_fullscreen(None);
            self.toolbar.show();
            self.stack.set_visible_child_name("library");
            self.stack.remove(&self.site);
            let popup = gtk::Window::new(gtk::WindowType::Toplevel);
            popup.set_title("MediaDesk · Floating tab");
            popup.set_default_size(720, 460);
            popup.set_keep_above(true);
            let return_sender = self.sender.clone();
            popup.connect_delete_event(move |_, _| {
                let _ = return_sender.send_event(Action::Media(controls::MediaCommand::Float));
                gtk::glib::Propagation::Stop
            });
            attach_tab_shortcuts(&popup, self.sender.clone());
            popup.add(&self.site);
            self.site.set_child_visible(true);
            popup.show();
            self.floating = Some(popup);
        }
        self.media_controls
            .update(self.control_sample, false, self.floating.is_some());
    }

    fn handle_media(&mut self, command: controls::MediaCommand) {
        if self.active_tab().is_none() {
            return;
        }
        if matches!(command, controls::MediaCommand::Float) {
            self.toggle_float();
            return;
        }
        if matches!(command, controls::MediaCommand::FullScreen) {
            let fullscreen = if let Some(popup) = &self.floating {
                let fullscreen = !floating_fullscreen(popup);
                if fullscreen {
                    popup.fullscreen();
                } else {
                    popup.unfullscreen();
                }
                fullscreen
            } else {
                let fullscreen = self.window.fullscreen().is_none();
                self.window.set_fullscreen(
                    fullscreen.then(|| Fullscreen::Borderless(self.window.current_monitor())),
                );
                fullscreen
            };
            if fullscreen {
                self.tab_strip.hide();
                self.toolbar.hide();
            } else {
                self.toolbar.show();
                self.rebuild_tab_strip();
            }
            self.media_controls
                .update(self.control_sample, fullscreen, self.floating.is_some());
            return;
        }
        if self.control_sample.is_none() {
            return;
        }
        if let Some(tab) = self.active_tab() {
            let native = tab.view.webview();
            let generation = self.playback_generation;
            let replies = self.sender.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                if let Err(error) = playback::control(&native, command).await {
                    let _ = replies.send_event(Action::MediaError(generation, error.to_string()));
                }
            });
        }
    }

    fn handle_playback(
        &mut self,
        generation: u64,
        sample: Option<playback::Sample>,
        for_item: bool,
    ) {
        if self.playback_task.is_none() || generation != self.playback_generation {
            return;
        }
        self.control_sample = sample.filter(|sample| !sample.stalled || sample.started);
        let fullscreen = self
            .floating
            .as_ref()
            .map_or_else(|| self.window.fullscreen().is_some(), floating_fullscreen);
        self.media_controls
            .update(self.control_sample, fullscreen, self.floating.is_some());
        if let (Some(step), Some(media)) = (self.control_check, self.control_sample) {
            use controls::MediaCommand::{Float, Mute, PlayPause, Seek, Speed};
            match step {
                0 if media.paused && media.seekable => {
                    self.media_controls.fixture_click(Mute);
                    self.media_controls.fixture_click(Speed);
                    self.control_check = Some(1);
                }
                1 if !media.muted && media.rate == 1.25 => {
                    let _ = self.sender.send_event(Action::Media(Seek(5.0)));
                    self.control_check = Some(2);
                }
                2 if (media.position - 5.0).abs() < 0.1 && media.paused => {
                    self.media_controls.fixture_click(PlayPause);
                    self.control_check = Some(3);
                }
                3 if !media.paused => {
                    self.control_time = media.position;
                    self.media_controls.fixture_click(Float);
                    self.control_check = Some(4);
                }
                4 if self.floating.is_some()
                    && !media.paused
                    && media.position > self.control_time + 0.2 =>
                {
                    self.media_controls.fixture_click(Float);
                    self.control_check = Some(5);
                }
                5 if self.floating.is_none() && !media.paused => {
                    self.media_controls.fixture_click(PlayPause);
                    self.control_check = Some(6);
                }
                6 if media.paused => {
                    self.media_controls.fixture_click(Mute);
                    self.control_check = Some(7);
                }
                7 if media.muted => {
                    println!("PASS: playback bar muted, changed speed, sought, floated, played and paused");
                    self.control_check = Some(8);
                    let _ = self.sender.send_event(Action::FixtureLoaded);
                }
                _ => {}
            }
        }
        self.idle_inhibitor.set(sample.is_some_and(|sample| {
            sample.started && !sample.paused && !sample.ended && !sample.stalled
        }));
        let Some(active_idx) = self.active_tab else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(active_idx) else {
            return;
        };
        if tab.auto_focus && !tab.focused && !tab.direct_stream_active && sample.is_some() {
            tab.auto_focus = false;
            let _ = self.sender.send_event(Action::AutoFocus(tab.id));
        }
        if tab.retry_allowed
            && for_item
            && sample.is_some_and(|sample| sample.stalled && !sample.started)
        {
            let since = tab.stalled_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_secs(8) {
                tab.retry_allowed = false;
                if let Some(item) = &tab.current_item {
                    let native = tab.view.webview();
                    if let Some(manager) = native.user_content_manager() {
                        manager.remove_all_filters();
                        tab.status_label = format!("{}  ·  Host filtering only", item.site);
                        self.source_label.set_text(&tab.status_label);
                        eprintln!(
                            "Retrying stalled playback once for {} with host filtering only",
                            item.site_id
                        );
                        native.reload();
                    }
                }
            }
        } else {
            tab.stalled_since = None;
        }
        let Some(sample) = sample.filter(|sample| for_item && (sample.started || sample.ended))
        else {
            return;
        };
        let changed = tab
            .last_sample
            .is_none_or(|last| last.paused != sample.paused || last.ended != sample.ended);
        if changed || tab.last_save.elapsed() >= Duration::from_secs(5) {
            save_playback(&self.library_db, tab.current_item.as_ref(), Some(sample));
            tab.last_save = Instant::now();
        }
        tab.last_sample = Some(sample);
    }

    fn load_profile_db(&mut self, id: &str) {
        if let Ok(path) = profiles::ProfileStore::db_path(&self.data, id) {
            match Library::open(&path) {
                Ok(db) => self.library_db = db,
                Err(error) => eprintln!("Could not open profile database: {error}"),
            }
        }
    }

    fn switch_profile(&mut self, id: &str, pin: Option<&str>) {
        let Some(target) = self.profiles.find(id).cloned() else {
            set_shell_text(&self.shell, "status", "User not found.");
            return;
        };
        if target.has_pin() {
            let Some(supplied) = pin else {
                send_shell(
                    &self.shell,
                    json!({
                        "kind": "pin_required",
                        "id": target.id,
                        "name": target.name,
                        "color": target.color,
                        "error": null,
                    }),
                );
                return;
            };
            if !self.profiles.verify_pin(&target.id, supplied) {
                send_shell(
                    &self.shell,
                    json!({
                        "kind": "pin_required",
                        "id": target.id,
                        "name": target.name,
                        "color": target.color,
                        "error": "Incorrect PIN. Try again.",
                    }),
                );
                return;
            }
        }
        self.close_all_tabs();
        self.active_request = None;
        self.website_pages = None;
        if let Some(task) = self.search.take() {
            task.abort();
        }
        self.profiles.active = target.id.clone();
        let _ = self.profiles.save(&self.data);
        self.load_profile_db(&target.id);
        self.reset_site_context(&target.id);
        self.locked = false;
        self.send_ui_prefs();
        self.send_profiles(None);
        if let Ok(collections) = self.library_db.collections() {
            send_shell(
                &self.shell,
                json!({"kind": "collections", "collections": collections}),
            );
        }
        send_shell(
            &self.shell,
            json!({"kind": "profile_switched", "name": target.name}),
        );
    }

    fn open_tab(&mut self) {
        if self.locked {
            return;
        }
        if self.tabs.len() >= MAX_TABS {
            if let Some(oldest_id) = self.tabs.first().map(|t| t.id) {
                self.close_tab_by_id(oldest_id, false);
            }
        }
        let item = self.pending_item.take();
        let requested_page = self.pending_page.take();
        let fixture_sender = self.sender.clone();
        let fixture = self.smoke.active();
        let active_recipe = item
            .as_ref()
            .and_then(|item| self.recipes.iter().find(|recipe| recipe.id == item.site_id));
        let allow_autoplay = active_recipe.is_some_and(|recipe| recipe.player.autoplay);
        let custom_ua = active_recipe.and_then(|recipe| recipe.headers.user_agent.clone());
        let antiadblock = active_recipe.and_then(|recipe| recipe.antiadblock.clone());

        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.page.pack_start(&container, true, true, 0);

        let web_ctx = self.site_context.as_mut().unwrap_or(&mut self.context);
        let result = WebViewBuilder::with_web_context(web_ctx)
            .with_autoplay(fixture || allow_autoplay)
            .with_navigation_handler(|url| {
                url.starts_with("https://") || url.starts_with("http://")
            })
            .with_new_window_req_handler(|_| false)
            .with_document_title_changed_handler(move |title| {
                if fixture && title == "MediaDesk smoke fixture" {
                    let _ = fixture_sender.send_event(Action::FixtureLoaded);
                }
            })
            .build_gtk(&container);

        let opened = result.and_then(|view| {
            let native = view.webview();
            if self.site_context.is_some() {
                if self.site_session.is_none() {
                    if let Some(ctx) = native.context() {
                        if let Err(error) = configure_proxy(&ctx, &self.proxy) {
                            eprintln!("Could not configure user session proxy: {error}");
                        }
                        self.site_session = Some(ctx);
                    }
                }
            } else {
                assert!(
                    shares_session(&native, &self.session),
                    "Site tab created outside the filtered session"
                );
            }
            self.content
                .attach(&native, item.as_ref().map(|item| item.site_id.as_str()));
            native.connect_permission_request(|_, request| {
                request.deny();
                true
            });
            if let Some(settings) = WebViewExt::settings(&native) {
                SettingsExt::set_enable_media_stream(&settings, false);
                if let Some(ua) = &custom_ua {
                    SettingsExt::set_user_agent(&settings, Some(ua));
                }
            }
            if let Some(spec) = &antiadblock {
                attach_antiadblock(&native, spec);
            }
            let status = self.page_status.clone();
            native.connect_load_changed(move |_, event| match event {
                webkit2gtk::LoadEvent::Started => status.set_text("Loading…"),
                webkit2gtk::LoadEvent::Finished if status.text() == "Loading…" => {
                    status.set_text("")
                }
                _ => {}
            });
            let status = self.page_status.clone();
            native.connect_load_failed(move |_, _, _, error| {
                if !error.matches(webkit2gtk::NetworkError::Cancelled) {
                    status.set_text("Could not load page");
                }
                false
            });
            let status = self.page_status.clone();
            native.connect_web_process_terminated(move |_, _| status.set_text("Page stopped"));
            let url = item
                .as_ref()
                .map(|item| item.url.as_str())
                .or_else(|| requested_page.as_ref().map(|(url, _)| url.as_str()))
                .or(self.smoke.url.as_deref())
                .unwrap_or(COLLECTION);
            let direct_media = stream::is_direct_media_url(url);
            if direct_media {
                let title = item
                    .as_ref()
                    .map(|i| i.title.as_str())
                    .or_else(|| requested_page.as_ref().and_then(|(_, l)| l.as_deref()))
                    .unwrap_or("Direct stream");
                native.load_html(&stream::player_html(url, title), Some(url));
            } else {
                view.load_url(url)?;
            }
            Ok((view, url.to_owned(), direct_media))
        });
        match opened {
            Ok((view, original_url, direct_stream_active)) => {
                set_shell_text(&self.shell, "status", "");
                let (label, status_label, retry_allowed) = if let Some(item) = &item {
                    if let Err(error) = self.library_db.record_open(item.key) {
                        eprintln!("Could not record history: {error}");
                    }
                    let retry = self
                        .recipes
                        .iter()
                        .find(|recipe| recipe.id == item.site_id)
                        .and_then(|recipe| recipe.antiadblock.as_ref())
                        .is_some_and(|options| options.fallback_reload);
                    (
                        item.title.clone(),
                        format!("{}  ·  Filtering on", item.site),
                        retry,
                    )
                } else {
                    let source = requested_page
                        .as_ref()
                        .and_then(|(url, label)| label.as_deref().or_else(|| url.host_str()))
                        .unwrap_or("Internet Archive");
                    (
                        source.to_owned(),
                        format!("{source}  ·  Filtering on"),
                        false,
                    )
                };
                self.next_tab_id = self.next_tab_id.wrapping_add(1);
                let id = self.next_tab_id;
                let auto_focus = !fixture && !direct_stream_active;
                if auto_focus {
                    let focus_sender = self.sender.clone();
                    view.webview().connect_load_changed(move |_, event| {
                        if event == webkit2gtk::LoadEvent::Finished {
                            let sender = focus_sender.clone();
                            gtk::glib::timeout_add_local_once(
                                Duration::from_millis(700),
                                move || {
                                    let _ = sender.send_event(Action::AutoFocus(id));
                                },
                            );
                        }
                    });
                }
                self.tabs.push(SiteTab {
                    id,
                    view,
                    container,
                    label,
                    status_label,
                    original_url,
                    focused: false,
                    auto_focus,
                    direct_stream_active,
                    current_item: item,
                    retry_allowed,
                    stalled_since: None,
                    last_sample: None,
                    last_save: Instant::now(),
                });
                let new_idx = self.tabs.len() - 1;
                self.activate_tab_index(new_idx);
            }
            Err(error) => {
                self.page.remove(&container);
                unsafe { container.destroy() };
                if self.tabs.is_empty() {
                    self.stack.set_visible_child_name("library");
                }
                eprintln!("Cannot open tab: {error}");
                set_shell_text(&self.shell, "status", "Could not open the site tab.");
            }
        }
    }

    fn handle_library(&mut self, command: Command) -> bool {
        if self.locked {
            match command {
                Command::Unlock { pin } => {
                    if self.profiles.verify_pin(&self.profiles.active, &pin) {
                        self.locked = false;
                        self.send_profiles(None);
                        if let Ok(collections) = self.library_db.collections() {
                            send_shell(
                                &self.shell,
                                json!({"kind": "collections", "collections": collections}),
                            );
                        }
                        if self.pending_page.is_some() {
                            let _ = self.sender.send_event(Action::Open);
                        }
                    } else {
                        send_shell(
                            &self.shell,
                            json!({"kind": "unlock_error", "error": "Incorrect PIN. Try again."}),
                        );
                    }
                }
                Command::SwitchProfile { id, pin } => {
                    self.switch_profile(&id, pin.as_deref());
                }
                _ => {}
            }
            return false;
        }

        match command {
            Command::UiPrefs {
                theme,
                accent,
                nav,
                autolock,
            } => {
                if matches!(
                    theme.as_str(),
                    "midnight" | "oled" | "nord" | "sunset" | "daylight"
                ) {
                    let _ = self.library_db.set_setting("ui.theme", &theme);
                }
                if matches!(
                    accent.as_str(),
                    "emerald" | "indigo" | "violet" | "rose" | "amber" | "sky"
                ) {
                    let _ = self.library_db.set_setting("ui.accent", &accent);
                }
                if matches!(nav.as_str(), "left" | "right" | "top") {
                    let _ = self.library_db.set_setting("ui.nav", &nav);
                }
                if matches!(autolock, 0 | 5 | 15 | 30) {
                    let _ = self
                        .library_db
                        .set_setting("ui.autolock", &autolock.to_string());
                }
                self.send_ui_prefs();
            }
            Command::Lock => {
                if !self.profiles.active_profile().has_pin() {
                    set_shell_text(
                        &self.shell,
                        "status",
                        "Set a PIN in Settings → Users & Lock before locking this profile.",
                    );
                    return false;
                }
                self.close_all_tabs();
                self.active_request = None;
                self.website_pages = None;
                if let Some(task) = self.search.take() {
                    task.abort();
                }
                self.locked = true;
                self.send_profiles(None);
            }
            Command::Unlock { .. } => {}
            Command::SwitchProfile { id, pin } => {
                self.switch_profile(&id, pin.as_deref());
            }
            Command::CreateProfile { name, color, pin } => {
                match self.profiles.create(&name, &color, pin.as_deref()) {
                    Ok(created) => {
                        if let Err(error) = self.profiles.save(&self.data) {
                            set_shell_text(&self.shell, "status", &error.to_string());
                        } else {
                            let notice = format!("Created user \"{}\".", created.name);
                            self.send_profiles(Some(&notice));
                            self.send_settings();
                            set_shell_text(&self.shell, "status", &notice);
                        }
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error),
                }
            }
            Command::RenameProfile { id, name } => match self.profiles.rename(&id, &name) {
                Ok(()) => {
                    if let Err(error) = self.profiles.save(&self.data) {
                        set_shell_text(&self.shell, "status", &error.to_string());
                    } else {
                        self.send_profiles(Some("User renamed."));
                        self.send_settings();
                        set_shell_text(&self.shell, "status", "User renamed.");
                    }
                }
                Err(error) => set_shell_text(&self.shell, "status", &error),
            },
            Command::DeleteProfile { id } => {
                let was_active = self.profiles.active == id;
                match self.profiles.delete(&self.data, &id) {
                    Ok(()) => {
                        if let Err(error) = self.profiles.save(&self.data) {
                            set_shell_text(&self.shell, "status", &error.to_string());
                        } else {
                            if was_active {
                                let next = self.profiles.active.clone();
                                self.load_profile_db(&next);
                            }
                            self.send_profiles(Some("User deleted."));
                            self.send_settings();
                            set_shell_text(&self.shell, "status", "User deleted.");
                        }
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error),
                }
            }
            Command::SetPin {
                current_pin,
                new_pin,
            } => {
                let active_id = self.profiles.active.clone();
                match self
                    .profiles
                    .set_pin(&active_id, current_pin.as_deref(), new_pin.as_deref())
                {
                    Ok(()) => {
                        if let Err(error) = self.profiles.save(&self.data) {
                            set_shell_text(&self.shell, "status", &error.to_string());
                        } else {
                            let message = if new_pin.as_deref().is_some_and(|s| !s.is_empty()) {
                                "PIN lock updated for this user."
                            } else {
                                "PIN lock removed for this user."
                            };
                            self.send_profiles(Some(message));
                            self.send_settings();
                            set_shell_text(&self.shell, "status", message);
                        }
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error),
                }
            }
            Command::RefreshLists if !self.lists_refreshing => {
                let sender = self.sender.clone();
                self.lists_refreshing = true;
                self.send_settings();
                set_shell_text(&self.shell, "status", "Refreshing filter lists…");
                std::thread::spawn(move || {
                    let output = env::current_exe().and_then(|path| {
                        std::process::Command::new(path.with_file_name("mediadesk"))
                            .args(["lists", "sync", "--force"])
                            .output()
                    });
                    let result = match output {
                        Ok(output) if output.status.success() => {
                            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                        }
                        Ok(output) => {
                            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
                        }
                        Err(error) => Err(error.to_string()),
                    };
                    let _ = sender.send_event(Action::ListsRefreshed(result));
                });
            }
            Command::RefreshLists => {}
            Command::Settings => self.send_settings(),
            Command::Downloads { enabled } => {
                let saved = if enabled {
                    std::fs::create_dir_all(&self.config)
                        .and_then(|_| std::fs::write(&self.download_flag, b"enabled\n"))
                } else if self.download_flag.exists() {
                    std::fs::remove_file(&self.download_flag)
                } else {
                    Ok(())
                };
                match saved {
                    Ok(()) => {
                        self.downloads_enabled = enabled;
                        self.download_button.set_visible(enabled);
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
                self.send_settings();
            }
            Command::InspectionHosts { text } => {
                let saved = inspection::parse_hosts(&text).and_then(|hosts| {
                    inspection::save_hosts(&self.config, &hosts)?;
                    Ok(hosts)
                });
                match saved {
                    Ok(hosts) => {
                        self.saved_hosts = hosts;
                        set_shell_text(
                            &self.shell,
                            "status",
                            if self.saved_hosts == self.active_hosts {
                                "HTTPS inspection settings saved."
                            } else {
                                "Restart MediaDesk to apply HTTPS inspection settings."
                            },
                        );
                        self.send_settings();
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::Cancel => {
                self.active_request = None;
                self.website_pages = None;
                if let Some(task) = self.search.take() {
                    task.abort();
                }
            }
            Command::Search {
                request,
                query,
                scope,
                collection_id,
            } => {
                if let Some(task) = self.search.take() {
                    task.abort();
                }
                self.website_pages = None;
                let scope = SearchScope::from_request(scope.as_deref(), collection_id);
                let query: String = query.trim().chars().take(200).collect();
                if query.is_empty() && !matches!(scope, SearchScope::Collection(_)) {
                    return false;
                }
                self.active_request = Some(request);
                self.fixture_items = 0;

                let scope_sites = self.library_db.scope_websites(scope).unwrap_or_default();
                let scope_urls: Vec<url::Url> = scope_sites
                    .iter()
                    .filter_map(|site| recipe::web_url(&site.url).ok())
                    .collect();
                if let SearchScope::Collection(cid) = scope {
                    if query.is_empty() && !scope_sites.is_empty() {
                        send_shell(
                            &self.shell,
                            json!({
                                "kind": "search_websites",
                                "request": request,
                                "query": query,
                                "websites": scope_sites,
                            }),
                        );
                    }
                    if let Ok((saved_items, _)) =
                        self.library_db.entries("saved", &query, 0, Some(cid))
                    {
                        if !saved_items.is_empty() {
                            self.fixture_items += saved_items.len();
                            send_shell(
                                &self.shell,
                                json!({
                                    "kind": "results",
                                    "request": request,
                                    "site": "Saved in collection",
                                    "items": saved_items,
                                    "invalid": 0,
                                }),
                            );
                        }
                    }
                }

                if query.is_empty() {
                    let _ = self.sender.send_event(Action::SearchDone(request));
                    return false;
                }

                let allowed_site_ids: Option<std::collections::HashSet<String>> = self
                    .library_db
                    .scope_site_ids(scope)
                    .unwrap_or_else(|_| Some(Vec::new()))
                    .map(|ids| ids.into_iter().collect());
                let directory = match mediadesk::domains::load(&self.config, &self.data) {
                    Ok(directory) => directory,
                    Err(error) => {
                        set_shell_text(
                            &self.shell,
                            "filter-warning",
                            &format!("Domain directory: {error}"),
                        );
                        mediadesk::domains::Directory::new()
                    }
                };
                let sources: Vec<catalog::Source> = self
                    .recipes
                    .iter()
                    .filter(|recipe| {
                        recipe.id == "internet-archive" || recipe.verified_at.is_some()
                    })
                    .filter(|recipe| {
                        recipe.search_url.is_some()
                            && self.library_db.source_enabled(&recipe.id).unwrap_or(false)
                    })
                    .filter(|recipe| {
                        self.smoke
                            .source
                            .as_ref()
                            .is_none_or(|ids| ids.split(',').any(|id| id == recipe.id))
                    })
                    .filter(|recipe| match &allowed_site_ids {
                        None => true,
                        Some(ids) => {
                            ids.contains(&recipe.id)
                                || scope_urls.iter().any(|url| recipe.allows(url))
                        }
                    })
                    .map(|recipe| catalog::Source {
                        recipe: recipe.clone(),
                        candidate: directory.get(&recipe.id).cloned(),
                        recovery: self
                            .library_db
                            .domain_recovery(&recipe.id)
                            .unwrap_or_default(),
                    })
                    .collect();
                // A Saved website covered by an enabled Recipe is searched through the Recipe.
                let universal_sites: Vec<_> = scope_sites
                    .into_iter()
                    .filter(|site| {
                        let parsed = recipe::web_url(&site.url).ok();
                        !parsed.is_some_and(|u| sources.iter().any(|s| s.recipe.allows(&u)))
                    })
                    .collect();
                let mut pages = WebsitePages::new(universal_sites);
                let websites = pages.next_page();
                self.website_pages = Some((query.clone(), pages));
                if sources.is_empty() && websites.is_empty() {
                    let _ = self.sender.send_event(Action::SearchDone(request));
                } else {
                    self.search = Some(catalog::search(
                        catalog::SearchJob {
                            request,
                            query,
                            sources,
                            websites,
                        },
                        self.effective_session().clone(),
                        self.content.clone(),
                        self.rate_clock.clone(),
                        self.sender.clone(),
                    ));
                }
            }
            Command::SearchMore { request } => {
                if self.search.is_some() {
                    return false;
                }
                let Some((query, pages)) = self.website_pages.as_mut() else {
                    return false;
                };
                let websites = pages.next_page();
                if websites.is_empty() {
                    return false;
                }
                let query = query.clone();
                self.active_request = Some(request);
                self.search = Some(catalog::search(
                    catalog::SearchJob {
                        request,
                        query,
                        sources: Vec::new(),
                        websites,
                    },
                    self.effective_session().clone(),
                    self.content.clone(),
                    self.rate_clock.clone(),
                    self.sender.clone(),
                ));
            }
            Command::SetWebsiteEnabled { id, enabled } => {
                if let Err(error) = self.library_db.set_website_enabled(id, enabled) {
                    set_shell_text(&self.shell, "status", &error.to_string());
                }
                self.send_sites(None);
            }
            Command::SmokeSources { labels } if self.smoke.multi => {
                println!("Search result sections with items: {}", json!(labels));
                return true;
            }
            Command::SmokeSources { .. } => {}
            Command::Sites => self.send_sites(None),
            Command::SetSite { id, enabled } => {
                if self.recipes.iter().any(|recipe| {
                    recipe.id == id && (id == "internet-archive" || recipe.verified_at.is_some())
                }) {
                    if let Err(error) = self.library_db.set_source_enabled(&id, enabled) {
                        set_shell_text(&self.shell, "status", &error.to_string());
                    }
                }
                self.send_sites(None);
            }
            Command::BulkAddWebsites {
                collection_id,
                links,
            } => {
                let pairs: Vec<(String, String)> =
                    links.into_iter().map(|e| (e.url, e.label)).collect();
                match self.library_db.bulk_save_websites(&pairs, collection_id) {
                    Ok((saved, skipped)) => {
                        let notice = if skipped > 0 {
                            format!(
                                "Saved {saved} links ({skipped} duplicates or invalid skipped)."
                            )
                        } else {
                            format!("Saved {saved} links.")
                        };
                        if let Some(cid) = collection_id {
                            if let (Ok(items), Ok(websites)) = (
                                self.library_db.collection_entries(cid),
                                self.library_db.collection_websites(cid),
                            ) {
                                send_shell(
                                    &self.shell,
                                    json!({
                                        "kind": "collection",
                                        "id": cid,
                                        "items": items,
                                        "websites": websites,
                                        "notice": notice,
                                    }),
                                );
                            }
                        } else {
                            self.send_sites(Some(&notice));
                        }
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::SetCollectionWebsiteEnabled {
                id,
                website_id,
                enabled,
            } => match self
                .library_db
                .set_collection_website_enabled(id, website_id, enabled)
            {
                Ok(()) => {
                    if let (Ok(items), Ok(websites)) = (
                        self.library_db.collection_entries(id),
                        self.library_db.collection_websites(id),
                    ) {
                        send_shell(
                            &self.shell,
                            json!({
                                "kind": "collection",
                                "id": id,
                                "items": items,
                                "websites": websites,
                            }),
                        );
                    }
                }
                Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
            },
            Command::SetAllCollectionWebsitesEnabled { id, enabled } => {
                match self
                    .library_db
                    .set_all_collection_websites_enabled(id, enabled)
                {
                    Ok(()) => {
                        if let (Ok(items), Ok(websites)) = (
                            self.library_db.collection_entries(id),
                            self.library_db.collection_websites(id),
                        ) {
                            send_shell(
                                &self.shell,
                                json!({
                                    "kind": "collection",
                                    "id": id,
                                    "items": items,
                                    "websites": websites,
                                    "notice": if enabled { "All websites turned on." } else { "All websites turned off." },
                                }),
                            );
                        }
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::ExportCollection { id } => {
                let result = (|| -> Result<PathBuf, Box<dyn std::error::Error>> {
                    let collections = self.library_db.collections()?;
                    let name = collections
                        .into_iter()
                        .find(|c| c.id == id)
                        .map(|c| c.name)
                        .ok_or("Collection not found")?;
                    let websites = self.library_db.collection_websites(id)?;
                    let slug: String = name
                        .to_ascii_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .collect();
                    let slug = slug.trim_matches('-');
                    let slug = if slug.is_empty() { "collection" } else { slug };
                    let home = env::var_os("HOME").ok_or("Missing home directory")?;
                    let dir = PathBuf::from(home).join("MediaDesk/exports");
                    std::fs::create_dir_all(&dir)?;
                    let out_path = dir.join(format!("{slug}.csv"));
                    let mut csv = String::from("label,url,search_url,enabled\n");
                    for site in websites {
                        let esc = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
                        csv.push_str(&format!(
                            "{},{},{},{}\n",
                            esc(&site.label),
                            esc(&site.url),
                            esc(site.search_url.as_deref().unwrap_or("")),
                            site.enabled
                        ));
                    }
                    std::fs::write(&out_path, csv)?;
                    Ok(out_path)
                })();
                match result {
                    Ok(path) => set_shell_text(
                        &self.shell,
                        "status",
                        &format!("Exported collection to {}", path.display()),
                    ),
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::PullLinks { url, collection_id } => {
                let raw = url.trim();
                let parsed = if raw.contains("://") {
                    recipe::web_url(raw)
                } else {
                    recipe::web_url(&format!("https://{raw}"))
                };
                match parsed {
                    Ok(target) => {
                        set_shell_text(&self.shell, "status", "Pulling links from page…");
                        let session = self.effective_session().clone();
                        let content = self.content.clone();
                        let sender = self.sender.clone();
                        gtk::glib::MainContext::default().spawn_local(async move {
                            let result = pull::from_page(session, content, target).await;
                            let _ = sender.send_event(Action::PulledLinks {
                                collection_id,
                                result,
                            });
                        });
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error),
                }
            }
            Command::AddWebsite {
                url,
                label,
                collection_id,
            } => {
                match self
                    .library_db
                    .save_website_in_collection(&url, &label, collection_id)
                {
                    Ok((added, linked)) => {
                        let notice = match (added, linked) {
                            (true, true) => "Website saved and added to collection.",
                            (true, false) => "Website saved.",
                            (false, true) => "Added saved website to collection.",
                            (false, false) => "Website already saved.",
                        };
                        self.send_sites(Some(notice));
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::OpenWebsite { id } => {
                let website = self
                    .library_db
                    .saved_website(id)
                    .and_then(|site| Ok((recipe::web_url(&site.url)?, Some(site.label))));
                match website {
                    Ok(website) => {
                        self.pending_page = Some(website);
                        let _ = self.sender.send_event(Action::Open);
                    }
                    Err(error) => set_shell_text(
                        &self.shell,
                        "status",
                        &format!("Could not open website. {error}"),
                    ),
                }
            }
            Command::OpenUrl { url, label } => match recipe::web_url(&url) {
                Ok(parsed) => {
                    self.pending_page = Some((parsed, label));
                    let _ = self.sender.send_event(Action::Open);
                }
                Err(error) => set_shell_text(&self.shell, "status", &error),
            },
            Command::SetWebsiteSearchUrl { id, search_url } => {
                match self
                    .library_db
                    .set_website_search_url(id, Some(&search_url))
                {
                    Ok(()) => {
                        set_shell_text(&self.shell, "status", "Saved website search template.");
                        self.send_sites(Some("Saved website search template."));
                    }
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::RemoveWebsite { id } => match self.library_db.remove_website(id) {
                Ok(()) => self.send_sites(Some("Website removed.")),
                Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
            },
            Command::View {
                view,
                query,
                offset,
                collection_id,
            } => match self
                .library_db
                .entries(&view, &query, offset, collection_id)
            {
                Ok((items, has_more)) => {
                    let websites = if view == "saved" && offset == 0 {
                        collection_id
                            .and_then(|cid| self.library_db.collection_websites(cid).ok())
                            .map(|sites| {
                                let needle = query.trim().to_lowercase();
                                sites
                                    .into_iter()
                                    .filter(|s| {
                                        s.enabled
                                            && (needle.is_empty()
                                                || s.label.to_lowercase().contains(&needle)
                                                || s.url.to_lowercase().contains(&needle))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    send_shell(
                        &self.shell,
                        json!({
                            "kind": "view",
                            "view": view,
                            "items": items,
                            "websites": websites,
                            "offset": offset,
                            "hasMore": has_more,
                        }),
                    );
                }
                Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
            },
            Command::Favorite { key, selected } => {
                if let Err(error) = self.library_db.favorite(key, selected) {
                    send_shell(
                        &self.shell,
                        json!({
                            "kind": "favorite_error",
                            "key": key,
                            "selected": !selected,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
            Command::RemoveHistory { key } => match self.library_db.remove_history(key) {
                Ok(()) => match self.library_db.entries("history", "", 0, None) {
                    Ok((items, has_more)) => send_shell(
                        &self.shell,
                        json!({
                            "kind": "view",
                            "view": "history",
                            "items": items,
                            "offset": 0,
                            "hasMore": has_more,
                        }),
                    ),
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                },
                Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
            },
            Command::ClearHistory => match self.library_db.clear_history() {
                Ok(()) => send_shell(
                    &self.shell,
                    json!({
                        "kind": "view",
                        "view": "history",
                        "items": [],
                        "offset": 0,
                        "hasMore": false,
                    }),
                ),
                Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
            },
            Command::Collections
            | Command::Collection { .. }
            | Command::CreateCollection { .. }
            | Command::RenameCollection { .. }
            | Command::DeleteCollection { .. }
            | Command::CollectionItem { .. }
            | Command::CollectionWebsite { .. } => {
                let response = (|| -> mediadesk::storage::Result<Value> {
                    match command {
                        Command::Collections => Ok(json!({
                            "kind": "collections",
                            "collections": self.library_db.collections()?,
                        })),
                        Command::CreateCollection { name } => {
                            let added = self.library_db.create_collection(&name)?;
                            let notice = if added {
                                None
                            } else {
                                Some("Collection already exists.")
                            };
                            Ok(json!({
                                "kind": "collections",
                                "collections": self.library_db.collections()?,
                                "notice": notice,
                            }))
                        }
                        Command::RenameCollection { id, name } => {
                            let updated = self.library_db.rename_collection(id, &name)?;
                            let notice = if updated {
                                Some("Collection renamed.")
                            } else {
                                Some("A collection with that name already exists.")
                            };
                            Ok(json!({
                                "kind": "collections",
                                "collections": self.library_db.collections()?,
                                "notice": notice,
                            }))
                        }
                        Command::DeleteCollection { id } => {
                            self.library_db.delete_collection(id)?;
                            Ok(json!({
                                "kind": "collections",
                                "collections": self.library_db.collections()?,
                                "notice": "Collection deleted.",
                            }))
                        }
                        Command::Collection { id } => Ok(json!({
                            "kind": "collection",
                            "id": id,
                            "items": self.library_db.collection_entries(id)?,
                            "websites": self.library_db.collection_websites(id)?,
                        })),
                        Command::CollectionItem { id, key, add } => {
                            self.library_db.collection_item(id, key, add)?;
                            if add {
                                Ok(json!({"kind": "notice", "message": "Added to collection"}))
                            } else {
                                Ok(json!({
                                    "kind": "collection",
                                    "id": id,
                                    "items": self.library_db.collection_entries(id)?,
                                    "websites": self.library_db.collection_websites(id)?,
                                }))
                            }
                        }
                        Command::CollectionWebsite {
                            id,
                            website_id,
                            add,
                        } => {
                            self.library_db.collection_website(id, website_id, add)?;
                            if add {
                                self.send_sites(Some("Added website to collection."));
                                Ok(
                                    json!({"kind": "notice", "message": "Added website to collection."}),
                                )
                            } else {
                                Ok(json!({
                                    "kind": "collection",
                                    "id": id,
                                    "items": self.library_db.collection_entries(id)?,
                                    "websites": self.library_db.collection_websites(id)?,
                                }))
                            }
                        }
                        _ => unreachable!(),
                    }
                })();
                match response {
                    Ok(message) => send_shell(&self.shell, message),
                    Err(error) => set_shell_text(&self.shell, "status", &error.to_string()),
                }
            }
            Command::Play { key } => match self.library_db.open_item(key) {
                Ok(mut item) => {
                    if let Ok(parsed) = recipe::web_url(&item.url) {
                        if let Ok(recovery) = self.library_db.domain_recovery(&item.site_id) {
                            if let Some(moved) = recovery
                                .active
                                .as_ref()
                                .and_then(|domain| domain.forward(&parsed))
                            {
                                item.url = moved.to_string();
                            }
                        }
                        self.pending_item = Some(item);
                        let _ = self.sender.send_event(Action::Open);
                    } else {
                        set_shell_text(
                            &self.shell,
                            "status",
                            "Could not find that item in the library.",
                        );
                    }
                }
                Err(_) => set_shell_text(
                    &self.shell,
                    "status",
                    "Could not find that item in the library.",
                ),
            },
        }
        false
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let smoke = SmokeConfig::from_env()?;
    gtk::init()?;
    install_gtk_theme();
    let display = gtk::gdk::Display::default().ok_or("No GTK display")?;
    if !display.backend().is_x11() {
        return Err("MediaDesk requires X11 or XWayland".into());
    }

    let data = app_dir("XDG_DATA_HOME", ".local/share")?;
    let config = app_dir("XDG_CONFIG_HOME", ".config")?;
    let mut warnings = Vec::new();
    let args: Vec<_> = env::args().skip(1).collect();
    let hosts_path = config.join(inspection::HOSTS_FILE);
    let saved_hosts = match filter::read_optional(&hosts_path)
        .and_then(|text| inspection::parse_hosts(text.as_deref().unwrap_or("")))
    {
        Ok(hosts) => hosts,
        Err(error) => {
            warnings.push(format!(
                "HTTPS inspection is off. {}: {error}",
                hosts_path.display()
            ));
            Default::default()
        }
    };
    let ordinary_session = args.first().is_none_or(|action| action != "recipe-live")
        || args.get(4).is_some_and(|mode| mode == "filtered");
    let inspection = if ordinary_session && !saved_hosts.is_empty() {
        match filter::read_optional(&config.join("filters.txt"))
            .map_err(Into::into)
            .and_then(|rules| {
                inspection::Inspection::new(&saved_hosts, rules.as_deref().unwrap_or(""))
            }) {
            Ok(inspection) => Some(Arc::new(inspection)),
            Err(error) => {
                warnings.push(format!("HTTPS inspection is off. {error}"));
                None
            }
        }
    } else {
        None
    };
    let active_hosts = if inspection.is_some() {
        saved_hosts.clone()
    } else {
        Default::default()
    };
    let proxy = proxy::Proxy::start(
        filter::load_hosts(&config, &data, &mut warnings)?,
        inspection,
    )?;
    if args.first().is_some_and(|arg| arg == "recipe-live") {
        return validate_live(&args, &config, &proxy, &data);
    }
    let pending_page = match args.as_slice() {
        [] => None,
        [action, url] if action == "open" => Some((recipe::web_url(url)?, None::<String>)),
        _ => return Err("Invalid desktop launch arguments".into()),
    };
    let recipes = recipe::all(&config, &mut warnings);
    let content = filter::Filters::load(&config, &data.join("filters"), &recipes, &mut warnings)?;
    let download_flag = config.join("downloads-enabled");
    let downloads_enabled = download_flag.is_file();
    let profiles = profiles::ProfileStore::load(&data);
    let locked = !smoke.active() && profiles.active_profile().has_pin();
    let db_path = profiles::ProfileStore::db_path(&data, &profiles.active)?;
    let library_db = Library::open(&db_path)?;
    let profile = if smoke.active() {
        data.join(format!("fixture-webkit-{}", std::process::id()))
    } else {
        data.join("webkit")
    };
    let mut context = WebContext::new(Some(profile));

    let events = EventLoopBuilder::<Action>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("MediaDesk")
        .with_inner_size(LogicalSize::new(1100., 720.))
        .build(&events)?;
    let stack = gtk::Stack::new();
    let vbox = window
        .default_vbox()
        .ok_or("Missing GTK window container")?;
    vbox.pack_start(&stack, true, true, 0);
    let library = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let site = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&library, "library");
    stack.add_named(&site, "site");
    let tab_strip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    tab_strip.style_context().add_class("md-tab-strip");
    site.pack_start(&tab_strip, false, false, 0);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    toolbar.style_context().add_class("md-toolbar");
    let close_button = gtk::Button::with_label("✕");
    close_button.set_tooltip_text(Some("Close tab (Ctrl+W)"));
    close_button.style_context().add_class("md-icon-btn");
    toolbar.pack_start(&close_button, false, false, 0);
    let reload = gtk::Button::with_label("↻");
    reload.set_tooltip_text(Some("Reload page (Ctrl+R)"));
    reload.style_context().add_class("md-icon-btn");
    toolbar.pack_start(&reload, false, false, 0);
    let pick_button = gtk::Button::with_label("Pick");
    pick_button.set_tooltip_text(Some("Pick elements for a site recipe"));
    pick_button.style_context().add_class("md-pill-btn");
    toolbar.pack_start(&pick_button, false, false, 0);
    let download_button = gtk::Button::with_label("⬇ Download");
    download_button.style_context().add_class("md-pill-btn");
    toolbar.pack_start(&download_button, false, false, 0);
    let download_sender = events.create_proxy();
    download_button.connect_clicked(move |_| {
        let _ = download_sender.send_event(Action::Download);
    });
    let focus_button = gtk::Button::with_label("⛶ Focus");
    focus_button.set_tooltip_text(Some("Toggle Focus player mode"));
    focus_button.style_context().add_class("md-pill-btn");
    toolbar.pack_end(&focus_button, false, false, 0);
    let stream_button = gtk::Button::with_label("⚡ Stream");
    stream_button.set_tooltip_text(Some("Play direct video stream without the webpage"));
    stream_button.style_context().add_class("md-pill-btn");
    toolbar.pack_end(&stream_button, false, false, 0);
    let page_status = gtk::Label::new(None);
    page_status.style_context().add_class("md-muted");
    toolbar.pack_end(&page_status, false, false, 6);
    let source_label = gtk::Label::new(Some("Internet Archive  ·  Filtering on"));
    source_label.style_context().add_class("md-muted");
    toolbar.pack_start(&source_label, false, false, 6);
    site.pack_start(&toolbar, false, false, 0);
    let media_controls = controls::Controls::new(&events.create_proxy());
    site.pack_end(&media_controls.bar, false, false, 0);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    site.pack_start(&page, true, true, 0);
    attach_tab_shortcuts(&site, events.create_proxy());

    let sender = events.create_proxy();
    close_button.connect_clicked(move |_| {
        let _ = sender.send_event(Action::Close);
    });
    let sender = events.create_proxy();
    reload.connect_clicked(move |_| {
        let _ = sender.send_event(Action::Reload);
    });
    let focus_sender = events.create_proxy();
    focus_button.connect_clicked(move |_| {
        let _ = focus_sender.send_event(Action::FocusPlayer);
    });
    let stream_sender = events.create_proxy();
    stream_button.connect_clicked(move |_| {
        let _ = stream_sender.send_event(Action::DirectStream);
    });
    let picker_sender = events.create_proxy();
    pick_button.connect_clicked(move |_| {
        let _ = picker_sender.send_event(Action::Pick);
    });
    let ipc_sender = events.create_proxy();
    let shell = WebViewBuilder::with_web_context(&mut context)
        .with_custom_protocol("mediadesk".into(), |_, request| shell_response(request))
        .with_navigation_handler(|url| url == SHELL)
        .with_new_window_req_handler(|_| false)
        .with_ipc_handler(move |request| {
            if request.uri() != SHELL {
                return;
            }
            let body = request.body();
            let action = match body.as_str() {
                "open" => Action::Open,
                "ready" => Action::Ready,
                message if message.len() <= MAX_IPC_BYTES => {
                    match serde_json::from_str::<Command>(message) {
                        Ok(command) => Action::Library(command),
                        Err(error) => {
                            eprintln!("Ignored invalid shell IPC message: {error}");
                            return;
                        }
                    }
                }
                _ => Action::IpcError("Request was too large to process.".into()),
            };
            let _ = ipc_sender.send_event(action);
        })
        .build_gtk(&library)?;
    let session = shell.webview().context().ok_or("Missing WebKit context")?;
    configure_proxy(&session, &proxy)?;
    shell.webview().connect_permission_request(|_, request| {
        request.deny();
        true
    });
    if let Some(settings) = WebViewExt::settings(&shell.webview()) {
        SettingsExt::set_enable_media_stream(&settings, false);
    }
    shell
        .webview()
        .connect_web_process_terminated(|view, reason| {
            eprintln!("Shell web process terminated ({reason:?}); reloading UI");
            view.load_uri(SHELL);
        });
    if smoke.active() {
        let unrelated = webkit2gtk::WebView::with_context(&webkit2gtk::WebContext::new_ephemeral());
        assert!(!shares_session(&unrelated, &session));
    }
    shell.load_url(SHELL)?;
    stack.show_all();
    media_controls.update(None, false, false);
    download_button.set_visible(downloads_enabled);
    stack.set_visible_child_name("library");
    {
        let directory_config = config.clone();
        let directory_data = data.clone();
        let refresh = move || {
            if directory_config.join("domain-directory.url").is_file() {
                let config = directory_config.clone();
                let data = directory_data.clone();
                std::thread::spawn(move || {
                    if let Err(error) = mediadesk::domains::sync(&config, &data, false) {
                        eprintln!("Could not refresh domain directory: {error}");
                    }
                });
            }
        };
        refresh();
        gtk::glib::timeout_add_local(Duration::from_secs(86400), move || {
            refresh();
            gtk::glib::ControlFlow::Continue
        });
    }

    let site_context = if profiles.active != "default" && !smoke.active() {
        Some(WebContext::new(Some(profiles::ProfileStore::webkit_dir(
            &data,
            &profiles.active,
        ))))
    } else {
        None
    };

    let mut app = App {
        window,
        proxy,
        context,
        session,
        site_context,
        site_session: None,
        shell,
        stack,
        site,
        tab_strip,
        toolbar,
        page,
        close_button,
        focus_button,
        stream_button,
        pick_button,
        download_button,
        page_status,
        source_label,
        media_controls,
        sender: events.create_proxy(),
        config,
        data,
        download_flag,
        downloads_enabled,
        saved_hosts,
        active_hosts,
        warnings,
        recipes,
        content,
        profiles,
        locked,
        library_db,
        smoke,
        pending_page,
        pending_item: None,
        tabs: Vec::new(),
        active_tab: None,
        next_tab_id: 0,
        search: None,
        active_request: None,
        website_pages: None,
        rate_clock: extract::RateClock::default(),
        playback_generation: 0,
        playback_task: None,
        control_sample: None,
        control_check: None,
        control_time: 0.0,
        floating: None,
        fixture_items: 0,
        idle_inhibitor: inhibit::IdleInhibitor::new(),
        lists_refreshing: false,
        download_task: None,
    };

    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                app.shutdown();
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(Action::Media(command)) => app.handle_media(command),
            Event::UserEvent(Action::MediaError(generation, error))
                if app.active_tab().is_some() && generation == app.playback_generation =>
            {
                eprintln!("Playback control: {error}");
                app.page_status.set_text("Use the site's player controls");
            }
            Event::UserEvent(Action::Playback {
                generation,
                sample,
                for_item,
            }) => app.handle_playback(generation, sample, for_item),
            Event::UserEvent(Action::IpcError(message)) => {
                set_shell_text(&app.shell, "status", &message);
            }
            Event::UserEvent(Action::Ready) => {
                app.send_ui_prefs();
                app.send_profiles(None);
                if !app.locked {
                    if app.pending_page.is_some() {
                        let _ = app.sender.send_event(Action::Open);
                    }
                    if let Ok(collections) = app.library_db.collections() {
                        send_shell(
                            &app.shell,
                            json!({"kind": "collections", "collections": collections}),
                        );
                    }
                }
                if !app.warnings.is_empty() {
                    set_shell_text(&app.shell, "filter-warning", &app.warnings.join("\n"));
                }
                if let Some(url) = app.smoke.url.as_ref().filter(|_| app.smoke.website) {
                    app.shell
                        .evaluate_script(&format!(
                            r#"
                        (() => {{
                            const receive = window.receive;
                            window.receive = message => {{
                                receive(message);
                                if (message.kind !== 'sites') return;
                                const saved = document.querySelector('[data-open-website]');
                                if (saved) {{
                                    saved.click();
                                }} else {{
                                    document.getElementById('website-url').value = {};
                                    document.getElementById('website-label').value = 'Fixture website';
                                    document.getElementById('website-form').requestSubmit();
                                }}
                            }};
                            document.querySelector('button[data-view="sites"]').click();
                        }})();
                    "#,
                            json!(url)
                        ))
                        .unwrap();
                } else if let Some(query) = &app.smoke.query {
                    app.shell
                        .evaluate_script(&format!(
                            "query.value = {}; document.getElementById('submit').click();",
                            json!(query)
                        ))
                        .unwrap();
                } else if app.smoke.active() && app.pending_page.is_none() {
                    app.shell
                        .evaluate_script("document.getElementById('open').click()")
                        .unwrap();
                }
            }
            Event::UserEvent(Action::ListsRefreshed(result)) => {
                app.lists_refreshing = false;
                let message =
                    result.unwrap_or_else(|error| format!("Could not refresh filters. {error}"));
                set_shell_text(&app.shell, "status", &message);
                app.send_settings();
            }
            Event::UserEvent(Action::PulledLinks {
                collection_id,
                result,
            }) => match result {
                Ok(links) => {
                    set_shell_text(&app.shell, "status", "");
                    send_shell(
                        &app.shell,
                        json!({
                            "kind": "pulled_links",
                            "collectionId": collection_id,
                            "links": links.into_iter().map(|(url, label)| json!({"url": url, "label": label})).collect::<Vec<_>>(),
                        }),
                    );
                }
                Err(error) => set_shell_text(
                    &app.shell,
                    "status",
                    &format!("Could not pull links: {error}"),
                ),
            },
            Event::UserEvent(Action::Download) if app.downloads_enabled => {
                if app.download_task.is_some() {
                    app.cancel_download();
                    app.page_status.set_text("Download canceled");
                } else if let Some(url) = app.active_tab().and_then(|t| t.view.webview().uri()) {
                    let referer = app
                        .active_tab()
                        .and_then(|t| t.current_item.as_ref())
                        .and_then(|item| app.recipes.iter().find(|r| r.id == item.site_id))
                        .and_then(|recipe| recipe.headers.referer.as_deref());
                    match download::Download::start(&url, referer) {
                        Ok(task) => {
                            app.download_button.set_label("Cancel download");
                            app.page_status.set_text("Starting download…");
                            app.download_task = Some(task.monitor(
                                app.page_status.clone(),
                                app.download_button.clone(),
                                app.sender.clone(),
                            ));
                        }
                        Err(error) => app.page_status.set_text(&error.to_string()),
                    }
                }
            }
            Event::UserEvent(Action::DownloadFinished) => {
                app.download_task = None;
            }
            Event::UserEvent(Action::Pick) => {
                if let Some(tab) = app.active_tab() {
                    let native = tab.view.webview();
                    let status = app.page_status.clone();
                    let pick = app.pick_button.clone();
                    let config = app.config.clone();
                    let smoke_picker = app.smoke.picker;
                    pick.set_sensitive(false);
                    let fixture_close = app.close_button.clone();
                    gtk::glib::MainContext::default().spawn_local(async move {
                        match picker::pick(native, config, smoke_picker).await {
                            Ok(path) => {
                                eprintln!("Saved picker draft at {}", path.display());
                                status.set_text("Draft saved");
                                status.set_tooltip_text(Some(&path.to_string_lossy()));
                            }
                            Err(error) => {
                                eprintln!("Picker: {error}");
                                status.set_text(&error);
                            }
                        }
                        pick.set_sensitive(true);
                        if smoke_picker {
                            fixture_close.emit_clicked();
                        }
                    });
                }
            }
            Event::UserEvent(Action::Reload) => {
                if let Some(idx) = app.active_tab {
                    if let Some(tab) = app.tabs.get_mut(idx) {
                        tab.focused = false;
                        app.focus_button.set_label("⛶ Focus");
                        app.focus_button.style_context().remove_class("md-active");
                        if tab.direct_stream_active {
                            tab.direct_stream_active = false;
                            app.stream_button.set_label("⚡ Stream");
                            app.stream_button.style_context().remove_class("md-active");
                            let _ = tab.view.load_url(&tab.original_url);
                        } else {
                            tab.view.webview().reload();
                        }
                    }
                }
            }
            Event::UserEvent(Action::FocusPlayer) => {
                if let Some(idx) = app.active_tab {
                    if let Some(tab) = app.tabs.get_mut(idx) {
                        let tab_id = tab.id;
                        let enable = !tab.focused;
                        if !enable {
                            tab.auto_focus = false;
                        }
                        let native = tab.view.webview();
                        let replies = app.sender.clone();
                        gtk::glib::MainContext::default().spawn_local(async move {
                            let result = playback::set_focus_mode(&native, enable).await;
                            let _ = replies.send_event(Action::FocusResult(tab_id, result));
                        });
                    }
                }
            }
            Event::UserEvent(Action::AutoFocus(tab_id)) => {
                if let Some(tab) = app.tabs.iter().find(|t| t.id == tab_id) {
                    if !tab.focused && !tab.direct_stream_active {
                        let native = tab.view.webview();
                        let replies = app.sender.clone();
                        gtk::glib::MainContext::default().spawn_local(async move {
                            if let Ok(true) = playback::set_focus_mode(&native, true).await {
                                let _ = replies.send_event(Action::FocusResult(tab_id, Ok(true)));
                            }
                        });
                    }
                }
            }
            Event::UserEvent(Action::FocusResult(tab_id, result)) => {
                let is_active = app.active_tab().is_some_and(|t| t.id == tab_id);
                if let Some(tab) = app.tabs.iter_mut().find(|t| t.id == tab_id) {
                    match result {
                        Ok(active) => {
                            tab.focused = active;
                            if is_active {
                                app.focus_button.set_label(if active {
                                    "◫ Show page"
                                } else {
                                    "⛶ Focus"
                                });
                                if active {
                                    app.focus_button.style_context().add_class("md-active");
                                } else {
                                    app.focus_button.style_context().remove_class("md-active");
                                }
                                app.page_status.set_text("");
                            }
                        }
                        Err(error) => {
                            if is_active {
                                app.page_status.set_text(&format!("Focus failed: {error}"));
                            }
                        }
                    }
                }
            }
            Event::UserEvent(Action::DirectStream) => {
                if let Some(idx) = app.active_tab {
                    let Some(tab) = app.tabs.get_mut(idx) else {
                        return;
                    };
                    if tab.direct_stream_active {
                        tab.direct_stream_active = false;
                        tab.focused = false;
                        app.focus_button.set_label("⛶ Focus");
                        app.focus_button.style_context().remove_class("md-active");
                        app.stream_button.set_label("⚡ Stream");
                        app.stream_button.style_context().remove_class("md-active");
                        app.page_status.set_text("");
                        let _ = tab.view.load_url(&tab.original_url);
                    } else {
                        let tab_id = tab.id;
                        let title = tab.label.clone();
                        let native = tab.view.webview();
                        let page_url = native
                            .uri()
                            .map(|u| u.to_string())
                            .unwrap_or_else(|| tab.original_url.clone());
                        tab.original_url = page_url.clone();
                        let referer = tab
                            .current_item
                            .as_ref()
                            .and_then(|item| app.recipes.iter().find(|r| r.id == item.site_id))
                            .and_then(|recipe| recipe.headers.referer.clone())
                            .or_else(|| Some(page_url.clone()));
                        let replies = app.sender.clone();
                        app.page_status.set_text("Extracting direct stream…");
                        gtk::glib::MainContext::default().spawn_local(async move {
                            if stream::is_direct_media_url(&page_url) {
                                let _ = replies.send_event(Action::DirectStreamResolved {
                                    tab_id,
                                    page_url: page_url.clone(),
                                    title,
                                    result: Ok(page_url),
                                });
                                return;
                            }
                            if let Some(dom_src) = playback::direct_video_src(&native).await {
                                let _ = replies.send_event(Action::DirectStreamResolved {
                                    tab_id,
                                    page_url,
                                    title,
                                    result: Ok(dom_src),
                                });
                                return;
                            }
                            std::thread::spawn(move || {
                                let result =
                                    stream::resolve_via_ytdlp(&page_url, referer.as_deref());
                                let _ = replies.send_event(Action::DirectStreamResolved {
                                    tab_id,
                                    page_url,
                                    title,
                                    result,
                                });
                            });
                        });
                    }
                }
            }
            Event::UserEvent(Action::DirectStreamResolved {
                tab_id,
                page_url,
                title,
                result,
            }) => {
                let is_active = app.active_tab().is_some_and(|t| t.id == tab_id);
                if let Some(tab) = app.tabs.iter_mut().find(|t| t.id == tab_id) {
                    match result {
                        Ok(stream_url) => {
                            let html = stream::player_html(&stream_url, &title);
                            tab.view.webview().load_html(&html, Some(&page_url));
                            tab.direct_stream_active = true;
                            tab.focused = false;
                            if is_active {
                                app.focus_button.set_label("⛶ Focus");
                                app.focus_button.style_context().remove_class("md-active");
                                app.stream_button.set_label("🌐 Webpage");
                                app.stream_button.style_context().add_class("md-active");
                                app.page_status.set_text("Direct stream");
                            }
                        }
                        Err(error) => {
                            if is_active {
                                app.page_status.set_text(&error);
                            }
                        }
                    }
                }
            }
            Event::UserEvent(Action::SelectTab(id)) => app.select_tab(id),
            Event::UserEvent(Action::CloseTab(id)) => {
                let should_exit = app.close_tab_by_id(id, true);
                if should_exit {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(Action::ShowLibrary) => {
                app.stack.set_visible_child_name("library");
                app.shell.webview().grab_focus();
            }
            Event::UserEvent(Action::Found {
                request,
                recipe,
                result,
                recovery,
            }) if app.active_request == Some(request) => {
                if let Some(recovery) = recovery {
                    if let Err(error) = app.library_db.save_domain_recovery(&recipe.id, &recovery) {
                        eprintln!("Could not save domain recovery for {}: {error}", recipe.id);
                    }
                }
                match result {
                    Ok(result) => match app.library_db.save(&recipe, &result.items) {
                        Ok(items) => {
                            app.fixture_items += items.len();
                            send_shell(
                                &app.shell,
                                json!({
                                    "kind": "results",
                                    "request": request,
                                    "site": recipe.label,
                                    "items": items,
                                    "invalid": result.invalid,
                                }),
                            );
                        }
                        Err(error) => send_shell(
                            &app.shell,
                            json!({
                                "kind": "source_error",
                                "request": request,
                                "site": recipe.label,
                                "error": error.to_string(),
                            }),
                        ),
                    },
                    Err(error) => send_shell(
                        &app.shell,
                        json!({
                            "kind": "source_error",
                            "request": request,
                            "site": recipe.label,
                            "error": error,
                        }),
                    ),
                }
            }
            Event::UserEvent(Action::UniversalFound {
                request,
                site_id,
                site_label,
                result,
            }) if app.active_request == Some(request) => match result {
                Ok(items) => match app.library_db.save_universal(&site_id, &site_label, &items) {
                    Ok(entries) => {
                        app.fixture_items += entries.len();
                        send_shell(
                            &app.shell,
                            json!({
                                "kind": "results",
                                "request": request,
                                "site": site_label,
                                "items": entries,
                                "invalid": 0,
                            }),
                        );
                    }
                    Err(error) => send_shell(
                        &app.shell,
                        json!({
                            "kind": "source_error",
                            "request": request,
                            "site": site_label,
                            "error": error.to_string(),
                        }),
                    ),
                },
                Err(error) => send_shell(
                    &app.shell,
                    json!({
                        "kind": "source_error",
                        "request": request,
                        "site": site_label,
                        "error": error,
                    }),
                ),
            },
            Event::UserEvent(Action::SearchDone(request))
                if app.active_request == Some(request) =>
            {
                app.active_request = None;
                app.search = None;
                let (searched, total) = app
                    .website_pages
                    .as_ref()
                    .map_or((0, 0), |(_, pages)| (pages.searched(), pages.total()));
                send_shell(
                    &app.shell,
                    json!({
                        "kind": "done",
                        "request": request,
                        "websitesSearched": searched,
                        "websitesTotal": total,
                    }),
                );
                if app.smoke.empty_ok && app.fixture_items == 0 {
                    println!("PASS: search fixture finished without results");
                    *flow = ControlFlow::Exit;
                    return;
                }
                if app.smoke.multi {
                    app.shell
                        .evaluate_script(
                            "send({action:'smoke_sources', labels:Array.from(document.querySelectorAll('#results section:has(article) h2'), heading => heading.textContent)});",
                        )
                        .unwrap();
                } else if app.smoke.source.is_some() {
                    app.shell
                        .evaluate_script(
                            "send({action:'create_collection', name:'Smoke collection'}); send({action:'favorite', key:Number(document.querySelector('.favorite').dataset.key), selected:true}); document.querySelector('article button').click();",
                        )
                        .unwrap();
                }
            }
            Event::UserEvent(Action::Library(command)) => {
                if app.handle_library(command) {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(Action::Open) => app.open_tab(),
            Event::UserEvent(Action::FixtureLoaded)
                if app.smoke.controls && app.control_check.is_none() =>
            {
                app.control_check = Some(0);
            }
            Event::UserEvent(Action::FixtureLoaded) if app.smoke.picker => {
                let _ = app.sender.send_event(Action::Pick);
            }
            Event::UserEvent(Action::FixtureLoaded) => app.close_button.emit_clicked(),
            Event::UserEvent(Action::Close) => {
                let should_exit = app.close_tab(true);
                if should_exit {
                    *flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}
