//! Checking GitHub for a newer Scrcpy Desk, and installing it.
//!
//! [`check`] asks the public GitHub releases API for the latest release and
//! compares its tag with the running version. If it is newer, the asset that
//! matches how *this* copy was installed is picked:
//!
//! - AppImage: the new AppImage is downloaded beside the old one and renamed
//!   over it, so the file (and any launcher pointing at it) keeps its path.
//! - Tarball (`install.sh`, usually `~/.local/bin`): the new tarball is
//!   unpacked and its binary renamed over the running one.
//! - `.deb` (`/usr/bin`): the new `.deb` is installed with `apt-get` through
//!   `pkexec`, which shows the desktop's password prompt, so dpkg keeps
//!   knowing what is on disk.
//!
//! Every download is checked against the SHA-256 digest GitHub publishes for
//! the asset before anything is replaced. Nothing here touches the network
//! until the user presses "Check for updates".

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

const API: &str = "https://api.github.com/repos/JRufer/Scrcpy-Desk/releases";
pub const RELEASES_PAGE: &str = "https://github.com/JRufer/Scrcpy-Desk/releases/latest";
const NAME: &str = "scrcpy-desk";

/// The version this binary was built as. Release builds have it stamped in
/// by `packaging/build-release.sh`.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>`, as GitHub reports it.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// How this copy of Scrcpy Desk was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// An AppImage at this path.
    AppImage(PathBuf),
    /// Our `.deb`, which owns this binary (normally `/usr/bin/scrcpy-desk`).
    Deb(PathBuf),
    /// A loose binary, e.g. from the tarball's `install.sh`.
    Tarball(PathBuf),
    /// A `cargo build`/`cargo run` binary.
    Dev,
    /// Something we should not touch, with the reason.
    Other(String),
}

impl InstallKind {
    pub fn describe(&self) -> &'static str {
        match self {
            Self::AppImage(_) => "AppImage",
            Self::Deb(_) => ".deb package",
            Self::Tarball(_) => "tarball install",
            Self::Dev => "development build",
            Self::Other(_) => "unknown install",
        }
    }

    /// The release asset that updates this kind of install.
    fn pick<'a>(&self, assets: &'a [Asset]) -> Option<&'a Asset> {
        let suffix = match self {
            Self::AppImage(_) => "-x86_64.AppImage",
            Self::Deb(_) => "_amd64.deb",
            Self::Tarball(_) => "-linux-x86_64.tar.gz",
            Self::Dev | Self::Other(_) => return None,
        };
        assets
            .iter()
            .find(|a| a.name.starts_with(NAME) && a.name.ends_with(suffix))
    }

    fn unsupported_reason(&self) -> Option<String> {
        match self {
            Self::Dev => Some(
                "This is a development build, so there is nothing to replace. \
                 Pull and rebuild, or download a release from GitHub."
                    .into(),
            ),
            Self::Other(why) => Some(why.clone()),
            _ if std::env::consts::ARCH != "x86_64" => Some(format!(
                "Releases are only built for x86_64, and this is {}.",
                std::env::consts::ARCH
            )),
            _ => None,
        }
    }
}

/// Work out how the running binary was installed.
pub fn detect() -> InstallKind {
    // The AppImage runtime sets APPIMAGE to the image's own path.
    if let Some(path) = std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return InstallKind::AppImage(std::fs::canonicalize(&path).unwrap_or(path));
    }
    let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return InstallKind::Other("Could not find where Scrcpy Desk is running from.".into());
    };
    let owner = if exe.starts_with("/usr") || exe.starts_with("/opt") {
        dpkg_owner(&exe)
    } else {
        None
    };
    classify(&exe, owner.as_deref())
}

/// The package that owns `path`, according to dpkg.
fn dpkg_owner(path: &Path) -> Option<String> {
    let out = Command::new("dpkg-query")
        .arg("-S")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(text.split(':').next()?.trim().to_string())
}

