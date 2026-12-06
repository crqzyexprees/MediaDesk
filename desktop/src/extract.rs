use futures_util::future::{select, Either};
use gtk::{gio, glib, prelude::*};
use mediadesk::recipe::{web_url, Item, Recipe};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};
use url::Url;
use webkit2gtk::{
    LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt, PermissionRequestExt,
    PolicyDecisionExt, PolicyDecisionType, SettingsExt, URIRequestExt, URIResponseExt,
    WebResourceExt, WebView, WebViewExt,
};

const WORLD: &str = "mediadesk-recipe";
pub type RateClock = Rc<RefCell<HashMap<String, Instant>>>;

#[derive(Debug)]
pub struct Extracted {
    pub items: Vec<Item>,
    pub invalid: usize,
}

#[derive(Debug)]
pub enum Failure {
    Other(String),
    Server(u32),
    Dns(String),
}

impl Failure {
    pub fn can_recover(&self) -> bool {
        matches!(self, Self::Server(_) | Self::Dns(_))
    }
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Other(error) => formatter.write_str(error),
            Self::Server(code) => write!(formatter, "Page returned HTTP {code}"),
            Self::Dns(host) => write!(formatter, "Could not resolve {host}"),
        }
    }
}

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

struct Runner {
    window: gtk::Window,
    view: WebView,
    load: Rc<RefCell<LoadState>>,
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.view.stop_loading();
        unsafe { self.window.destroy() };
    }
}

async fn within<T>(future: impl Future<Output = T>, time: Duration) -> Result<T, String> {
    match select(Box::pin(future), glib::timeout_future(time)).await {
        Either::Left((value, _)) => Ok(value),
        Either::Right(_) => Err("The site took too long to respond".into()),
    }
}

