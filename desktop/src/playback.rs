use crate::{controls::MediaCommand, Action};
use gtk::glib;
use javascriptcore::ValueExt;
use serde::Deserialize;
use std::time::Duration;
use tao::event_loop::EventLoopProxy;
use webkit2gtk::{WebView, WebViewExt};

const WORLD: &str = "mediadesk-playback";
const FIND: &str = r#"
    function usable(element) {
        return Boolean(element && element.isConnected
            && (element.localName === 'video' || element.localName === 'audio')
            && Number.isFinite(element.currentTime)
            && (element.readyState > 0 || element.played.length > 0 || !element.paused || element.error));
    }
    const cached = window.__mediadeskPlayer;
    window.__mediadeskScanTick = ((window.__mediadeskScanTick || 0) + 1) % 6;
    let player = null;
    if (usable(cached) && ((!cached.paused && !cached.ended && !cached.error) || window.__mediadeskScanTick !== 0)) {
        player = cached;
    } else {
        const media = [];
        function walk(root) {
            for (const element of root.querySelectorAll('*')) {
                if (usable(element)) {
                    media.push(element);
                }
                const child = element.shadowRoot ||
                              (element.localName === 'iframe' ? element.contentDocument : null);
                if (child) walk(child);
            }
        }
        walk(document);
        player = media.find(element => !element.paused && !element.ended && !element.error)
            || media.find(element => element.played.length > 0)
            || media.find(element => !element.error && element.localName === 'video')
            || media[0]
            || null;
        window.__mediadeskPlayer = player;
    }
"#;

const SAMPLE: &str = r#"
    return player ? {
        position:player.currentTime, paused:player.paused, ended:player.ended,
        started:player.played.length > 0,
        stalled:Boolean(player.error || (!player.paused && player.readyState < 2)),
        duration:Number.isFinite(player.duration) ? player.duration : null,
        seekable:player.seekable.length > 0, muted:player.muted,
        volume:Number.isFinite(player.volume) ? player.volume : 1,
        captions:Array.from(player.textTracks || []).some(t => t.mode === 'showing'),
        rate:player.playbackRate
    } : null;
"#;

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Sample {
    pub position: f64,
    pub paused: bool,
    pub ended: bool,
    pub started: bool,
    pub stalled: bool,
    pub duration: Option<f64>,
    pub seekable: bool,
    pub muted: bool,
    #[serde(default = "default_volume")]
    pub volume: f64,
    #[serde(default)]
    pub captions: bool,
    pub rate: f64,
}

fn default_volume() -> f64 {
    1.0
}

pub fn track(
    view: WebView,
    target: Option<url::Url>,
    generation: u64,
    sender: EventLoopProxy<Action>,
) -> glib::JoinHandle<()> {
    let target = target.map(|mut url| {
        url.set_fragment(None);
        url
    });
    let script = format!("(() => {{{FIND}{SAMPLE}}})()");
    glib::MainContext::default().spawn_local(async move {
        loop {
            glib::timeout_future(Duration::from_millis(330)).await;
            let uri = view.uri().and_then(|uri| url::Url::parse(&uri).ok());
            let for_item = target
                .as_ref()
                .zip(uri.as_ref())
                .is_some_and(|(target, current)| {
                    let mut current = current.clone();
                    current.set_fragment(None);
                    current == *target
                        || (target.host_str() == Some("archive.org")
                            && current.origin() == target.origin()
                            && target.path().starts_with("/details/")
                            && current
                                .path()
                                .strip_prefix(target.path())
                                .is_some_and(|rest| rest.starts_with('/')))
                });
            let sample = if uri.is_some_and(|u| matches!(u.scheme(), "http" | "https")) {
                view.evaluate_javascript_future(&script, Some(WORLD), None)
                    .await
                    .ok()
                    .and_then(|value| value.to_json(0))
                    .and_then(|text| serde_json::from_str::<Option<Sample>>(&text).ok().flatten())
            } else {
                None
            };
            if sender
                .send_event(Action::Playback {
                    generation,
                    sample,
                    for_item,
                })
                .is_err()
            {
                break;
            }
        }
    })
}

pub async fn control(view: &WebView, command: MediaCommand) -> Result<(), glib::Error> {
    let command = match command {
        MediaCommand::PlayPause => "if (player.paused || player.ended) { await player.play(); } else { player.pause(); }".into(),
        MediaCommand::Skip(delta) if delta.is_finite() => format!(
            "const max = Number.isFinite(player.duration) ? player.duration : player.currentTime + Math.max(0, {delta}); player.currentTime = Math.min(max, Math.max(0, player.currentTime + ({delta})));"
        ),
        MediaCommand::Mute => "player.muted = !player.muted;".into(),
        MediaCommand::Volume(vol) if vol.is_finite() => format!(
            "const v = Math.min(1, Math.max(0, {vol})); player.volume = v; player.muted = v === 0;"
        ),
        MediaCommand::Captions => r#"
            const tracks = Array.from(player.textTracks || []).filter(t => t.kind === 'subtitles' || t.kind === 'captions' || !t.kind);
            if (tracks.length) {
                const active = tracks.findIndex(t => t.mode === 'showing');
                for (const t of tracks) t.mode = 'disabled';
                const next = active + 1;
                if (next < tracks.length) tracks[next].mode = 'showing';
            }
        "#.into(),
        MediaCommand::Speed => "const speeds = [0.5,0.75,1,1.25,1.5,2]; player.playbackRate = speeds.find(rate => rate > player.playbackRate) ?? speeds[0];".into(),
        MediaCommand::Seek(position) if position.is_finite() => format!(
            "if (Number.isFinite(player.duration) && player.seekable.length) {{ player.currentTime = Math.min(player.duration, Math.max(0,{position})); }}"
        ),
        _ => return Ok(()),
    };
    let script = format!(
        "{FIND}\nif (!player) throw new Error('No accessible media');\n{command}\nreturn true;"
    );
    view.call_async_javascript_function_future(&script, None, Some(WORLD), None)
        .await
        .map(|_| ())
}