/// [`detect`] without the environment, so it can be tested.
fn classify(exe: &Path, dpkg_owner: Option<&str>) -> InstallKind {
    let s = exe.to_string_lossy();
    if s.contains("/target/debug/") || s.contains("/target/release/") {
        return InstallKind::Dev;
    }
    if s.starts_with("/usr/") || s.starts_with("/opt/") || s.starts_with("/nix/") {
        return match dpkg_owner {
            Some(NAME) => InstallKind::Deb(exe.to_path_buf()),
            _ => InstallKind::Other(
                "Scrcpy Desk was installed by your system's package manager. \
                 Update it the same way you installed it."
                    .into(),
            ),
        };
    }
    InstallKind::Tarball(exe.to_path_buf())
}

/// A version as numbers, ignoring a leading `v` and any `-suffix`.
fn parse_version(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches('v');
    let v = v.split(['-', '+']).next()?;
    v.split('.').map(|p| p.parse().ok()).collect()
}

fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// A newer release, ready to show and install.
#[derive(Debug, Clone)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub release_url: String,
    pub kind: InstallKind,
    pub asset: Option<Asset>,
    /// Why "Update and restart" can't be offered, when it can't.
    pub unsupported: Option<String>,
}

pub enum CheckResult {
    UpToDate,
    Available(Box<Update>),
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("Scrcpy-Desk/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

fn get_json<T: serde::de::DeserializeOwned>(agent: &ureq::Agent, url: &str) -> Result<T, String> {
    let mut resp = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(403 | 429) => {
                "GitHub is limiting update checks from this network. Try again later.".to_string()
            }
            e => format!("Could not reach GitHub: {e}"),
        })?;
    resp.body_mut()
        .with_config()
        .limit(10 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("Could not read GitHub's reply: {e}"))
        .and_then(|body| {
            serde_json::from_str(&body).map_err(|e| format!("GitHub sent an unexpected reply: {e}"))
        })
}

/// Ask GitHub whether there is anything newer than the running version.
pub fn check() -> Result<CheckResult, String> {
    let agent = agent();
    let latest: Release = get_json(&agent, &format!("{API}/latest"))?;
    // Best effort: notes for every release since ours, not just the latest.
    let all: Vec<Release> = get_json(&agent, &format!("{API}?per_page=30")).unwrap_or_default();
    Ok(evaluate(&latest, &all, CURRENT, detect()))
}

