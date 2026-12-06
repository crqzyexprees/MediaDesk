use gtk::{glib, prelude::*};
use std::{
    env, fs,
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;

#[derive(Debug, PartialEq, Eq)]
enum Output {
    Stdout(String),
    Stderr(String),
}

impl Output {
    fn text(&self) -> &str {
        match self {
            Self::Stdout(line) | Self::Stderr(line) => line,
        }
    }
}

pub struct Download {
    child: Child,
    progress: mpsc::Receiver<Output>,
}

impl Download {
    pub fn start(url: &str, referer: Option<&str>) -> Result<Self, Box<dyn std::error::Error>> {
        let directory = PathBuf::from(env::var_os("HOME").ok_or("Missing home directory")?)
            .join("MediaDesk/downloads");
        Self::start_in(url, referer, &directory)
    }

    fn start_in(
        url: &str,
        referer: Option<&str>,
        directory: &Path,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let url = mediadesk::recipe::web_url(url)?;
        let host = url.host_str().ok_or("Missing hostname")?;
        let host: String = host
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let directory = directory.join(host.trim_matches('.'));
        if host.trim_matches('.').is_empty() {
            return Err("Invalid download hostname".into());
        }
        fs::create_dir_all(&directory)?;
        let mut command = Command::new("yt-dlp");
        if let Some(referer) = referer {
            command
                .arg("--referer")
                .arg(mediadesk::recipe::web_url(referer)?.as_str());
        }
        command.args([
            "--ignore-config",
            "--no-playlist",
            "--restrict-filenames",
            "--newline",
            "--no-overwrites",
            "--output",
            "%(title).120B [%(id)s].%(ext)s",
            "--",
            url.as_str(),
        ]);
        Self::spawn(&mut command, &directory)
    }

    fn spawn(command: &mut Command, directory: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = command
            .current_dir(directory)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    std::io::Error::new(e.kind(), "Install yt-dlp to download media")
                } else {
                    e
                }
            })?;
        let (sender, progress) = mpsc::sync_channel(16);
        let stdout = child.stdout.take().ok_or("No download output pipe")?;
        let stderr = child.stderr.take().ok_or("No download error pipe")?;
        let errors = sender.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = sender.try_send(Output::Stdout(line));
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = errors.try_send(Output::Stderr(line));
            }
        });
        Ok(Self { child, progress })
    }

    pub fn monitor(
        self,
        status: gtk::Label,
        button: gtk::Button,
        sender: EventLoopProxy<crate::Action>,
    ) -> glib::SourceId {
        let mut task = self;
        let mut last_error: Option<String> = None;
        glib::timeout_add_local(Duration::from_millis(250), move || {
            let mut latest = None;
            for output in task.progress.try_iter() {
                if let Output::Stderr(ref line) = output {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        last_error = Some(trimmed.to_owned());
                    }
                }
                latest = Some(output);
            }
            if let Some(line) = latest {
                let message: String = line.text().chars().take(110).collect();
                status.set_text(&message);
            }
            match task.child.try_wait() {
                Ok(None) => glib::ControlFlow::Continue,
                Ok(Some(exit)) => {
                    for output in task.progress.try_iter() {
                        if let Output::Stderr(line) = output {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                last_error = Some(trimmed.to_owned());
                            }
                        }
                    }
                    let message = if exit.success() {
                        "Download complete".to_owned()
                    } else if let Some(ref err) = last_error {
                        let summary: String = err.chars().take(90).collect();
                        format!("Download failed: {summary}")
                    } else {
                        "Download failed".to_owned()
                    };
                    status.set_text(&message);
                    button.set_label("Download");
                    let _ = sender.send_event(crate::Action::DownloadFinished);
                    glib::ControlFlow::Break
                }
                Err(error) => {
                    status.set_text(&error.to_string());
                    button.set_label("Download");
                    let _ = sender.send_event(crate::Action::DownloadFinished);
                    glib::ControlFlow::Break
                }
            }
        })
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        if self.child.try_wait().is_ok_and(|status| status.is_none()) {
            // The child starts its own group, so cancellation also stops a converter it spawned.
            if let Ok(pid) = i32::try_from(self.child.id()) {
                unsafe { libc::kill(-pid, libc::SIGTERM) };
                let deadline = Instant::now() + Duration::from_millis(400);
                while Instant::now() < deadline {
                    if self.child.try_wait().is_ok_and(|status| status.is_some()) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn subprocess_reports_progress_and_is_reaped_on_cancel() {
        let directory = std::env::temp_dir();
        let mut short = Command::new("/bin/sh");
        short.args(["-c", "printf '%s\\n' 'Download progress: 100%'"]);
        let mut finished = Download::spawn(&mut short, &directory).unwrap();
        assert_eq!(
            finished
                .progress
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .text(),
            "Download progress: 100%"
        );
        assert!(finished.child.wait().unwrap().success());

        let mut failing = Command::new("/bin/sh");
        failing.args(["-c", "printf '%s\\n' 'ERROR: Unsupported URL' >&2; exit 1"]);
        let mut failed = Download::spawn(&mut failing, &directory).unwrap();
        assert_eq!(
            failed
                .progress
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            Output::Stderr("ERROR: Unsupported URL".into())
        );
        assert!(!failed.child.wait().unwrap().success());

        let mut slow = Command::new("/bin/sh");
        slow.args(["-c", "printf '%s\\n' 'Started'; exec sleep 60"]);
        let still_running = Download::spawn(&mut slow, &directory).unwrap();
        assert_eq!(
            still_running
                .progress
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .text(),
            "Started"
        );
        let pid = i32::try_from(still_running.child.id()).unwrap();
        let canceled = Instant::now();
        drop(still_running);
        assert!(canceled.elapsed() < Duration::from_secs(2));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    #[test]
    fn unavailable_downloader_explains_missing_dependency() {
        let mut missing = Command::new("/nonexistent/mediadesk-test-yt-dlp");
        let error = Download::spawn(&mut missing, &std::env::temp_dir())
            .err()
            .unwrap();
        assert!(error.to_string().contains("Install yt-dlp"));
    }

    #[test]
    #[ignore = "live Internet Archive test, requires a fresh MEDIADESK_TEST_DOWNLOAD_DIRECTORY"]
    fn live_archive_download() {
        const URL: &str = "https://archive.org/download/ElephantsDream/ed_1024_512kb.mp4";
        let folder = PathBuf::from(env::var_os("MEDIADESK_TEST_DOWNLOAD_DIRECTORY").unwrap());
        let mut task = Download::start_in(URL, None, &folder).unwrap();
        let start = Instant::now();
        let mut reported_progress = false;
        loop {
            for line in task.progress.try_iter() {
                let text = line.text();
                reported_progress |= text.starts_with("[download]") && text.contains('%');
                eprintln!("{text}");
            }
            if let Some(status) = task.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                reported_progress |= task
                    .progress
                    .try_iter()
                    .any(|line| line.text().starts_with("[download]") && line.text().contains('%'));
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(110),
                "Download timed out"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(reported_progress, "yt-dlp did not report progress");
        assert!(
            fs::read_dir(folder.join("archive.org"))
                .unwrap()
                .any(|file| {
                    let file = file.unwrap();
                    file.path().extension().is_some_and(|ext| ext == "mp4")
                        && file.metadata().unwrap().len() == 47_065_346
                }),
            "The expected MP4 did not download completely"
        );
    }
}
