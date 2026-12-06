use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::Path};
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Vod,
    Hls,
    Progressive,
    Gif,
    Gallery,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Author {
    Hand,
    Picker,
    Llm,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub schema: u16,
    pub id: String,
    pub label: String,
    #[serde(rename = "match")]
    pub match_hosts: Vec<String>,
    pub media_kind: MediaKind,
    pub search_url: Option<String>,
    pub listing_url: Option<String>,
    pub scroll: Option<ScrollSpec>,
    pub extract: String,
    #[serde(default)]
    pub post: Vec<PostStep>,
    pub player: PlayerSpec,
    pub gate: Option<GateSpec>,
    pub antiadblock: Option<AntiAdblockSpec>,
    pub sources: Option<SourceSpec>,
    #[serde(default)]
    pub adblock: AdblockOverride,
    #[serde(default)]
    pub headers: HeaderOverride,
    pub rate: RateSpec,
    pub author: Author,
    pub verified_at: Option<i64>,
    #[serde(skip)]
    pub domain: Option<crate::domains::DomainMove>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScrollSpec {
    pub selector: String,
    pub max_pages: u8,
    pub settle_ms: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlayerSpec {
    pub url_pattern: String,
    pub autoplay: bool,
    pub fullscreen_ok: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GateSpec {
    pub wait_for: Vec<String>,
    pub max_hops: u8,
    pub settle_ms: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AntiAdblockSpec {
    #[serde(default)]
    pub spoof: Vec<String>,
    pub fallback_reload: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SourceSpec {
    pub tab_selector: String,
    pub quality_order: Vec<String>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct AdblockOverride {
    #[serde(default)]
    pub extra_block: Vec<String>,
    #[serde(default)]
    pub hide: Vec<String>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct HeaderOverride {
    pub user_agent: Option<String>,
    pub referer: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RateSpec {
    pub min_interval_ms: u64,
    pub max_concurrent: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PostStep {
    Regex {
        field: String,
        pattern: String,
        group: usize,
    },
    JsonPath {
        field: String,
        path: String,
    },
    Prefix {
        field: String,
        value: String,
    },
    Strip {
        field: String,
        chars: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub url: String,
    pub thumb: Option<String>,
    pub duration: Option<f64>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub parent: Option<String>,
}

pub fn web_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Expected an HTTP or HTTPS URL without credentials".into());
    }
    Ok(url)
}

impl Recipe {
    pub fn allows(&self, url: &Url) -> bool {
        if self
            .domain
            .as_ref()
            .is_some_and(|domain| domain.canonical(url).is_some())
        {
            return true;
        }
        url.host_str().is_some_and(|host| {
            self.match_hosts.iter().any(|pattern| {
                if let Some(domain) = pattern.strip_prefix("*.") {
                    host.strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
                } else {
                    host.eq_ignore_ascii_case(pattern)
                }
            })
        })
    }

    pub fn target(&self, query: &str) -> Result<Url, String> {
        let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let value = match &self.search_url {
            Some(template) if !query.is_empty() || self.listing_url.is_none() => {
                template.replace("{q}", &encoded)
            }
            _ => self.listing_url.clone().ok_or("No listing URL")?,
        };
        let url = web_url(&value)?;
        if !self.allows(&url) {
            return Err("Target host does not match recipe".into());
        }
        Ok(self
            .domain
            .as_ref()
            .and_then(|domain| domain.forward(&url))
            .unwrap_or(url))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema != 1 {
            return Err("schema must be 1".into());
        }
        if !(2..=40).contains(&self.id.len())
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("id must contain 2–40 lowercase letters, digits or hyphens".into());
        }
        if self.label.trim().is_empty() {
            return Err("label must not be empty".into());
        }
        if self.match_hosts.is_empty()
            || self.match_hosts.iter().any(|host| {
                let host = host.strip_prefix("*.").unwrap_or(host);
                url::Host::parse(host).is_err() || host.contains('*')
            })
        {
            return Err("match must contain valid domain patterns".into());
        }
        if self.search_url.is_none() && self.listing_url.is_none() {
            return Err("Provide search_url or listing_url".into());
        }
        if self.search_url.as_ref().is_some_and(|s| !s.contains("{q}")) {
            return Err("search_url must contain {q}".into());
        }
        for field in [&self.search_url, &self.listing_url].into_iter().flatten() {
            let url = web_url(&field.replace("{q}", "sample"))?;
            if !self.allows(&url) {
                return Err("Listing and search URLs must match a recipe host".into());
            }
        }
        let expression = self.extract.trim();
        if !expression.starts_with('(') || !expression.ends_with(')') {
            return Err("extract must be a parenthesized JavaScript expression".into());
        }
        if self.player.url_pattern.is_empty() || Regex::new(&self.player.url_pattern).is_err() {
            return Err("player.url_pattern must be a valid regular expression".into());
        }
        if self.media_kind == MediaKind::Hls && !self.player.autoplay {
            return Err("HLS requires player.autoplay".into());
        }
        if self.rate.min_interval_ms < 300 || self.rate.max_concurrent == 0 {
            return Err(
                "rate needs a minimum interval of at least 300 ms and nonzero concurrency".into(),
            );
        }
        if self.gate.as_ref().is_some_and(|g| {
            g.wait_for.len() > usize::from(g.max_hops)
                || g.max_hops > 8
                || g.settle_ms > 10_000
                || g.wait_for.iter().any(|s| s.trim().is_empty())
        }) {
            return Err(
                "gate needs nonempty selectors, at most 8 hops, and at most 10 seconds settling"
                    .into(),
            );
        }
        if self.scroll.as_ref().is_some_and(|s| {
            s.selector.trim().is_empty() || !(1..=20).contains(&s.max_pages) || s.settle_ms > 10_000
        }) {
            return Err(
                "scroll needs a selector, 1–20 pages, and at most 10 seconds settling".into(),
            );
        }
        for step in &self.post {
            let field = match step {
                PostStep::Regex {
                    field,
                    pattern,
                    group,
                } => {
                    let re = Regex::new(pattern).map_err(|e| format!("post regex: {e}"))?;
                    if *group >= re.captures_len() {
                        return Err("post regex group does not exist".into());
                    }
                    field
                }
                PostStep::JsonPath { field, path } => {
                    if !path.is_empty() && !path.starts_with('/') {
                        return Err("post json_path must be a JSON pointer".into());
                    }
                    field
                }
                PostStep::Prefix { field, .. } | PostStep::Strip { field, .. } => field,
            };
            if !matches!(field.as_str(), "id" | "title" | "url" | "thumb") {
                return Err(format!("post cannot transform field {field}"));
            }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let result = (|| {
            let file = fs::read(path).map_err(|e| e.to_string())?;
            let recipe: Self = serde_json::from_slice(&file).map_err(|e| e.to_string())?;
            recipe.validate()?;
            Ok(recipe)
        })();
        result.map_err(|e: String| format!("{}: {e}", path.display()))
    }

    pub fn normalize(&self, base: &Url, rows: Vec<serde_json::Value>) -> (Vec<Item>, usize) {
        let mut ids = HashSet::new();
        let mut invalid = 0;
        let mut items = Vec::new();
        let player = Regex::new(&self.player.url_pattern).expect("validated player pattern");
        let compiled_regexes: Vec<Option<Regex>> = self
            .post
            .iter()
            .map(|step| match step {
                PostStep::Regex { pattern, .. } => Regex::new(pattern).ok(),
                _ => None,
            })
            .collect();
        for mut row in rows.into_iter().take(500) {
            self.apply_post(&mut row, &compiled_regexes);
            let Ok(mut item) = serde_json::from_value::<Item>(row) else {
                invalid += 1;
                continue;
            };
            item.id = item.id.trim().to_owned();
            item.title = item.title.trim().to_owned();
            let url = base
                .join(item.url.trim())
                .ok()
                .and_then(|u| web_url(u.as_str()).ok());
            let Some(url) = url.filter(|u| {
                self.allows(u)
                    && (player.is_match(u.as_str())
                        || self
                            .domain
                            .as_ref()
                            .and_then(|domain| domain.canonical(u))
                            .is_some_and(|canonical| player.is_match(canonical.as_str())))
            }) else {
                invalid += 1;
                continue;
            };
            if item.id.is_empty() || item.title.is_empty() || item.url.trim().is_empty() {
                invalid += 1;
                continue;
            }
            item.url = self
                .domain
                .as_ref()
                .and_then(|domain| domain.forward(&url))
                .unwrap_or(url)
                .to_string();
            item.thumb = item
                .thumb
                .and_then(|thumb| base.join(&thumb).ok())
                .filter(|u| u.scheme() == "https" && self.allows(u))
                .map(|u| u.to_string());
            if ids.insert(item.id.clone()) {
                items.push(item);
            }
        }
        (items, invalid)
    }

    fn apply_post(&self, row: &mut serde_json::Value, compiled_regexes: &[Option<Regex>]) {
        for (step, compiled) in self.post.iter().zip(compiled_regexes.iter()) {
            let field = match step {
                PostStep::Regex { field, .. }
                | PostStep::JsonPath { field, .. }
                | PostStep::Prefix { field, .. }
                | PostStep::Strip { field, .. } => field,
            };
            let Some(value) = row.get_mut(field) else {
                continue;
            };
            let Some(input) = value.as_str() else {
                continue;
            };
            let output = match step {
                PostStep::Regex { group, .. } => compiled
                    .as_ref()
                    .and_then(|re| re.captures(input))
                    .and_then(|c| c.get(*group))
                    .map(|m| m.as_str().to_owned()),
                PostStep::JsonPath { path, .. } => serde_json::from_str::<serde_json::Value>(input)
                    .ok()
                    .and_then(|v| v.pointer(path)?.as_str().map(str::to_owned)),
                PostStep::Prefix { value, .. } => Some(format!("{value}{input}")),
                PostStep::Strip { chars, .. } => {
                    Some(input.trim_matches(|c| chars.contains(c)).to_owned())
                }
            };
            if let Some(output) = output {
                *value = output.into();
            }
        }
    }
}

pub fn bundled() -> Recipe {
    let recipe: Recipe = serde_json::from_str(include_str!("../recipes/internet-archive.json"))
        .expect("bundled Internet Archive recipe");
    recipe.validate().expect("valid bundled recipe");
    recipe
}

pub fn all(config: &Path, warnings: &mut Vec<String>) -> Vec<Recipe> {
    let dir = config.join("recipes");
    let mut recipes = vec![bundled()];
    let mut ids = HashSet::from([recipes[0].id.clone()]);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warnings.push(format!("{}: {e}", dir.display()));
            }
            return recipes;
        }
    };
    let mut paths: Vec<_> = entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(e) => {
                warnings.push(format!("{}: {e}", dir.display()));
                None
            }
        })
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    for path in paths {
        match Recipe::load(&path) {
            Ok(recipe) if ids.insert(recipe.id.clone()) => recipes.push(recipe),
            Ok(recipe) => warnings.push(format!(
                "{}: duplicate recipe ID {}",
                path.display(),
                recipe.id
            )),
            Err(error) => warnings.push(error),
        }
    }
    recipes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_recipe() -> Recipe {
        Recipe {
            schema: 1,
            id: "example-site".into(),
            label: "Example".into(),
            match_hosts: vec!["*.example.org".into(), "example.org".into()],
            media_kind: MediaKind::Vod,
            search_url: Some("https://example.org/search?q={q}".into()),
            listing_url: Some("https://example.org/list".into()),
            scroll: None,
            extract: "(() => [])()".into(),
            post: vec![],
            player: PlayerSpec {
                url_pattern: r"^https://(?:www\.)?example\.org/watch/".into(),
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
            author: Author::Hand,
            verified_at: None,
            domain: None,
        }
    }

    #[test]
    fn validates_all_schema_rules() {
        assert!(sample_recipe().validate().is_ok());

        let mut bad = sample_recipe();
        bad.schema = 2;
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.id = "A".into();
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.match_hosts.clear();
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.search_url = None;
        bad.listing_url = None;
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.search_url = Some("https://example.org/search".into());
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.extract = "[]".into();
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.player.url_pattern = "[unclosed".into();
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.media_kind = MediaKind::Hls;
        bad.player.autoplay = false;
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.rate.min_interval_ms = 299;
        assert!(bad.validate().is_err());

        let mut bad = sample_recipe();
        bad.post = vec![PostStep::Strip {
            field: "unknown".into(),
            chars: " ".into(),
        }];
        assert!(bad.validate().is_err());
    }

    #[test]
    fn allows_wildcards_and_encodes_target() {
        let recipe = sample_recipe();
        assert!(recipe.allows(&Url::parse("https://example.org/watch/1").unwrap()));
        assert!(recipe.allows(&Url::parse("https://cdn.example.org/watch/1").unwrap()));
        assert!(!recipe.allows(&Url::parse("https://badexample.org/watch/1").unwrap()));

        let search = recipe.target("sci-fi & drama").unwrap();
        assert_eq!(
            search.as_str(),
            "https://example.org/search?q=sci-fi+%26+drama"
        );
        let listing = recipe.target("").unwrap();
        assert_eq!(listing.as_str(), "https://example.org/list");
    }

    #[test]
    fn normalize_applies_post_steps_and_dedupes() {
        let mut recipe = sample_recipe();
        recipe.post = vec![
            PostStep::Strip {
                field: "title".into(),
                chars: " -".into(),
            },
            PostStep::Regex {
                field: "id".into(),
                pattern: r"id=(\d+)".into(),
                group: 1,
            },
            PostStep::Prefix {
                field: "url".into(),
                value: "/watch/".into(),
            },
            PostStep::JsonPath {
                field: "thumb".into(),
                path: "/img/src".into(),
            },
        ];
        recipe.validate().unwrap();
        let base = Url::parse("https://example.org/list").unwrap();
        let rows = vec![
            json!({
                "id": "id=42",
                "title": " - Film One - ",
                "url": "42",
                "thumb": r#"{"img":{"src":"/posters/42.jpg"}}"#
            }),
            json!({
                "id": "id=42",
                "title": "Duplicate",
                "url": "42"
            }),
            json!({
                "id": "id=99",
                "title": "   ",
                "url": "99"
            }),
        ];
        let (items, invalid) = recipe.normalize(&base, rows);
        assert_eq!(invalid, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "42");
        assert_eq!(items[0].title, "Film One");
        assert_eq!(items[0].url, "https://example.org/watch/42");
        assert_eq!(
            items[0].thumb.as_deref(),
            Some("https://example.org/posters/42.jpg")
        );
    }
}
