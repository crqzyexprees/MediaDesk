use javascriptcore::ValueExt;
use mediadesk::recipe::{self, Author, MediaKind, PlayerSpec, RateSpec, Recipe};
use serde::Deserialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use webkit2gtk::WebViewExt;

const WORLD: &str = "mediadesk-picker";

#[derive(Deserialize)]
struct Selection {
    card: String,
    title: String,
    thumb: String,
}

pub async fn pick(
    view: webkit2gtk::WebView,
    config: PathBuf,
    fixture: bool,
) -> Result<PathBuf, String> {
    let initial = recipe::web_url(view.uri().as_deref().unwrap_or_default())?;
    let script = format!(
        "const fixture = {fixture};\n{}",
        include_str!("../../ui/picker.js")
    );
    let result = view
        .call_async_javascript_function_future(&script, None, Some(WORLD), None)
        .await
        .map_err(|error| error.to_string())?;
    if view.uri().as_deref() != Some(initial.as_str()) {
        return Err("Page changed during picking".into());
    }
    let json = result.to_json(0).ok_or("Missing picker result")?;
    match json.as_str() {
        "false" => Err("Selection canceled".into()),
        "null" => Err("Selection expired".into()),
        _ => {
            let selection = serde_json::from_str(&json).map_err(|error| error.to_string())?;
            write_draft(&config, &initial, selection)
        }
    }
}

fn write_draft(config: &Path, url: &url::Url, selection: Selection) -> Result<PathBuf, String> {
    let host = url.host_str().ok_or("Missing page hostname")?;
    let id: String = format!("pick-{}", host.replace('.', "-"))
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(40)
        .collect();
    let selector = |s: &str| serde_json::to_string(s).expect("selector is a string");
    let card = selector(&selection.card);
    let title = selector(&selection.title);
    let thumb = selector(&selection.thumb);
    let extract = format!(
        r#"(() => Array.from(document.querySelectorAll({card})).flatMap(card => {{
        const anchor = card.matches('a[href]') ? card : card.querySelector('a[href]');
        const title = ({title} ? card.querySelector({title}) : card)?.textContent?.trim();
        const thumb = ({thumb} ? card.querySelector({thumb}) : card)?.getAttribute('src');
        return anchor && title ? [{{id: anchor.pathname + anchor.search, url: anchor.href, title, thumb}}] : [];
    }}))()"#
    );
    let draft = Recipe {
        schema: 1,
        id: id.clone(),
        label: host.into(),
        match_hosts: vec![host.into()],
        media_kind: MediaKind::Vod,
        search_url: None,
        listing_url: Some(url.to_string()),
        scroll: None,
        extract,
        post: vec![],
        player: PlayerSpec {
            url_pattern: format!(r"^https?://{}(?::[0-9]+)?/", regex::escape(host)),
            autoplay: false,
            fullscreen_ok: true,
        },
        gate: None,
        antiadblock: None,
        sources: None,
        adblock: Default::default(),
        headers: Default::default(),
        rate: RateSpec {
            min_interval_ms: 500,
            max_concurrent: 1,
        },
        author: Author::Picker,
        verified_at: None,
        domain: None,
    };
    draft.validate()?;
    let directory = config.join("drafts");
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let path = directory.join(format!("{id}-{seconds}.json"));
    let mut file = fs::File::create_new(&path).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec_pretty(&draft).map_err(|e| e.to_string())?;
    file.write_all(&data).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_preserves_query_parameters_in_item_identity() {
        let dir =
            std::env::temp_dir().join(format!("mediadesk-picker-test-{}", std::process::id()));
        let url = url::Url::parse("https://example.org/catalog").unwrap();
        let path = write_draft(
            &dir,
            &url,
            Selection {
                card: "article.item".into(),
                title: ":scope > h2".into(),
                thumb: ":scope > img".into(),
            },
        )
        .unwrap();
        let recipe = Recipe::load(&path).unwrap();
        assert!(recipe.extract.contains("anchor.pathname + anchor.search"));
        let _ = fs::remove_dir_all(&dir);
    }
}
