use crate::recipe::{web_url, Recipe};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};
use url::Url;

pub type Directory = BTreeMap<String, DomainMove>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainMove {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    pub active: Option<DomainMove>,
    pub tried: Option<DomainMove>,
    pub failures: u8,
    pub review: Option<String>,
}

pub fn origin(value: &str) -> Result<Url, String> {
    let url = web_url(value)?;
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err("Domain entries must be origins without paths, queries, or fragments".into());
    }
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if url.scheme() != "https" && !loopback {
        return Err("Remote domain entries must use HTTPS".into());
    }
    Ok(url)
}

impl DomainMove {
    pub fn parse(self) -> Result<Self, String> {
        let from = origin(&self.from)?.origin().ascii_serialization();
        let to = origin(&self.to)?.origin().ascii_serialization();
        if from == to {
            return Err("The replacement must use a different origin".into());
        }
        Ok(Self { from, to })
    }

    pub fn recipe(&self, original: &Recipe) -> Result<Recipe, String> {
        let mapping = self.clone().parse()?;
        if ![&original.search_url, &original.listing_url]
            .into_iter()
            .flatten()
            .any(|value| {
                web_url(&value.replace("{q}", "sample"))
                    .is_ok_and(|url| url.origin().ascii_serialization() == mapping.from)
            })
        {
            return Err("The original origin is not used by this recipe".into());
        }
        let mut recipe = original.clone();
        recipe.domain = Some(mapping);
        Ok(recipe)
    }

    pub fn forward(&self, url: &Url) -> Option<Url> {
        self.redirect(url, &self.from, &self.to)
    }

    pub fn canonical(&self, url: &Url) -> Option<Url> {
        self.redirect(url, &self.to, &self.from)
    }

    fn redirect(&self, url: &Url, current: &str, replacement: &str) -> Option<Url> {
        if url.origin().ascii_serialization() != current {
            return None;
        }
        // Convert just the origin. Keep the encoded path, query, and fragment verbatim.
        let suffix = &url[url::Position::BeforePath..];
        Url::parse(&format!("{replacement}{suffix}")).ok()
    }
}

pub fn parse(text: &str) -> Result<Directory, String> {
    let values: Directory = serde_json::from_str(text).map_err(|error| error.to_string())?;
    values
        .into_iter()
        .map(|(id, entry)| {
            let entry = entry.parse().map_err(|error| format!("{id}: {error}"))?;
            Ok((id, entry))
        })
        .collect()
}

pub fn load(config: &Path, data: &Path) -> Result<Directory, String> {
    let mut directory = read(&data.join("subscribed-domains.json"))?;
    directory.extend(read(&config.join("domains.json"))?);
    Ok(directory)
}

fn read(path: &Path) -> Result<Directory, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Directory::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn sync(
    config: &Path,
    data: &Path,
    force: bool,
) -> Result<Option<usize>, Box<dyn std::error::Error>> {
    use std::{
        io::Write,
        process::Command,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    let path = config.join("domain-directory.url");
    let source = match fs::read_to_string(&path) {
        Ok(value) => web_url(value.trim())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if source.scheme() != "https" {
        return Err("The configured domain directory must use HTTPS".into());
    }
    let cache = data.join("subscribed-domains.json");
    if !force
        && cache
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(7 * 24 * 3600))
    {
        return Ok(None);
    }
    let download = Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--max-time",
            "20",
            "--max-filesize",
            "131072",
            "--",
            source.as_str(),
        ])
        .output()?;
    if !download.status.success() {
        return Err(format!(
            "Domain directory download failed. {}",
            String::from_utf8_lossy(&download.stderr)
        )
        .into());
    }
    let directory = parse(std::str::from_utf8(&download.stdout)?)?;
    for entry in directory.values() {
        for endpoint in [&entry.from, &entry.to] {
            let url = origin(endpoint)?;
            let public_name = match url.host() {
                Some(url::Host::Domain(host)) => {
                    host.contains('.') && !host.ends_with(".local") && !host.ends_with(".localhost")
                }
                _ => false,
            };
            if url.scheme() != "https" || !public_name {
                return Err("Subscribed addresses must be HTTPS domains, rather than IPs or local hostnames".into());
            }
        }
    }
    fs::create_dir_all(data)?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let temporary = data.join(format!(
        ".domain-directory-{}-{time}.tmp",
        std::process::id()
    ));
    let mut file = fs::File::create_new(&temporary)?;
    let saved = (|| -> Result<(), Box<dyn std::error::Error>> {
        serde_json::to_writer_pretty(&mut file, &directory)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, &cache)?;
        Ok(())
    })();
    if saved.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    saved?;
    Ok(Some(directory.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remaps_only_the_declared_origin_and_preserves_item_identity() {
        let original = crate::recipe::bundled();
        let directory = parse(r#"{"internet-archive":{"from":"https://archive.org","to":"https://replacement.example:8443"}}"#).unwrap();
        let candidate = directory["internet-archive"].recipe(&original).unwrap();
        let query = "test & film";
        let before = original.target(query).unwrap();
        let after = candidate.target(query).unwrap();
        assert_eq!(after.host_str(), Some("replacement.example"));
        assert_eq!(after.port(), Some(8443));
        assert_eq!(before.path(), after.path());
        assert_eq!(before.query(), after.query());
        assert!(!candidate.allows(&Url::parse("https://replacement.example/details/film").unwrap()));
        let (items, invalid) = candidate.normalize(
            &after,
            vec![json!({"id":"film","title":"Title","url":"/details/film"})],
        );
        assert_eq!(invalid, 0);
        assert_eq!(
            items[0].url,
            "https://replacement.example:8443/details/film"
        );
        assert!(parse(r#"{"internet-archive":{"from":"https://archive.org","to":"http://replacement.example"}}"#).is_err());
    }
}
