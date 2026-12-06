use crate::filter::Filters;
use futures_util::future::{select, Either};
use gtk::{glib, prelude::*};
use javascriptcore::ValueExt;
use mediadesk::{
    recipe::{web_url, Item},
    storage::SavedWebsite,
};
use serde::Deserialize;
use std::{
    cell::RefCell,
    collections::HashSet,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
    time::Duration,
};
use url::Url;
use webkit2gtk::{
    LoadEvent, PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType, SettingsExt,
    URIResponseExt, WebResourceExt, WebView, WebViewExt,
};

const WORLD: &str = "mediadesk-universal";

#[derive(Default)]
struct LoadState {
    outcome: Option<Result<(), String>>,
    waker: Option<Waker>,
}

impl LoadState {
    fn reset(&mut self) {
        self.outcome = None;
    }

    fn finish(&mut self, result: Result<(), String>) {
        self.outcome = Some(result);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

struct LoadWait(Rc<RefCell<LoadState>>);

impl Future for LoadWait {
    type Output = Result<(), String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.0.borrow_mut();
        if let Some(outcome) = state.outcome.clone() {
            Poll::Ready(outcome)
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

struct OffscreenTab {
    window: gtk::Window,
    view: WebView,
}

impl Drop for OffscreenTab {
    fn drop(&mut self) {
        self.view.stop_loading();
        unsafe { self.window.destroy() };
    }
}

#[derive(Deserialize)]
struct RawCard {
    id: String,
    title: String,
    url: String,
    #[serde(default)]
    thumb: Option<String>,
}

#[derive(Deserialize)]
struct SubmitOutcome {
    status: String,
    #[serde(default)]
    navigate: Option<String>,
}

fn substitute_search_url(template: &str, query: &str) -> Result<Url, String> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    web_url(&template.replace("{q}", &encoded))
}

fn fallback_search_urls(origin: &Url, query: &str) -> Vec<Url> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let base = origin.origin().ascii_serialization();
    [
        format!("{base}/search?q={encoded}"),
        format!("{base}/?s={encoded}"),
        format!("{base}/search/{encoded}"),
    ]
    .into_iter()
    .filter_map(|u| web_url(&u).ok())
    .collect()
}

fn is_listing_or_homepage_url(url: &Url, site_url: &Url) -> bool {
    let mut norm = url.clone();
    norm.set_fragment(None);
    let mut site_norm = site_url.clone();
    site_norm.set_fragment(None);
    if norm == site_norm && site_norm.query().is_none() {
        return true;
    }
    let path = norm.path().trim_end_matches('/').to_ascii_lowercase();
    let has_item_query = norm.query_pairs().any(|(k, v)| {
        !v.trim().is_empty()
            && matches!(
                k.to_ascii_lowercase().as_str(),
                "id" | "v" | "m" | "watch" | "movie" | "film" | "video" | "episode" | "ep"
            )
    });
    if has_item_query {
        return false;
    }
    matches!(
        path.as_str(),
        "" | "/home"
            | "/home.html"
            | "/index"
            | "/index.html"
            | "/index.php"
            | "/movies"
            | "/movie"
            | "/tv"
            | "/tv-shows"
            | "/series"
            | "/shows"
            | "/trending"
            | "/popular"
            | "/latest"
            | "/top"
            | "/top-imdb"
            | "/new"
            | "/browse"
            | "/search"
            | "/catalog"
            | "/discover"
    )
}

fn matches_query(title: &str, url: &Url, query: &str) -> bool {
    let words: Vec<String> = query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 2)
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return true;
    }
    let hay_title = title.to_ascii_lowercase();
    let hay_path = url.path().to_ascii_lowercase();
    words
        .iter()
        .any(|w| hay_title.contains(w) || hay_path.contains(w))
}

