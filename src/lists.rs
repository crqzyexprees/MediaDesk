use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SOURCES: &[(&str, &str)] = &[
    ("EasyList ad servers","https://raw.githubusercontent.com/easylist/easylist/master/easylist/easylist_adservers.txt"),
    ("EasyPrivacy tracking servers","https://raw.githubusercontent.com/easylist/easylist/master/easyprivacy/easyprivacy_trackingservers.txt"),
    ("uBlock Origin privacy","https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/privacy.txt"),
];

fn import_hosts(input: &str) -> BTreeSet<String> {
    let mut hosts = BTreeSet::new();
    let mut conditional = 0usize;
    for line in input.lines().map(str::trim) {
        if line.starts_with("!#if ") {
            conditional += 1;
            continue;
        }
        if line == "!#endif" {
            conditional = conditional.saturating_sub(1);
            continue;
        }
        if conditional > 0 {
            continue;
        }
        let (prefix, rule) = line.strip_prefix("@@").map_or(("", line), |r| ("@@", r));
        if let Some(host) = rule.strip_prefix("||").and_then(|s| s.strip_suffix('^')) {
            if host.len() <= 253
                && host.contains('.')
                && host.split('.').all(|s| {
                    !s.is_empty()
                        && s.len() <= 63
                        && !s.starts_with('-')
                        && !s.ends_with('-')
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                hosts.insert(format!("{prefix}{}", host.to_ascii_lowercase()));
            }
        }
    }
    hosts
}

pub fn sync(force: bool) -> Result<(), Box<dyn std::error::Error>> {
    let data = mediadesk::app_dir("XDG_DATA_HOME", ".local/share")?;
    fs::create_dir_all(&data)?;
    let file = data.join("subscribed-hosts.txt");
    if !force
        && file
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(7 * 86400))
    {
        println!("The cached host lists are less than seven days old.");
        return Ok(());
    }
    let mut all = BTreeSet::new();
    for (name, url) in SOURCES {
        let output = Command::new("curl")
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--max-time",
                "60",
                "--max-filesize",
                "16777216",
                url,
            ])
            .output()?;
        if !output.status.success() {
            return Err(format!("{name}: {}", String::from_utf8_lossy(&output.stderr)).into());
        }
        let hosts = import_hosts(std::str::from_utf8(&output.stdout)?);
        if hosts.is_empty() {
            return Err(format!("{name} supplied no unconditional host rules").into());
        }
        println!("{name}: {} host rules", hosts.len());
        all.extend(hosts);
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let tmp = data.join(format!(".subscribed-hosts-{}-{nanos}", std::process::id()));
    let mut out = fs::File::create_new(&tmp)?;
    let result = (|| -> io::Result<()> {
        let mut buffered = io::BufWriter::new(&mut out);
        for host in &all {
            writeln!(buffered, "{host}")?;
        }
        buffered.flush()?;
        drop(buffered);
        out.sync_all()?;
        fs::rename(&tmp, &file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    println!(
        "Saved {} unique host rules. Restart MediaDesk to load them.",
        all.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_only_unconditional_domain_rules() {
        let result=import_hosts("||A.test^\n||b.test^$third-party\n||b.test/path^\n@@||safe.a.test^\n!#if ext_ublock\n||private.test^\n!#endif");
        assert_eq!(
            result,
            BTreeSet::from(["a.test".to_owned(), "@@safe.a.test".to_owned()])
        );
    }
}
