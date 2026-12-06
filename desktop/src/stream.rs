use mediadesk::recipe::web_url;
use std::process::{Command, Stdio};

pub fn is_direct_media_url(raw: &str) -> bool {
    let Ok(url) = web_url(raw) else {
        return false;
    };
    let path = url.path().to_ascii_lowercase();
    [
        ".mp4", ".webm", ".m3u8", ".mkv", ".mov", ".m4v", ".ogg", ".ogv", ".mp3", ".m4a",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
}

pub fn resolve_via_ytdlp(page_url: &str, referer: Option<&str>) -> Result<String, String> {
    let url = web_url(page_url)?;
    let mut cmd = Command::new("yt-dlp");
    if let Some(ref_url) = referer.and_then(|r| web_url(r).ok()) {
        cmd.arg("--referer").arg(ref_url.as_str());
    }
    cmd.args([
        "--ignore-config",
        "--no-playlist",
        "--no-warnings",
        "--get-url",
        "--format",
        "best[ext=mp4]/best",
        "--socket-timeout",
        "12",
        "--",
        url.as_str(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "Install yt-dlp for direct stream extraction, or use Focus player".to_owned()
        } else {
            e.to_string()
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("No direct stream found — try Focus player");
        return Err(detail.chars().take(100).collect());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| web_url(line).is_ok())
        .map(str::to_owned)
        .ok_or_else(|| "No direct stream found — try Focus player".into())
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn player_html(stream_url: &str, title: &str) -> String {
    let src = escape_html(stream_url);
    let heading = escape_html(title);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{heading} · MediaDesk Player</title>
<style>
* {{ box-sizing: border-box; }}
html, body {{
    margin: 0;
    width: 100%;
    height: 100%;
    background: #000;
    color: #e6edf3;
    font: 14px/1.4 "Inter", "Cantarell", system-ui, sans-serif;
    overflow: hidden;
}}
#wrap {{
    position: relative;
    width: 100vw;
    height: 100vh;
    display: grid;
    place-items: center;
    background: #000;
}}
video {{
    width: 100%;
    height: 100%;
    max-width: 100vw;
    max-height: 100vh;
    object-fit: contain;
    background: #000;
    outline: none;
}}
#overlay {{
    position: fixed;
    top: 0;
    left: 0;
    right: 0;
    padding: 14px 20px;
    background: linear-gradient(to bottom, rgba(0,0,0,0.78), transparent);
    pointer-events: none;
    transition: opacity 0.3s ease;
    font-weight: 600;
    font-size: 15px;
}}
#overlay.hidden {{ opacity: 0; }}
#err {{
    position: fixed;
    bottom: 64px;
    left: 50%;
    transform: translateX(-50%);
    background: rgba(20, 24, 30, 0.92);
    border: 1px solid rgba(255,255,255,0.14);
    padding: 10px 16px;
    border-radius: 10px;
    font-size: 13px;
    display: none;
}}
</style>
</head>
<body>
<div id="wrap">
    <video id="v" src="{src}" controls autoplay playsinline></video>
    <div id="overlay">{heading}</div>
    <div id="err"></div>
</div>
<script>
const v = document.getElementById('v');
const overlay = document.getElementById('overlay');
const err = document.getElementById('err');
let hideTimer;
function showOverlay() {{
    overlay.classList.remove('hidden');
    clearTimeout(hideTimer);
    if (!v.paused) hideTimer = setTimeout(() => overlay.classList.add('hidden'), 2200);
}}
v.addEventListener('playing', showOverlay);
v.addEventListener('pause', showOverlay);
document.addEventListener('mousemove', showOverlay);
v.addEventListener('error', () => {{
    err.textContent = 'Could not decode direct stream. Click Reload to return to the webpage.';
    err.style.display = 'block';
}});
v.focus();
</script>
</body>
</html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_direct_media_urls_and_escapes_html() {
        assert!(is_direct_media_url(
            "https://cdn.example.org/movie.mp4?token=1"
        ));
        assert!(is_direct_media_url(
            "https://cdn.example.org/live/index.m3u8"
        ));
        assert!(!is_direct_media_url("https://example.org/watch/movie-123"));

        let html = player_html("https://cdn.example.org/a.mp4?a=1&b=2", "Film <1>");
        assert!(html.contains("src=\"https://cdn.example.org/a.mp4?a=1&amp;b=2\""));
        assert!(html.contains("Film &lt;1&gt;"));
    }
}