/// The decision half of [`check`], with the network and the machine passed in.
fn evaluate(latest: &Release, all: &[Release], current: &str, kind: InstallKind) -> CheckResult {
    if latest.draft || latest.prerelease || !is_newer(&latest.tag_name, current) {
        return CheckResult::UpToDate;
    }
    let asset = kind.pick(&latest.assets).cloned();
    let unsupported = kind.unsupported_reason().or_else(|| {
        asset.is_none().then(|| {
            format!(
                "Release {} has no {} download yet. It may still be uploading.",
                latest.tag_name,
                kind.describe()
            )
        })
    });
    let mut between: Vec<&Release> = all
        .iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter(|r| is_newer(&r.tag_name, current) && !is_newer(&r.tag_name, &latest.tag_name))
        .collect();
    if between.is_empty() {
        between.push(latest);
    }
    between.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.tag_name)));
    let notes = between
        .iter()
        .map(|r| {
            let body = summarize_notes(r.body.as_deref().unwrap_or_default());
            if body.is_empty() {
                r.tag_name.clone()
            } else {
                format!("{}\n{body}", r.tag_name)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    CheckResult::Available(Box::new(Update {
        version: latest.tag_name.trim_start_matches('v').to_string(),
        notes,
        release_url: if latest.html_url.is_empty() {
            RELEASES_PAGE.into()
        } else {
            latest.html_url.clone()
        },
        kind,
        asset,
        unsupported,
    }))
}

/// Keep the list of changes from GitHub's generated notes and drop the
/// download instructions, changelog link and "by @user in <url>" tails.
fn summarize_notes(body: &str) -> String {
    body.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .filter(|l| !l.starts_with("Download the ") && !l.starts_with("**Full Changelog**"))
        .filter(|l| !l.starts_with("## ") && !l.contains("made their first contribution"))
        .map(|l| match l.find(" by @") {
            Some(i) if l.starts_with("* ") => format!("- {}", &l[2..i]),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Bytes downloaded so far, shared with the UI.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| self.done.load(Ordering::Relaxed) as f32 / total as f32)
    }
}

/// Download and install `update`, returning the path to start afterwards.
pub fn install(update: &Update, progress: Arc<Progress>) -> Result<PathBuf, String> {
    if let Some(why) = &update.unsupported {
        return Err(why.clone());
    }
    let asset = update
        .asset
        .as_ref()
        .ok_or("There is nothing to download.")?;
    progress.total.store(asset.size, Ordering::Relaxed);
    let agent = agent();
    match &update.kind {
        InstallKind::AppImage(target) => {
            let staged = staging_path(target)?;
            let result = download(&agent, asset, &staged, &progress)
                .and_then(|()| replace_executable(&staged, target));
            let _ = std::fs::remove_file(&staged);
            result.map(|()| target.clone())
        }
        InstallKind::Tarball(target) => {
            let staged = staging_path(target)?;
            let dir = TempDir::new()?;
            let archive = dir.0.join(&asset.name);
            let result = download(&agent, asset, &archive, &progress)
                .and_then(|()| extract_binary(&archive, &dir.0))
                .and_then(|bin| {
                    std::fs::copy(&bin, &staged)
                        .map_err(|e| format!("Could not write {}: {e}", staged.display()))?;
                    replace_executable(&staged, target)
                });
            let _ = std::fs::remove_file(&staged);
            result.map(|()| target.clone())
        }
        InstallKind::Deb(target) => {
            let dir = TempDir::new()?;
            let deb = dir.0.join(&asset.name);
            download(&agent, asset, &deb, &progress)?;
            install_deb(&deb)?;
            Ok(target.clone())
        }
        InstallKind::Dev | InstallKind::Other(_) => Err("This install can't update itself.".into()),
    }
}

/// A hidden file beside `target`, so the final rename is atomic. Fails early,
/// before any download, if that directory isn't writable.
fn staging_path(target: &Path) -> Result<PathBuf, String> {
    let dir = target.parent().ok_or("The app has no parent directory.")?;
    let staged = dir.join(format!(".{NAME}-update-{}", std::process::id()));
    std::fs::File::create(&staged).map_err(|e| {
        format!(
            "Scrcpy Desk can't write to {} ({e}). Move it somewhere you own, \
             or download the new version by hand.",
            dir.display()
        )
    })?;
    Ok(staged)
}

/// Stream `asset` to `dest`, checking its SHA-256 against GitHub's digest.
fn download(
    agent: &ureq::Agent,
    asset: &Asset,
    dest: &Path,
    progress: &Progress,
) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Download failed: {e}");
    let mut resp = agent
        .get(&asset.browser_download_url)
        .call()
        .map_err(|e| fail(&e))?;
    let mut reader = resp.body_mut().with_config().limit(u64::MAX).reader();
    let mut file = std::fs::File::create(dest).map_err(|e| fail(&e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| fail(&e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| fail(&e))?;
        done += n as u64;
        progress.done.store(done, Ordering::Relaxed);
    }
    file.sync_all().map_err(|e| fail(&e))?;
    if asset.size > 0 && done != asset.size {
        return Err(format!(
            "Download was cut short ({done} of {} bytes). Try again.",
            asset.size
        ));
    }
    if let Some(expected) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    {
        let actual = hex(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "The download of {} doesn't match its published checksum, so it was not installed.",
                asset.name
            ));
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Make `staged` executable and rename it over `target`. The running process
/// keeps its own copy open, so replacing the file under it is safe.
fn replace_executable(staged: &Path, target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Could not make the new version executable: {e}"))?;
    std::fs::rename(staged, target)
        .map_err(|e| format!("Could not replace {} ({e}).", target.display()))
}

/// Unpack a release tarball into `dir` and return its `scrcpy-desk` binary.
fn extract_binary(archive: &Path, dir: &Path) -> Result<PathBuf, String> {
    let out = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dir)
        .output()
        .map_err(|e| format!("Could not run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Could not unpack the download: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path().join(NAME))
        .find(|p| p.is_file())
        .ok_or_else(|| "The download doesn't contain the scrcpy-desk program.".into())
}

/// Install a `.deb` as root. `pkexec` shows the desktop's own password prompt.
fn install_deb(deb: &Path) -> Result<(), String> {
    let manual = format!(
        "You can install it yourself with: sudo apt install {}",
        deb.display()
    );
    if which("pkexec").is_none() {
        return Err(format!(
            "pkexec isn't available to ask for your password. {manual}"
        ));
    }
    // apt resolves any new dependencies; plain dpkg is the fallback.
    let mut cmd = Command::new("pkexec");
    match which("apt-get") {
        Some(apt) => cmd
            .arg(apt)
            .args(["install", "-y", "--no-install-recommends"])
            .arg(deb),
        None => cmd.arg("/usr/bin/dpkg").arg("-i").arg(deb),
    };
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run pkexec: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(()),
        // pkexec: the password prompt was dismissed or authorization refused.
        Some(126 | 127) => Err("The update was cancelled at the password prompt.".into()),
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            Err(format!("Installing the package failed: {last}. {manual}"))
        }
    }
}

fn which(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
}

/// A temporary directory removed on drop. World-readable, so apt's sandbox
/// user can read a `.deb` in it.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("{NAME}-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Start `path` once this process has exited, then the caller closes the app.
pub fn relaunch_after_exit(path: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    // Wait (up to 30 s) for this process to go, so the new one doesn't race
    // it for the tray icon, then start the new version.
    let script = r#"pid="$1"; shift; i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i+1)); done
exec "$@""#;
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(script)
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(path)
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Updated, but could not restart: {e}. Start Scrcpy Desk again."))
}

/// Open a web page in the user's browser.
pub fn open_url(url: &str) {
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            browser_download_url: format!("https://example.invalid/{name}"),
            size: 10,
            digest: None,
        }
    }

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            body: Some(format!(
                "Download the `.AppImage` to run without installing.\n\n## What's Changed\n\
                 * Change in {tag} by @JRufer in https://github.com/x/y/pull/1\n\n\n\
                 **Full Changelog**: https://github.com/x/y/compare/a...b"
            )),
            html_url: format!("https://github.com/JRufer/Scrcpy-Desk/releases/tag/{tag}"),
            draft: false,
            prerelease: false,
            assets: vec![
                asset(&format!("scrcpy-desk-{}-linux-x86_64.tar.gz", &tag[1..])),
                asset(&format!("scrcpy-desk-{}-x86_64.AppImage", &tag[1..])),
                asset(&format!("scrcpy-desk_{}_amd64.deb", &tag[1..])),
                asset("SHA256SUMS"),
            ],
        }
    }

    fn available(r: CheckResult) -> Update {
        match r {
            CheckResult::Available(u) => *u,
            CheckResult::UpToDate => panic!("expected an update"),
        }
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer("v0.1.12", "0.1.9"));
        assert!(is_newer("v0.2.0", "0.1.99"));
        assert!(!is_newer("v0.1.9", "0.1.9"));
        assert!(!is_newer("v0.1.8", "0.1.9"));
        assert!(is_newer("v0.1.10", "0.1.9-pr4"));
        assert!(!is_newer("garbage", "0.1.9"));
    }

    #[test]
    fn each_install_kind_gets_its_own_asset() {
        let rel = release("v0.1.12");
        let pick = |k: InstallKind| {
            available(evaluate(&rel, &[], "0.1.9", k))
                .asset
                .unwrap()
                .name
        };
        assert_eq!(
            pick(InstallKind::AppImage("/a".into())),
            "scrcpy-desk-0.1.12-x86_64.AppImage"
        );
        assert_eq!(
            pick(InstallKind::Deb("/usr/bin/scrcpy-desk".into())),
            "scrcpy-desk_0.1.12_amd64.deb"
        );
        assert_eq!(
            pick(InstallKind::Tarball("/b".into())),
            "scrcpy-desk-0.1.12-linux-x86_64.tar.gz"
        );
    }

    #[test]
    fn same_or_older_is_up_to_date() {
        let k = || InstallKind::AppImage("/a".into());
        assert!(matches!(
            evaluate(&release("v0.1.9"), &[], "0.1.9", k()),
            CheckResult::UpToDate
        ));
        assert!(matches!(
            evaluate(&release("v0.1.8"), &[], "0.1.9", k()),
            CheckResult::UpToDate
        ));
    }

    #[test]
    fn dev_builds_and_missing_assets_are_reported_not_installed() {
        let u = available(evaluate(
            &release("v0.1.12"),
            &[],
            "0.1.0",
            InstallKind::Dev,
        ));
        assert!(u.unsupported.unwrap().contains("development build"));
        let mut rel = release("v0.1.12");
        rel.assets.retain(|a| !a.name.ends_with(".deb"));
        let u = available(evaluate(
            &rel,
            &[],
            "0.1.9",
            InstallKind::Deb("/usr/bin/x".into()),
        ));
        assert!(u.unsupported.unwrap().contains("still be uploading"));
    }

    #[test]
    fn notes_cover_every_release_since_ours() {
        let all = [release("v0.1.12"), release("v0.1.10"), release("v0.1.9")];
        let u = available(evaluate(
            &all[0],
            &all,
            "0.1.9",
            InstallKind::Tarball("/b".into()),
        ));
        assert_eq!(
            u.notes,
            "v0.1.12\n- Change in v0.1.12\n\nv0.1.10\n- Change in v0.1.10"
        );
        assert_eq!(u.version, "0.1.12");
    }

    #[test]
    fn install_kind_follows_the_binary_location() {
        let c = |p: &str, o: Option<&str>| classify(Path::new(p), o);
        assert_eq!(
            c("/home/u/src/scrcpy-desk/target/debug/scrcpy-desk", None),
            InstallKind::Dev
        );
        assert_eq!(
            c("/usr/bin/scrcpy-desk", Some("scrcpy-desk")),
            InstallKind::Deb("/usr/bin/scrcpy-desk".into())
        );
        assert!(matches!(
            c("/usr/bin/scrcpy-desk", None),
            InstallKind::Other(_)
        ));
        assert_eq!(
            c("/home/u/.local/bin/scrcpy-desk", None),
            InstallKind::Tarball("/home/u/.local/bin/scrcpy-desk".into())
        );
    }

    #[test]
    fn a_tampered_download_is_rejected() {
        // Serve a file over a local socket and check the digest gate.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut s = stream.unwrap();
                let mut req = [0u8; 1024];
                let _ = s.read(&mut req);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                );
            }
        });
        let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
        let dir = TempDir::new().unwrap();
        let dest = dir.0.join("f");
        let mut a = Asset {
            name: "f".into(),
            browser_download_url: format!("http://127.0.0.1:{port}/f"),
            size: 5,
            digest: Some(
                "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
            ),
        };
        download(&agent, &a, &dest, &Progress::default()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        a.digest = Some("sha256:00".into());
        assert!(download(&agent, &a, &dest, &Progress::default())
            .unwrap_err()
            .contains("checksum"));
    }
}