impl Runner {
    fn new(
        context: &webkit2gtk::WebContext,
        content: Option<&crate::filter::Filters>,
        recipe: &Recipe,
        trace: bool,
        visible: bool,
    ) -> Self {
        let view = WebView::with_context(context);
        view.connect_permission_request(|_, request| {
            request.deny();
            true
        });
        if let Some(settings) = WebViewExt::settings(&view) {
            SettingsExt::set_enable_media_stream(&settings, false);
        }
        if let Some(content) = content {
            content.attach(&view, Some(&recipe.id));
        }
        if trace {
            view.connect_resource_load_started(|_, resource, _| {
                resource.connect_failed(|resource, error| {
                    eprintln!(
                        "Resource failed {} [{:?}]",
                        resource_host(resource),
                        error.domain()
                    );
                });
                resource.connect_finished(|resource| {
                    if let Some(response) = resource.response() {
                        let status = response.status_code();
                        let mime = response.mime_type().unwrap_or_default();
                        if status >= 400 || mime.starts_with("video/") || mime.starts_with("audio/")
                        {
                            eprintln!(
                                "Resource response {} HTTP {} {}",
                                resource_host(resource),
                                status,
                                mime
                            );
                        }
                    }
                });
            });
        }
        let allowed = recipe.clone();
        view.connect_decide_policy(move |_, decision, kind| {
            if kind == PolicyDecisionType::NewWindowAction {
                decision.ignore();
                return true;
            }
            if kind != PolicyDecisionType::NavigationAction {
                return false;
            }
            let url = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|decision| decision.navigation_action())
                .and_then(|action| action.request())
                .and_then(|request| request.uri())
                .and_then(|uri| web_url(&uri).ok());
            if url.as_ref().is_some_and(|url| allowed.allows(url)) {
                return false;
            }
            decision.ignore();
            true
        });
        let load = Rc::new(RefCell::new(LoadState::default()));
        let track = load.clone();
        view.connect_load_changed(move |_, event| match event {
            LoadEvent::Started => track.borrow_mut().reset(),
            LoadEvent::Finished => {
                let mut state = track.borrow_mut();
                if state.outcome.is_none() {
                    state.finish(Ok(()));
                }
            }
            _ => {}
        });
        let track = load.clone();
        view.connect_load_failed(move |_, _, _, error| {
            track.borrow_mut().finish(Err(error.to_string()));
            true
        });
        let track = load.clone();
        view.connect_web_process_terminated(move |_, _| {
            track
                .borrow_mut()
                .finish(Err("Site process stopped".into()))
        });
        if let Some(user_agent) = &recipe.headers.user_agent {
            if let Some(settings) = WebViewExt::settings(&view) {
                webkit2gtk::SettingsExt::set_user_agent(&settings, Some(user_agent));
            }
        }
        let window = if visible {
            let window = gtk::Window::new(gtk::WindowType::Toplevel);
            window.set_title("MediaDesk live validation");
            window
        } else {
            gtk::OffscreenWindow::new().upcast()
        };
        window.set_default_size(1100, 800);
        window.add(&view);
        window.show_all();
        Self { window, view, load }
    }

    async fn wait(&self) -> Result<(), String> {
        within(LoadWait(self.load.clone()), Duration::from_secs(20)).await?
    }

    fn current(&self, recipe: &Recipe) -> Result<Url, String> {
        let url = web_url(self.view.uri().as_deref().unwrap_or_default())?;
        if !recipe.allows(&url) {
            return Err("Page left the recipe's allowed hosts".into());
        }
        Ok(url)
    }

    async fn js(&self, recipe: &Recipe, body: &str) -> Result<Value, String> {
        self.current(recipe)?;
        let result = within(
            self.view
                .call_async_javascript_function_future(body, None, Some(WORLD), None),
            Duration::from_secs(18),
        )
        .await?
        .map_err(|e| e.to_string())?;
        let json = webkit_value_json(&result).ok_or("Recipe script did not return a JSON value")?;
        serde_json::from_str(&json).map_err(|e| e.to_string())
    }

    async fn click(&self, recipe: &Recipe, selector: &str) -> Result<(), String> {
        let selector_js = serde_json::to_string(selector).expect("selector is a string");
        let script = format!("const el = document.querySelector({selector_js}); if (!el) return false; el.click(); return true;");
        within(
            async {
                loop {
                    if self.js(recipe, &script).await? == Value::Bool(true) {
                        return Ok(());
                    }
                    glib::timeout_future(Duration::from_millis(150)).await;
                }
            },
            Duration::from_secs(10),
        )
        .await
        .map_err(|_| format!("Gate selector did not appear: {selector}"))?
    }

    async fn rows(&self, recipe: &Recipe) -> Result<Vec<Value>, String> {
        let body = format!("const rows = await {}; if (!Array.isArray(rows)) throw new Error('Expected an array of items'); return rows.slice(0, 500);", recipe.extract);
        match self.js(recipe, &body).await? {
            Value::Array(rows) => Ok(rows),
            _ => Err("Expected an array of items".into()),
        }
    }

    async fn run(&self, recipe: &Recipe, query: &str) -> Result<Extracted, Failure> {
        let url = recipe.target(query)?;
        self.view.load_uri(url.as_str());
        let loaded = self.wait().await;
        let status = self
            .view
            .main_resource()
            .and_then(|resource| resource.response())
            .map_or(0, |response| response.status_code());
        if let Err(error) = loaded {
            if let Some(host) = url.host_str() {
                let resolver = gio::Resolver::default();
                if let Ok(Err(dns)) =
                    within(resolver.lookup_by_name_future(host), Duration::from_secs(3)).await
                {
                    if dns.matches(gio::ResolverError::NotFound)
                        || dns.matches(gio::ResolverError::TemporaryFailure)
                    {
                        return Err(Failure::Dns(host.to_owned()));
                    }
                }
            }
            if status < 400 {
                return Err(error.into());
            }
        }
        if (500..600).contains(&status) {
            return Err(Failure::Server(status));
        }
        if (400..500).contains(&status) {
            return Err(Failure::Other(format!("Page returned HTTP {status}")));
        }
        if let Some(gate) = &recipe.gate {
            for selector in &gate.wait_for {
                self.click(recipe, selector).await?;
                glib::timeout_future(Duration::from_millis(gate.settle_ms.max(100))).await;
                if self.view.is_loading() {
                    self.wait().await?;
                }
            }
        }
        let mut rows = self.rows(recipe).await?;
        if let Some(scroll) = &recipe.scroll {
            let selector = serde_json::to_string(&scroll.selector).expect("selector is a string");
            let body = format!("const el = document.querySelector({selector}); if (!el) return false; el.scrollIntoView({{block:'end'}}); el.scrollTop = el.scrollHeight; window.scrollTo(0, document.body.scrollHeight); return true;");
            let mut seen: std::collections::HashSet<_> =
                rows.iter().map(Value::to_string).collect();
            for _ in 0..scroll.max_pages {
                if rows.len() >= 500 || self.js(recipe, &body).await? != Value::Bool(true) {
                    break;
                }
                glib::timeout_future(Duration::from_millis(scroll.settle_ms)).await;
                let mut next = self.rows(recipe).await?;
                next.retain(|row| seen.insert(row.to_string()));
                if next.is_empty() {
                    break;
                }
                rows.extend(next);
            }
        }
        let (items, invalid) = recipe.normalize(&self.current(recipe)?, rows);
        Ok(Extracted { items, invalid })
    }
}

fn webkit_value_json(value: &javascriptcore::Value) -> Option<glib::GString> {
    use javascriptcore::ValueExt;
    value.to_json(0)
}

fn resource_host(resource: &webkit2gtk::WebResource) -> String {
    resource
        .uri()
        .and_then(|uri| Url::parse(&uri).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "local resource".into())
}

pub async fn run(
    context: &webkit2gtk::WebContext,
    content: Option<&crate::filter::Filters>,
    recipe: &Recipe,
    query: &str,
    clock: &RateClock,
    trace: bool,
    visible: bool,
) -> Result<Extracted, Failure> {
    let interval = Duration::from_millis(recipe.rate.min_interval_ms);
    loop {
        let now = Instant::now();
        let next = clock.borrow().get(&recipe.id).copied();
        if let Some(next) = next.filter(|&next| next > now) {
            glib::timeout_future(next - now).await;
            continue;
        }
        // Record the rate-limit window only when extraction actually starts so
        // canceled queries do not consume time for subsequent searches.
        clock
            .borrow_mut()
            .insert(recipe.id.clone(), Instant::now() + interval);
        break;
    }
    let runner = Runner::new(context, content, recipe, trace, visible);
    within(runner.run(recipe, query), Duration::from_secs(55)).await?
}