fn parse_extracted_items(
    json: &str,
    site_url: &Url,
    query: &str,
    require_query_match: bool,
) -> Result<Vec<Item>, String> {
    let raw: Vec<RawCard> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for card in raw {
        let title = card.title.trim().to_owned();
        let id = card.id.trim().to_owned();
        let Ok(url) = web_url(card.url.trim()) else {
            continue;
        };
        if id.is_empty() || title.is_empty() {
            continue;
        }
        if is_listing_or_homepage_url(&url, site_url) {
            continue;
        }
        if require_query_match && !matches_query(&title, &url, query) {
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let thumb = card
            .thumb
            .and_then(|t| web_url(t.trim()).ok())
            .filter(|u| u.scheme() == "https")
            .map(|u| u.to_string());
        out.push(Item {
            id,
            title,
            url: url.to_string(),
            thumb,
            duration: None,
            tags: Vec::new(),
            parent: None,
        });
        if out.len() >= 24 {
            break;
        }
    }
    Ok(out)
}

async fn within<T>(future: impl Future<Output = T>, limit: Duration) -> Result<T, String> {
    match select(Box::pin(future), glib::timeout_future(limit)).await {
        Either::Left((value, _)) => Ok(value),
        Either::Right(_) => Err("Timed out waiting for site".into()),
    }
}

pub async fn search_website(
    session: webkit2gtk::WebContext,
    content: Rc<Filters>,
    site: SavedWebsite,
    query: String,
) -> Result<Vec<Item>, String> {
    within(
        run_search(session, content, site, query),
        Duration::from_secs(28),
    )
    .await?
}

async fn navigate_and_wait(
    view: &WebView,
    state: &Rc<RefCell<LoadState>>,
    url: &Url,
    timeout: Duration,
) -> Result<(), String> {
    state.borrow_mut().reset();
    view.load_uri(url.as_str());
    within(LoadWait(state.clone()), timeout).await??;
    Ok(())
}

async fn try_submit_search(view: &WebView, query: &str) -> SubmitOutcome {
    let query_js = serde_json::to_string(query).expect("query string");
    let script = format!(
        r#"
        const query = {query_js};
        const wait = ms => new Promise(r => setTimeout(r, ms));
        const visible = el => {{
            if (!el || el.disabled || el.readOnly) return false;
            const style = getComputedStyle(el);
            if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) return false;
            const rect = el.getBoundingClientRect();
            return rect.width >= 8 && rect.height >= 8;
        }};
        function collectAll(root, selector, out = []) {{
            for (const el of root.querySelectorAll(selector)) out.push(el);
            for (const el of root.querySelectorAll('*')) {{
                if (el.shadowRoot) collectAll(el.shadowRoot, selector, out);
            }}
            return out;
        }}
        function scoreInput(i) {{
            const t = (i.type || 'text').toLowerCase();
            if (!['search', 'text', ''].includes(t) && i.getAttribute('role') !== 'searchbox') return -100;
            const meta = [i.name, i.id, i.placeholder, i.getAttribute('aria-label'), i.className, i.autocomplete].join(' ');
            if (/email|e-mail|user(name)?|pass(word)?|login|signin|sign-in|register|newsletter|subscribe|comment|captcha|otp|code/i.test(meta)) return -50;
            let s = 2; // Baseline positive score for any non-auth visible text input
            if (t === 'search' || i.getAttribute('role') === 'searchbox') s += 12;
            if (/\b(search|query|keyword|find|movie|movies|film|show|series|video|title|watch|q|s)\b/i.test(meta)) s += 8;
            if (/search/i.test(i.form?.action || '') || i.form?.getAttribute('role') === 'search' || i.closest('[role="search"], header, nav')) s += 6;
            const rect = i.getBoundingClientRect();
            if (rect.top >= 0 && rect.top < 350) s += 3;
            return s;
        }}
        function findInput() {{
            const inputs = collectAll(document, 'input, [role="searchbox"]').filter(visible);
            inputs.sort((a, b) => scoreInput(b) - scoreInput(a));
            return inputs.length && scoreInput(inputs[0]) > 0 ? inputs[0] : null;
        }}
        // Poll briefly for SPA hydration before giving up on the current page.
        let input = null;
        for (let attempt = 0; attempt < 8; attempt++) {{
            input = findInput();
            if (input) break;
            await wait(250);
        }}
        // Try clicking a non-navigating search toggle button (e.g. magnifying glass icon).
        if (!input) {{
            const toggle = collectAll(document, 'button, [role="button"]').find(el => {{
                if (!visible(el)) return false;
                const label = [el.getAttribute('aria-label'), el.title, el.className, el.id, el.textContent].join(' ');
                return /\bsearch\b/i.test(label) && !/google|bing|duckduckgo/i.test(label);
            }});
            if (toggle) {{
                toggle.click();
                for (let attempt = 0; attempt < 4; attempt++) {{
                    await wait(250);
                    input = findInput();
                    if (input) break;
                }}
            }}
        }}
        // If still no input, look for an in-site Search or Enter/Home link we can navigate to.
        if (!input) {{
            const pageOrigin = location.origin;
            const links = collectAll(document, 'a[href]').filter(a => {{
                try {{
                    const u = new URL(a.href, location.href);
                    return u.origin === pageOrigin && u.href.split('#')[0] !== location.href.split('#')[0];
                }} catch (_) {{ return false; }}
            }});
            const searchLink = links.find(a => {{
                const u = new URL(a.href, location.href);
                const text = [a.textContent, a.getAttribute('aria-label'), a.title].join(' ');
                return /\/search(\b|\/|\?|$)/i.test(u.pathname) || /\bsearch\b/i.test(text);
            }}) || links.find(a => {{
                const text = (a.textContent || '').trim();
                return /^(view full site|go to home(page)?|enter( site)?|home|browse|movies)$/i.test(text);
            }});
            if (searchLink) {{
                return {{ status: 'navigate', navigate: new URL(searchLink.href, location.href).href }};
            }}
            return {{ status: 'no_input' }};
        }}
        input.focus();
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
        if (setter && input instanceof HTMLInputElement) setter.call(input, query);
        else input.value = query;
        input.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: query, inputType: 'insertText' }}));
        input.dispatchEvent(new Event('change', {{ bubbles: true }}));
        const form = input.form || input.closest('form');
        if (form) {{
            try {{
                if (typeof form.requestSubmit === 'function') form.requestSubmit();
                else form.submit();
                return {{ status: 'submitted' }};
            }} catch (_) {{}}
        }}
        const btn = (form || input.parentElement || document).querySelector('button[type="submit"], input[type="submit"], button[aria-label*="search" i]');
        if (btn && visible(btn)) {{
            btn.click();
            return {{ status: 'submitted' }};
        }}
        for (const type of ['keydown', 'keypress', 'keyup']) {{
            input.dispatchEvent(new KeyboardEvent(type, {{ key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }}));
        }}
        return {{ status: 'submitted' }};
    "#
    );
    view.call_async_javascript_function_future(&script, None, Some(WORLD), None)
        .await
        .ok()
        .and_then(|v| v.to_json(0))
        .and_then(|j| serde_json::from_str::<SubmitOutcome>(&j).ok())
        .unwrap_or(SubmitOutcome {
            status: "no_input".into(),
            navigate: None,
        })
}

