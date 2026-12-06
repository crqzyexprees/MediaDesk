use mediadesk::{
    app_dir,
    recipe::{self, Author, MediaKind, PlayerSpec, RateSpec, Recipe},
};
use std::{
    env, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Command, ExitCode},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn new(args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let (url, path) = match args {
        [url] => (*url, None),
        [url, "--out", path] => (*url, Some(*path)),
        _ => return Err("Usage: mediadesk new URL [--out PATH]".into()),
    };
    let url = recipe::web_url(url)?;
    let host = url.host_str().ok_or("URL needs a hostname")?;
    let id: String = host
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let recipe = Recipe {
        schema: 1,
        id: if id.len() < 2 {
            format!("site-{id}")
        } else {
            id
        },
        label: host.into(),
        match_hosts: vec![host.into()],
        media_kind: MediaKind::Vod,
        search_url: None,
        listing_url: Some(url.to_string()),
        scroll: None,
        extract: "(() => [])()".into(),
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
        author: Author::Hand,
        verified_at: None,
        domain: None,
    };
    recipe.validate()?;
    let data = serde_json::to_string_pretty(&recipe)?;
    if let Some(path) = path {
        writeln!(fs::File::create_new(path)?, "{data}")?;
        eprintln!("Draft saved to {path}. Edit extract before live validation.");
    } else {
        println!("{data}");
    }
    Ok(())
}

