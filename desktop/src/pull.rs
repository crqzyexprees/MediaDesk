use crate::filter::Filters;
use futures_util::future::{select, Either};
use gtk::{glib, prelude::*};
use javascriptcore::ValueExt;
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
    time::Duration,
};
use webkit2gtk::{
    LoadEvent, PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType, SettingsExt, WebView,
    WebViewExt,
};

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

struct OffscreenPage {
    window: gtk::Window,
    view: WebView,
}

impl Drop for OffscreenPage {
    fn drop(&mut self) {
        self.view.stop_loading();
        unsafe { self.window.destroy() };
    }
}

pub async fn from_page(
    session: webkit2gtk::WebContext,
    content: Rc<Filters>,
    url: url::Url,
) -> Result<Vec<(String, String)>, String> {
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
    window.set_default_size(1100, 800);
    window.add(&view);
    window.show_all();
    let page = OffscreenPage { window, view };

    let state = Rc::new(RefCell::new(LoadState::default()));
    let track = state.clone();
    page.view.connect_load_changed(move |_, event| match event {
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
    page.view.connect_load_failed(move |_, _, _, error| {
        track.borrow_mut().finish(Err(error.to_string()));
        true
    });
    let track = state.clone();
    page.view.connect_web_process_terminated(move |_, _| {
        track
            .borrow_mut()
            .finish(Err("Page process stopped".into()));
    });

    page.view.load_uri(url.as_str());
    let loaded = match select(
        Box::pin(LoadWait(state)),
        glib::timeout_future(Duration::from_secs(18)),
    )
    .await
    {
        Either::Left((outcome, _)) => outcome,
        Either::Right(_) => Err("Timed out loading page".into()),
    };
    loaded?;

    // Brief settle for client-rendered link lists.
    glib::timeout_future(Duration::from_millis(400)).await;
    let script = r#"
        const seen = new Set();
        const out = [];
        for (const a of document.querySelectorAll('a[href]')) {
            try {
                const u = new URL(a.href, location.href);
                if (u.protocol !== 'http:' && u.protocol !== 'https:') continue;
                u.hash = '';
                const href = u.href;
                if (href === location.href.split('#')[0] || seen.has(href)) continue;
                seen.add(href);
                const text = (a.textContent || a.getAttribute('title') || '').replace(/\s+/g, ' ').trim();
                out.push([href, text.slice(0, 80) || u.hostname]);
                if (out.length >= 500) break;
            } catch (_) {}
        }
        return out;
    "#;
    let val = page
        .view
        .call_async_javascript_function_future(script, None, Some("mediadesk-pull"), None)
        .await
        .map_err(|e| e.to_string())?;
    let json = val.to_json(0).ok_or("Could not read links from page")?;
    serde_json::from_str::<Vec<(String, String)>>(&json).map_err(|e| e.to_string())
}