async fn extract_cards(
    view: &WebView,
    site_url: &Url,
    query: &str,
    require_query_match: bool,
    max_attempts: usize,
) -> Result<Vec<Item>, String> {
    let query_js = serde_json::to_string(query).expect("query string");
    let site_url_js = serde_json::to_string(site_url.as_str()).expect("site url string");
    let extract_script = format!(
        r#"
        const query = {query_js}.toLowerCase();
        const requireQueryMatch = {require_query_match};
        const siteBase = {site_url_js}.split('#')[0].replace(/\/+$/, '');
        const words = query.split(/[^a-z0-9]+/i).filter(w => w.length >= 2);
        const pageUrl = new URL(location.href);
        const baseDomain = pageUrl.hostname.split('.').slice(-2).join('.');
        const skipPath = /\/(login|signin|signup|register|account|profile|privacy|terms|dmca|contact|about|faq|help|support|cookie|settings|logout|rss|feed|sitemap|genre|genres|tag|tags|category|categories|year|country|actor|cast|director)(\/|$)/i;
        const listingOnlyPath = /^\/(home(\.html)?|index(\.[a-z0-9]+)?|movies?|tv(-shows)?|series|shows|trending|popular|latest|top(-imdb)?|new|browse|search|catalog|discover)\/?$/i;
        const mediaPath = /\/(watch|movie|movies|film|films|video|videos|show|shows|series|tv|episode|details|detail|title|play|stream|media|v|m|t|e)\/[^/]+/i;

        const candidates = new Map();
        for (const a of document.querySelectorAll('a[href]')) {{
            if (a.closest('header, nav, footer, [role="navigation"], [role="banner"], [role="contentinfo"]')) continue;
            const rawHref = (a.getAttribute('href') || '').trim();
            if (!rawHref || rawHref.startsWith('#') || /^javascript:/i.test(rawHref)) continue;
            let u;
            try {{ u = new URL(rawHref, location.href); }} catch (_) {{ continue; }}
            if (u.protocol !== 'http:' && u.protocol !== 'https:') continue;
            if (!u.hostname.endsWith(baseDomain)) continue;
            u.hash = '';
            const cleanHref = u.href.replace(/\/+$/, '');
            if (cleanHref === pageUrl.href.split('#')[0].replace(/\/+$/, '') || cleanHref === siteBase) continue;
            if (skipPath.test(u.pathname)) continue;
            const hasItemParam = ['id','v','m','watch','movie','film','video','episode','ep'].some(k => u.searchParams.get(k));
            if (!hasItemParam && (u.pathname === '/' || listingOnlyPath.test(u.pathname))) continue;

            const card = a.closest('article, li, [class*="card" i], [class*="item" i], [class*="movie" i], [class*="film" i], [class*="video" i], [class*="poster" i], [class*="result" i]') || a;
            const img = a.querySelector('img') || card.querySelector('img');
            const heading = a.querySelector('h1,h2,h3,h4,h5,h6,.title,[class*="title" i]')
                || (card !== a ? card.querySelector('h1,h2,h3,h4,h5,h6,.title,[class*="title" i]') : null);
            let title = (heading?.textContent || a.getAttribute('title') || img?.getAttribute('alt') || a.textContent || '')
                .replace(/\s+/g, ' ').trim();
            if (!title || title.length < 2 || title.length > 160) continue;
            if (/^(next|prev|previous|more|view all|see all|home|back|watch now|play|\d+)$/i.test(title)) continue;

            let score = 0;
            if (img) score += 4;
            if (mediaPath.test(u.pathname) || hasItemParam || /\.(html|htm)$/i.test(u.pathname)) score += 3;
            if (heading) score += 2;
            const lowerTitle = title.toLowerCase();
            const lowerPath = u.pathname.toLowerCase();
            let wordHits = 0;
            for (const w of words) {{
                if (lowerTitle.includes(w) || lowerPath.includes(w)) wordHits++;
            }}
            if (requireQueryMatch && words.length > 0 && wordHits === 0) continue;
            if (wordHits > 0) score += 3 + wordHits * 2;
            if (/[?&]page=\d+/i.test(u.search) || /\/page\/\d+/i.test(u.pathname)) score -= 6;
            if (score < 3) continue;

            const id = u.pathname + u.search;
            const thumb = img?.currentSrc || img?.getAttribute('data-src') || img?.getAttribute('src') || null;
            const prev = candidates.get(id);
            if (!prev || score > prev.score) {{
                candidates.set(id, {{ score, id, title, url: u.href, thumb }});
            }}
        }}
        return Array.from(candidates.values())
            .sort((a, b) => b.score - a.score)
            .slice(0, 24)
            .map(({{ id, title, url, thumb }}) => ({{ id, title, url, thumb }}));
    "#
    );

    let mut last_items = Vec::new();
    for attempt in 0..max_attempts {
        if let Ok(val) = view
            .call_async_javascript_function_future(&extract_script, None, Some(WORLD), None)
            .await
        {
            if let Some(json) = val.to_json(0) {
                if let Ok(items) =
                    parse_extracted_items(&json, site_url, query, require_query_match)
                {
                    if !items.is_empty() {
                        return Ok(items);
                    }
                    last_items = items;
                }
            }
        }
        if attempt + 1 < max_attempts {
            glib::timeout_future(Duration::from_millis(500)).await;
        }
    }
    Ok(last_items)
}

