use libloading::Library;
use serde::Serialize;
use std::{
    env, fs,
    process::{Command, Stdio},
    sync::OnceLock,
};

// Keep these runtimes loaded for the life of the process. Their initializers
// can start background threads that still need code from dependent libraries.
static WEBKIT_RUNTIME: OnceLock<Option<Library>> = OnceLock::new();
static GTK_RUNTIME: OnceLock<Option<Library>> = OnceLock::new();

#[derive(Serialize)]
struct Check {
    name: &'static str,
    status: &'static str,
    detail: String,
}

#[derive(Serialize)]
pub struct Report {
    webkit_abi: &'static str,
    checks: Vec<Check>,
    install_hint: &'static str,
}

fn check(name: &'static str, status: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        status,
        detail: detail.into(),
    }
}

fn webkit_version() -> Option<(u32, u32, u32)> {
    // These no-argument version queries have the same C signature across the 4.1 ABI.
    unsafe {
        let lib = WEBKIT_RUNTIME
            .get_or_init(|| Library::new("libwebkit2gtk-4.1.so.0").ok())
            .as_ref()?;
        let version = |symbol: &[u8]| {
            lib.get::<unsafe extern "C" fn() -> u32>(symbol)
                .ok()
                .map(|f| f())
        };
        Some((
            version(b"webkit_get_major_version\0")?,
            version(b"webkit_get_minor_version\0")?,
            version(b"webkit_get_micro_version\0")?,
        ))
    }
}

fn gtk_available() -> bool {
    GTK_RUNTIME
        .get_or_init(|| unsafe { Library::new("libgtk-3.so.0").ok() })
        .is_some()
}

fn webkit(version: Option<(u32, u32, u32)>) -> Check {
    match version {
        Some((a, b, c)) => check(
            "webkit",
            if (a, b) >= (2, 40) { "ok" } else { "error" },
            format!("WebKitGTK 4.1 {a}.{b}.{c} (requires 2.40+)"),
        ),
        None => check("webkit", "error", "Missing WebKitGTK 4.1 runtime"),
    }
}

fn available(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

impl Report {
    pub fn probe() -> Self {
        let missing: Vec<_> = ["hlsdemux", "qtdemux", "libav"]
            .into_iter()
            .filter(|component| !available("gst-inspect-1.0", &[component]))
            .collect();
        let display = env::var("DISPLAY").unwrap_or_default();
        let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let distro = os
            .lines()
            .find_map(|l| l.strip_prefix("ID="))
            .unwrap_or("")
            .trim_matches('"');
        Self {
            webkit_abi: "webkit2gtk-4.1",
            install_hint: match distro {
                "fedora" => "sudo dnf install webkit2gtk4.1 gtk3 gstreamer1 gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-libav bubblewrap",
                "arch" => "sudo pacman -S webkit2gtk-4.1 gtk3 gstreamer gst-plugins-good gst-plugins-bad gst-libav bubblewrap",
                _ => "sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev gstreamer1.0-tools gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav bubblewrap",
            },
            checks: vec![
                webkit(webkit_version()),
                check("gtk", if gtk_available() {"ok"} else {"error"}, "GTK 3 runtime"),
                if missing.is_empty() {check("gstreamer","ok","HLS, MP4 and libav plugins available")}
                    else {check("gstreamer","error",format!("gst-inspect-1.0 could not find {}",missing.join(", ")))},
                if available("bwrap",&["--version"]) {check("bubblewrap","ok","bubblewrap available")}
                    else {check("bubblewrap","warning","Missing bubblewrap. Install before browsing.")},
                if display.is_empty() {check("display","error","Start an X11 or XWayland session (DISPLAY is unset)")}
                    else {check("display","ok",format!("DISPLAY={display}, window process will use x11"))},
            ],
        }
    }
    pub fn code(&self) -> u8 {
        if self.checks.iter().any(|c| c.status == "error") {
            4
        } else if self.checks.iter().any(|c| c.status == "warning") {
            1
        } else {
            0
        }
    }
    pub fn print(&self, json: bool) {
        if json {
            println!("{}", serde_json::to_string_pretty(self).unwrap());
        } else {
            for c in &self.checks {
                println!("{:8} {:12} {}", c.status, c.name, c.detail);
            }
            if self.code() != 0 {
                println!("Package help: {}", self.install_hint);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webkit_minimum() {
        assert_eq!(webkit(None).status, "error");
        assert_eq!(webkit(Some((2, 39, 99))).status, "error");
        assert_eq!(webkit(Some((2, 40, 0))).status, "ok");
    }
}
