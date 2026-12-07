//! Launches scrcpy as a child process and collects its output.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Path to the scrcpy binary. Honors the `SCRCPY` environment variable.
pub fn scrcpy_bin() -> String {
    std::env::var("SCRCPY").unwrap_or_else(|_| "scrcpy".to_string())
}

/// Returns the first line of `scrcpy --version`, or an error if scrcpy is missing.
pub fn version() -> Result<String, String> {
    let out = Command::new(scrcpy_bin())
        .arg("--version")
        .output()
        .map_err(|e| format!("could not run scrcpy: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or("scrcpy").trim().to_string())
}

/// Parses the major version out of `scrcpy 2.4 <https://...>`.
pub fn major_version(version_line: &str) -> Option<u32> {
    version_line
        .split_whitespace()
        .nth(1)?
        .split('.')
        .next()?
        .parse()
        .ok()
}

#[derive(Clone, Debug)]
pub struct Options {
    pub audio: bool,
    /// scrcpy older than 2.0 has no audio and rejects `--no-audio`.
    pub supports_audio: bool,
    pub turn_screen_off: bool,
    pub stay_awake: bool,
    /// 0 means no limit.
    pub max_size: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            audio: true,
            supports_audio: true,
            turn_screen_off: false,
            stay_awake: true,
            max_size: 0,
        }
    }
}

impl Options {
    pub fn args(&self, serial: &str, title: &str) -> Vec<String> {
        let mut args = vec![
            "--serial".to_string(),
            serial.to_string(),
            "--window-title".to_string(),
            title.to_string(),
        ];
        if self.supports_audio && !self.audio {
            args.push("--no-audio".into());
        }
        if self.turn_screen_off {
            args.push("--turn-screen-off".into());
        }
        if self.stay_awake {
            args.push("--stay-awake".into());
        }
        if self.max_size > 0 {
            args.push(format!("--max-size={}", self.max_size));
        }
        args
    }
}

/// A running scrcpy window.
pub struct Session {
    pub serial: String,
    child: Child,
    pub log: Arc<Mutex<Vec<String>>>,
}

impl Session {
    pub fn start(serial: &str, title: &str, opts: &Options) -> Result<Self, String> {
        let mut child = Command::new(scrcpy_bin())
            .args(opts.args(serial, title))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start scrcpy: {e}"))?;
        let log = Arc::new(Mutex::new(Vec::new()));
        if let Some(out) = child.stdout.take() {
            pipe_lines(out, log.clone());
        }
        if let Some(err) = child.stderr.take() {
            pipe_lines(err, log.clone());
        }
        Ok(Self {
            serial: serial.to_string(),
            child,
            log,
        })
    }

    /// Returns `Some(description)` once scrcpy has exited.
    pub fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) if status.success() => Some("scrcpy closed.".into()),
            Ok(Some(status)) => Some(format!("scrcpy stopped ({status}). See the log below.")),
            Ok(None) => None,
            Err(e) => Some(format!("lost track of scrcpy: {e}")),
        }
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.stop();
        }
    }
}

fn pipe_lines<R: Read + Send + 'static>(reader: R, log: Arc<Mutex<Vec<String>>>) {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            let mut log = log.lock().unwrap();
            log.push(line);
            // Keep memory bounded on long sessions.
            if log.len() > 500 {
                log.drain(..100);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_args() {
        let opts = Options {
            audio: false,
            supports_audio: true,
            turn_screen_off: true,
            stay_awake: false,
            max_size: 1024,
        };
        let args = opts.args("abc", "Phone");
        assert_eq!(
            args,
            [
                "--serial",
                "abc",
                "--window-title",
                "Phone",
                "--no-audio",
                "--turn-screen-off",
                "--max-size=1024"
            ]
        );
    }

    #[test]
    fn parses_version() {
        assert_eq!(
            major_version("scrcpy 1.25 <https://github.com/Genymobile/scrcpy>"),
            Some(1)
        );
        assert_eq!(
            major_version("scrcpy 3.3.1 <https://github.com/Genymobile/scrcpy>"),
            Some(3)
        );
        assert_eq!(major_version("scrcpy"), None);
    }
}