async fn run_search(
    session: webkit2gtk::WebContext,
    content: Rc<Filters>,
    site: SavedWebsite,
    query: String,
) -> Result<Vec<Item>, String> {
    let site_url = web_url(&site.url)?;
    let direct_target = match &site.search_url {
        Some(template) => Some(substitute_search_url(template, &query)?),
        None => None,
    };
    let start_url = match &direct_target {
        Some(url) => url.clone(),
        None => site_url.clone(),
    };

    let window: gtk::Window = gtk::OffscreenWindow::new().upcast();
    let view = WebView::with_context(&session);
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    if let Some(settings) = WebViewExt::settings(&view) {
        SettingsExt::set_enable_media_stream(&settings, false);
    }
    content.attach(&view, None);
    view.connect_decide_policy(|_, decision, kind| {
        if kind == PolicyDecisionType::NewWindowAction {
            decision.ignore();
            return true;
        }
        false
    });
    window.set_default_size(1200, 900);
    window.add(&view);
    window.show_all();
    let tab = OffscreenTab { window, view };

    let state = Rc::new(RefCell::new(LoadState::default()));
    let track = state.clone();
    tab.view.connect_load_changed(move |_, event| match event {
        LoadEvent::Started => track.borrow_mut().reset(),
        LoadEvent::Finished => {
            let mut s = track.borrow_mut();
            if s.outcome.is_none() {
                s.finish(Ok(()));
            }
        }
        _ => {}
    });
    let track = state.clone();
    tab.view.connect_load_failed(move |_, _, _, error| {
        track.borrow_mut().finish(Err(error.to_string()));
        true
    });
    let track = state.clone();
    tab.view.connect_web_process_terminated(move |_, _| {
        track
            .borrow_mut()
            .finish(Err("Site process stopped".into()));
    });

    navigate_and_wait(&tab.view, &state, &start_url, Duration::from_secs(12)).await?;

    if direct_target.is_some() {
        return extract_cards(&tab.view, &site_url, &query, false, 5).await;
    }

    // Stage 1: Look for a search box on the current page (with SPA hydration retries).
    let before_uri = tab.view.uri().map(|u| u.to_string()).unwrap_or_default();
    state.borrow_mut().reset();
    let mut outcome = try_submit_search(&tab.view, &query).await;

    // Stage 2: If the page linked to a dedicated /search or /home page, follow it and retry once.
    if outcome.status == "navigate" {
        if let Some(next_url) = outcome.navigate.as_deref().and_then(|u| web_url(u).ok()) {
            if navigate_and_wait(&tab.view, &state, &next_url, Duration::from_secs(9))
                .await
                .is_ok()
            {
                state.borrow_mut().reset();
                outcome = try_submit_search(&tab.view, &query).await;
            }
        }
    }

    if outcome.status == "submitted" {
        let _ = within(LoadWait(state.clone()), Duration::from_secs(6)).await;
        let after_uri = tab.view.uri().map(|u| u.to_string()).unwrap_or_default();
        if after_uri == before_uri {
            glib::timeout_future(Duration::from_millis(800)).await;
        }
        // If submission stayed on or redirected back to the homepage, require query-word matches
        // so unrelated homepage/trending cards are never returned as search results.
        let stayed_on_home = web_url(&after_uri)
            .is_ok_and(|u| is_listing_or_homepage_url(&u, &site_url) && u.query().is_none());
        let items = extract_cards(&tab.view, &site_url, &query, stayed_on_home, 5).await?;
        if !items.is_empty() {
            return Ok(items);
        }
    }

    // Stage 3: Probe common search URL patterns (/search?q=, /?s=, /search/<q>) on the site's current origin.
    let current_origin = tab
        .view
        .uri()
        .and_then(|u| web_url(&u).ok())
        .unwrap_or_else(|| start_url.clone());
    for candidate in fallback_search_urls(&current_origin, &query) {
        if navigate_and_wait(&tab.view, &state, &candidate, Duration::from_secs(6))
            .await
            .is_err()
        {
            continue;
        }
        let status = tab
            .view
            .main_resource()
            .and_then(|r| r.response())
            .map_or(200, |r| r.status_code());
        if status >= 400 {
            continue;
        }
        if tab
            .view
            .uri()
            .and_then(|u| web_url(&u).ok())
            .is_some_and(|u| is_listing_or_homepage_url(&u, &site_url) && u.query().is_none())
        {
            continue;
        }
        let items = extract_cards(&tab.view, &site_url, &query, true, 3).await?;
        if !items.is_empty() {
            return Ok(items);
        }
    }

    Err("No search results found automatically (set a Search URL template under Sites for this website)".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_search_template_and_parses_cards() {
        let site_url = Url::parse("https://example.org/home").unwrap();
        let url = substitute_search_url("https://example.org/search?q={q}", "the matrix").unwrap();
        assert_eq!(url.as_str(), "https://example.org/search?q=the+matrix");

        let fallbacks = fallback_search_urls(&site_url, "sci fi");
        assert_eq!(fallbacks.len(), 3);
        assert_eq!(fallbacks[0].as_str(), "https://example.org/search?q=sci+fi");
        assert_eq!(fallbacks[1].as_str(), "https://example.org/?s=sci+fi");
        assert_eq!(fallbacks[2].as_str(), "https://example.org/search/sci+fi");

        let items = parse_extracted_items(
            r#"[
                {"id":"/watch/1","title":"The Matrix","url":"https://example.org/watch/1","thumb":"https://example.org/p.jpg"},
                {"id":"/watch/1","title":"Duplicate","url":"https://example.org/watch/1"},
                {"id":"/bad","title":"Bad","url":"javascript:alert(1)"}
            ]"#,
            &site_url,
            "the matrix",
            true,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "The Matrix");
        assert_eq!(items[0].url, "https://example.org/watch/1");
    }

    #[test]
    fn rejects_homepage_listing_links_and_unrelated_cards() {
        let site_url = Url::parse("https://movies.example/").unwrap();
        let items = parse_extracted_items(
            r#"[
                {"id":"/","title":"Movies Home","url":"https://movies.example/"},
                {"id":"/home","title":"Home","url":"https://movies.example/home"},
                {"id":"/index.html","title":"Index","url":"https://movies.example/index.html"},
                {"id":"/movies","title":"All Movies","url":"https://movies.example/movies"},
                {"id":"/tv","title":"TV Shows","url":"https://movies.example/tv"},
                {"id":"/trending","title":"Trending","url":"https://movies.example/trending"},
                {"id":"/popular","title":"Popular","url":"https://movies.example/popular"},
                {"id":"/latest","title":"Latest","url":"https://movies.example/latest"},
                {"id":"/top","title":"Top Rated","url":"https://movies.example/top"},
                {"id":"/new","title":"New Releases","url":"https://movies.example/new"},
                {"id":"/watch/unrelated","title":"Random Trending Film","url":"https://movies.example/watch/unrelated"},
                {"id":"/watch/inception-2010","title":"Inception (2010)","url":"https://movies.example/watch/inception-2010"},
                {"id":"/detail?id=99","title":"Inception Behind the Scenes","url":"https://movies.example/detail?id=99"}
            ]"#,
            &site_url,
            "inception",
            true,
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://movies.example/watch/inception-2010");
        assert_eq!(items[1].url, "https://movies.example/detail?id=99");
    }
}
