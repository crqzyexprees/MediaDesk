mod lists;
mod recipes_cli;
mod platform {
    pub mod preflight;
}

use platform::preflight::Report;
use std::{
    env,
    os::unix::process::CommandExt,
    process::{Command, ExitCode},
};

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["doctor"] | ["doctor", "--json"] => {
            let report = Report::probe();
            report.print(args.contains(&"--json"));
            ExitCode::from(report.code())
        }
        ["lists", "sync"] | ["lists", "sync", "--force"] => {
            match lists::sync(args.contains(&"--force")) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("Could not refresh host lists: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["recipes", "reset-domain", id] => {
            let result = (|| -> Result<bool, Box<dyn std::error::Error>> {
                let data = mediadesk::app_dir("XDG_DATA_HOME", ".local/share")?;
                if !data.join("library.db").is_file() {
                    return Ok(false);
                }
                mediadesk::storage::Library::open(&data.join("library.db"))?
                    .reset_domain_recovery(id)
            })();
            match result {
                Ok(true) => {
                    println!("Restored the recipe's original address for {id}");
                    ExitCode::SUCCESS
                }
                Ok(false) => {
                    println!("No saved domain recovery for {id}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::from(3)
                }
            }
        }
        ["recipes", "sync-domains"] | ["recipes", "sync-domains", "--force"] => {
            let result = (|| -> Result<Option<usize>, Box<dyn std::error::Error>> {
                let config = mediadesk::app_dir("XDG_CONFIG_HOME", ".config")?;
                let data = mediadesk::app_dir("XDG_DATA_HOME", ".local/share")?;
                mediadesk::domains::sync(&config, &data, args.contains(&"--force"))
            })();
            match result {
                Ok(Some(count)) => {
                    println!("Saved {count} domain entries");
                    ExitCode::SUCCESS
                }
                Ok(None) => {
                    println!("Domain directory is current or unconfigured");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::from(3)
                }
            }
        }
        ["new", rest @ ..] => match recipes_cli::new(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(3)
            }
        },
        ["validate", rest @ ..] | ["recipes", "test-all", rest @ ..] => {
            match recipes_cli::validate(rest, args[0] == "recipes") {
                Ok(code) => code,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::from(3)
                }
            }
        }
        [] | ["run"] | ["open", _] => {
            if let ["open", url] = args.as_slice() {
                if let Err(error) = mediadesk::recipe::web_url(url) {
                    eprintln!("Cannot open URL: {error}");
                    return ExitCode::from(2);
                }
            }
            let report = Report::probe();
            if report.code() != 0 {
                report.print(false);
                if report.code() == 4 {
                    return ExitCode::from(4);
                }
            }
            let exe = match env::current_exe() {
                Ok(path) => path.with_file_name("mediadesk-window"),
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let forwarded = if args.first() == Some(&"open") {
                args.as_slice()
            } else {
                &[]
            };
            let mut cmd = Command::new(exe);
            cmd.args(forwarded).env("GDK_BACKEND", "x11");
            if env::var_os("WAYLAND_DISPLAY").is_some()
                && env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
            {
                cmd.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
            let err = cmd.exec();
            eprintln!("Cannot start mediadesk-window: {err}. Build both binaries with cargo build --workspace.");
            ExitCode::FAILURE
        }
        _ => {
            eprintln!("Usage: mediadesk run | open URL | doctor [--json] | lists sync [--force] | new URL [--out PATH] | validate FILE [--static|--live] [--query TEXT] [--install [--replace]] [--json] | recipes test-all | recipes sync-domains [--force] | recipes reset-domain ID");
            ExitCode::from(2)
        }
    }
}