pub async fn set_focus_mode(view: &WebView, enable: bool) -> Result<bool, String> {
    if !enable {
        let script = r#"
            document.getElementById('__mediadesk-focus-style')?.remove();
            for (const el of document.querySelectorAll('.__md-focus-target, .__md-focus-ancestor')) {
                el.classList.remove('__md-focus-target', '__md-focus-ancestor');
            }
            document.documentElement.classList.remove('__md-focus-active');
            return false;
        "#;
        view.call_async_javascript_function_future(script, None, Some(WORLD), None)
            .await
            .map_err(|e| e.to_string())?;
        return Ok(false);
    }

    let script = format!(
        r#"
        {FIND}
        let target = null;
        if (player && player.ownerDocument === document) {{
            target = player.closest('.jwplayer, .video-js, .plyr, [class*="player-container" i], [class*="video-player" i]') || player;
        }}
        if (!target) {{
            const iframes = Array.from(document.querySelectorAll('iframe')).filter(f => {{
                const r = f.getBoundingClientRect();
                if (r.width < 240 || r.height < 140) return false;
                const src = (f.src || '').toLowerCase();
                if (/googlesyndication|doubleclick|adnxs|facebook|twitter|disqus|captcha|recaptcha|hcaptcha|turnstile/.test(src)) return false;
                return true;
            }});
            iframes.sort((a, b) => {{
                const score = f => {{
                    const r = f.getBoundingClientRect();
                    let s = r.width * r.height;
                    if (f.allowFullscreen || f.hasAttribute('allowfullscreen')) s *= 2;
                    if (/embed|player|stream|video|watch|vid|movie/i.test(f.src || '')) s *= 1.5;
                    return s;
                }};
                return score(b) - score(a);
            }});
            target = iframes[0] || null;
        }}
        if (!target) return false;

        document.getElementById('__mediadesk-focus-style')?.remove();
        for (const el of document.querySelectorAll('.__md-focus-target, .__md-focus-ancestor')) {{
            el.classList.remove('__md-focus-target', '__md-focus-ancestor');
        }}

        const style = document.createElement('style');
        style.id = '__mediadesk-focus-style';
        style.textContent = `
            html.__md-focus-active, html.__md-focus-active body {{
                overflow: hidden !important;
                background: #000 !important;
            }}
            .__md-focus-ancestor {{
                position: static !important;
                transform: none !important;
                filter: none !important;
                clip-path: none !important;
                overflow: visible !important;
                z-index: auto !important;
                contain: none !important;
            }}
            .__md-focus-target {{
                position: fixed !important;
                inset: 0 !important;
                width: 100vw !important;
                height: 100vh !important;
                max-width: 100vw !important;
                max-height: 100vh !important;
                margin: 0 !important;
                padding: 0 !important;
                border: none !important;
                z-index: 2147483647 !important;
                background: #000 !important;
                object-fit: contain !important;
            }}
        `;
        (document.head || document.documentElement).append(style);
        document.documentElement.classList.add('__md-focus-active');
        target.classList.add('__md-focus-target');
        for (let p = target.parentElement; p && p !== document.documentElement; p = p.parentElement) {{
            p.classList.add('__md-focus-ancestor');
        }}
        return true;
    "#
    );
    let val = view
        .call_async_javascript_function_future(&script, None, Some(WORLD), None)
        .await
        .map_err(|e| e.to_string())?;
    Ok(val.to_json(0).as_deref() == Some("true"))
}

pub async fn direct_video_src(view: &WebView) -> Option<String> {
    let script = format!(
        r#"
        {FIND}
        const candidates = [];
        if (player) {{
            if (player.currentSrc) candidates.push(player.currentSrc);
            if (player.src) candidates.push(player.src);
            for (const s of player.querySelectorAll('source[src]')) candidates.push(s.src);
        }}
        for (const v of document.querySelectorAll('video')) {{
            if (v.currentSrc) candidates.push(v.currentSrc);
            if (v.src) candidates.push(v.src);
            for (const s of v.querySelectorAll('source[src]')) candidates.push(s.src);
        }}
        return candidates.find(u => /^https?:\/\//i.test(u)) || null;
    "#
    );
    let val = view
        .call_async_javascript_function_future(&script, None, Some(WORLD), None)
        .await
        .ok()?;
    let json = val.to_json(0)?;
    serde_json::from_str::<Option<String>>(&json).ok().flatten()
}