fn live(
    id: &str,
    path: &str,
    query: &str,
    network: &str,
    trace: bool,
    visible: bool,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let output = Command::new(env::current_exe()?.with_file_name("mediadesk-window"))
        .env("GDK_BACKEND", "x11")
        .args([
            "recipe-live",
            id,
            path,
            query,
            network,
            if trace { "trace" } else { "" },
            if visible { "visible" } else { "" },
        ])
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    if trace {
        std::io::stderr().write_all(&output.stderr)?;
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub fn validate(args: &[&str], all: bool) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut paths = Vec::new();
    let mut query = "";
    let mut json = false;
    let mut check_live = all;
    let mut static_only = false;
    let mut install = false;
    let mut replace = false;
    let mut network = "filtered";
    let mut trace = false;
    let mut visible = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--json" => json = true,
            "--static" => static_only = true,
            "--live" => check_live = true,
            "--install" => install = true,
            "--replace" => replace = true,
            "--network" => {
                network = args
                    .next()
                    .ok_or("--network needs filtered, host-only, or direct")?;
                if !matches!(network, "filtered" | "host-only" | "direct") {
                    return Err("--network needs filtered, host-only, or direct".into());
                }
            }
            "--trace-resources" => trace = true,
            "--visible" => visible = true,
            "--query" => query = args.next().ok_or("--query needs a value")?,
            value if value.starts_with('-') => return Err(format!("Unknown option {value}").into()),
            path => paths.push(path),
        }
    }
    if static_only && check_live {
        return Err("Choose --static or --live".into());
    }
    if all && !paths.is_empty() {
        return Err("recipes test-all does not take paths".into());
    }
    if !all && paths.is_empty() {
        return Err("Provide a recipe JSON file".into());
    }
    if (network != "filtered" || trace || visible) && !check_live {
        return Err("Network diagnostics require --live".into());
    }
    if replace && !install {
        return Err("--replace requires --install and --live".into());
    }
    if install && network != "filtered" {
        return Err("--install requires the normal filtered network".into());
    }
    if install && (all || paths.len() != 1 || !check_live) {
        return Err("--install requires one recipe path and --live".into());
    }
    let mut issues = Vec::new();
    let inputs = if all {
        recipe::all(&app_dir("XDG_CONFIG_HOME", ".config")?, &mut issues)
            .into_iter()
            .map(|r| (r.id.clone(), Ok(r), "-".to_owned()))
            .collect::<Vec<_>>()
    } else {
        paths
            .into_iter()
            .map(|path| {
                (
                    path.to_owned(),
                    Recipe::load(Path::new(path)),
                    path.to_owned(),
                )
            })
            .collect()
    };
    let mut seen = std::collections::HashSet::new();
    let mut code = if issues.is_empty() { 0 } else { 3 };
    let mut reports = Vec::new();
    for (label, entry, path) in inputs {
        let checked = entry.and_then(|mut recipe| {
            if !seen.insert(recipe.id.clone()) {
                return Err(format!("Duplicate ID {}", recipe.id));
            }
            if check_live {
                let (live_path, snapshot) = if path == "-" {
                    (path.clone(), None)
                } else {
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(|e| e.to_string())?
                        .as_nanos();
                    let snap = env::temp_dir().join(format!(
                        ".mediadesk-validate-{}-{nanos}.json",
                        std::process::id()
                    ));
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&snap)
                        .map_err(|e| e.to_string())?;
                    let bytes = serde_json::to_vec(&recipe).map_err(|e| e.to_string())?;
                    file.write_all(&bytes)
                        .and_then(|_| file.sync_all())
                        .map_err(|e| e.to_string())?;
                    (snap.to_string_lossy().into_owned(), Some(snap))
                };
                let live_result = live(&recipe.id, &live_path, query, network, trace, visible)
                    .map_err(|e| e.to_string());
                if let Some(snap) = snapshot {
                    let _ = fs::remove_file(snap);
                }
                let mut report = live_result?;
                if install && report["status"] == "pass" {
                    if recipe.id == recipe::bundled().id {
                        return Err("Cannot replace a built-in recipe".into());
                    }
                    let directory = app_dir("XDG_CONFIG_HOME", ".config")
                        .map_err(|e| e.to_string())?
                        .join("recipes");
                    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
                    let target = directory.join(format!("{}.json", recipe.id));
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(|e| e.to_string())?;
                    recipe.verified_at = Some(now.as_secs() as i64);
                    let backup = if replace {
                        let existing = Recipe::load(&target)?;
                        if existing.id != recipe.id {
                            return Err("Installed recipe has a different ID".into());
                        }
                        Some(directory.join(format!(
                            "{}.previous-{}.json.bak",
                            recipe.id,
                            now.as_nanos()
                        )))
                    } else {
                        None
                    };
                    let mut data = serde_json::to_vec_pretty(&recipe).map_err(|e| e.to_string())?;
                    data.push(b'\n');
                    let temporary = directory.join(format!(
                        ".recipe-{}-{}.tmp",
                        std::process::id(),
                        now.as_nanos()
                    ));
                    let mut file = fs::File::create_new(&temporary).map_err(|e| e.to_string())?;
                    let written = file
                        .write_all(&data)
                        .and_then(|_| file.sync_all())
                        .and_then(|_| {
                            if let Some(backup) = &backup {
                                fs::hard_link(&target, backup)?;
                                fs::rename(&temporary, &target)
                            } else {
                                fs::hard_link(&temporary, &target)
                            }
                        });
                    let _ = fs::remove_file(&temporary);
                    written.map_err(|e| format!("{}: {e}", target.display()))?;
                    report["installed"] = serde_json::json!(target);
                    if let Some(backup) = backup {
                        report["backup"] = serde_json::json!(backup);
                    }
                }
                Ok(report)
            } else {
                Ok(serde_json::json!({"status":"pass"}))
            }
        });
        let report =
            checked.unwrap_or_else(|error| serde_json::json!({"status":"fail","error":error}));
        code = code.max(match report["status"].as_str() {
            Some("pass") => 0,
            Some("partial") => 2,
            _ => 3,
        });
        reports.push(serde_json::json!({"recipe": label, "result": report}));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"recipes":reports,"errors":issues}))?
        );
    } else {
        for error in issues {
            eprintln!("{error}");
        }
        for report in reports {
            println!("{} {}", report["recipe"], report["result"]);
        }
    }
    Ok(ExitCode::from(code))
}