/// Downloads real releases from GitHub: `cargo test -- --ignored live`.
#[cfg(test)]
mod live {
    use super::*;

    fn fetch() -> (Release, Vec<Release>) {
        let agent = agent();
        let latest = get_json(&agent, &format!("{API}/latest")).unwrap();
        let all = get_json(&agent, &format!("{API}?per_page=30")).unwrap();
        (latest, all)
    }

    fn update_in_place(kind: impl Fn(PathBuf) -> InstallKind, file: &str) {
        let (latest, all) = fetch();
        let dir = std::env::temp_dir().join(format!("scrcpy-desk-live-{file}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join(file);
        std::fs::write(&target, b"old").unwrap();
        let u = available(evaluate(&latest, &all, "0.0.1", kind(target.clone())));
        println!("{} notes:\n{}", u.version, u.notes);
        let progress = Arc::new(Progress::default());
        assert_eq!(install(&u, progress.clone()).unwrap(), target);
        let len = std::fs::metadata(&target).unwrap().len();
        assert!(len > 1_000_000, "{len}");
        assert_eq!(progress.fraction(), Some(1.0));
        // Only the target is left behind: no staging files.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    fn available(r: CheckResult) -> Update {
        match r {
            CheckResult::Available(u) => *u,
            CheckResult::UpToDate => panic!("expected an update"),
        }
    }

    #[test]
    #[ignore]
    fn live_appimage_update() {
        update_in_place(InstallKind::AppImage, "scrcpy-desk-0.0.1-x86_64.AppImage");
    }

    #[test]
    #[ignore]
    fn live_tarball_update() {
        update_in_place(InstallKind::Tarball, "scrcpy-desk");
    }
}
