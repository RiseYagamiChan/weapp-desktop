//! Self-update from We-App's own GitHub releases.
//!
//! The upstream updater verified downloads against the upstream
//! publisher's signing key, which We-App releases can never carry, so
//! in-app update could never actually install. This updater is
//! deliberately simple: it reads the latest release of
//! RiseYagamiChan/weapp-desktop, downloads its `We-App.exe` asset
//! (published by the Windows build workflow), and a small helper
//! swaps the executable after We-App exits and starts the new one.
//! No manual download, no re-extract.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

/// How often the app asks GitHub whether a newer release exists.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

const REPO: &str = "RiseYagamiChan/weapp-desktop";
const ASSET: &str = "We-App.exe";

/// What `main` gets after the update flags are taken off the command
/// line, before anything else runs.
pub struct Launch {
    pub arguments: Vec<std::ffi::OsString>,
    pub receipt: Option<Receipt>,
    pub error: Option<String>,
}

/// Proof the new version started; acknowledging it is a no-op here
/// (the swap helper needs no answer), kept for the caller's shape.
pub struct Receipt;

impl Receipt {
    pub fn acknowledge(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Handles `--apply-update <job>` (an older helper asking this copy to
/// finish an install: nothing to do, the swap already happened, so
/// exit cleanly), and strips `--update-receipt` / `--update-error`.
pub fn intercept() -> Launch {
    let mut arguments = Vec::new();
    let mut receipt = None;
    let mut error = None;
    let mut args = std::env::args_os();
    if let Some(program) = args.next() {
        arguments.push(program);
    }
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--apply-update") => {
                let job = args.next();
                match job {
                    Some(job) if std::path::Path::new(&job).exists() => {
                        std::process::exit(0);
                    }
                    _ => {
                        eprintln!("We-App: the update job could not be read.");
                        std::process::exit(1);
                    }
                }
            }
            Some("--update-receipt") => {
                let _ = args.next();
                receipt = Some(Receipt);
            }
            Some("--update-error") => {
                error = args
                    .next()
                    .map(|message| message.to_string_lossy().into_owned());
            }
            _ => arguments.push(arg),
        }
    }
    Launch {
        arguments,
        receipt,
        error,
    }
}

/// A newer release on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub published_at: Option<String>,
    /// This release's own "Yang baru" lines, parsed from its GitHub
    /// release notes, so the popup never shows an older release's list.
    pub notes: Vec<String>,
}

/// Bullet lines from a release body: the notes of THIS release only.
///
/// When the body carries a "Yang baru" heading (the shape
/// `RELEASE_NOTES.md` is published in), only that section's bullets
/// count, so download links or other lists the release page adds
/// below it never leak into the popup. A body with no such heading
/// keeps the old reading — every bullet — and a body with no bullets
/// at all (the generic "Update We-App…" placeholder) yields none,
/// which is what sends the popup to its bundled fallback.
pub fn notes_from_body(body: &str) -> Vec<String> {
    let bullet = |line: &str| {
        let line = line.trim();
        line.strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("• "))
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
    };
    let heading = |line: &str| {
        let line = line.trim().trim_start_matches('#').trim();
        line.to_lowercase().starts_with("yang baru")
    };
    let mut lines = body.lines();
    let section: Vec<&str> = if body.lines().any(heading) {
        lines
            .by_ref()
            .skip_while(|line| !heading(line))
            .skip(1)
            .take_while(|line| !line.trim_start().starts_with('#'))
            .collect()
    } else {
        lines.collect()
    };
    section.into_iter().filter_map(bullet).take(20).collect()
}

/// Where an update comes from. Only GitHub exists; the type stays so
/// callers keep naming their source explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source;

impl Source {
    pub fn github() -> Self {
        Source
    }

    pub fn is_github(&self) -> bool {
        true
    }
}

/// How this copy of We-App was installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Portable,
}

/// The running executable an update would replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub executable: PathBuf,
    pub kind: Kind,
}

/// Why this installation cannot update itself.
#[derive(Clone, Debug)]
pub struct Unsupported(pub String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unsupported {}

/// A downloaded update, ready to swap in on restart.
#[derive(Clone, Debug)]
pub struct Prepared {
    installation: Installation,
    #[allow(dead_code)]
    version: String,
    downloaded: PathBuf,
}

impl Prepared {
    /// A stand-in for the demo tour; never installed.
    pub fn sample(installation: Installation, version: &str) -> Self {
        Prepared {
            installation,
            version: version.to_owned(),
            downloaded: PathBuf::new(),
        }
    }
}

/// The update popup's download state.
#[derive(Clone, Debug, Default)]
pub enum DownloadState {
    #[default]
    Idle,
    Downloading {
        received: u64,
        total: u64,
    },
    Ready(Box<Prepared>),
    Installing,
    Failed(String),
}

/// The updater: a proxy-aware HTTP client plus its source.
pub struct Updater {
    client: reqwest::blocking::Client,
    source: Source,
}

pub fn updater() -> anyhow::Result<Updater> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(concat!("We-App/", env!("CARGO_PKG_VERSION")));
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    Ok(Updater {
        client: builder.build()?,
        source: Source::github(),
    })
}

/// Parses `1.2.3` (an optional leading `v` and any `-suffix` ignored)
/// into comparable numbers.
fn version_numbers(version: &str) -> Option<Vec<u64>> {
    let core = version.trim().trim_start_matches('v');
    let core = core.split('-').next()?;
    let numbers: Option<Vec<u64>> = core.split('.').map(|part| part.parse().ok()).collect();
    numbers.filter(|numbers| !numbers.is_empty())
}

fn is_newer(candidate: &str, current: &str) -> bool {
    match (version_numbers(candidate), version_numbers(current)) {
        (Some(candidate), Some(current)) => {
            let width = candidate.len().max(current.len());
            for at in 0..width {
                let left = candidate.get(at).copied().unwrap_or(0);
                let right = current.get(at).copied().unwrap_or(0);
                if left != right {
                    return left > right;
                }
            }
            false
        }
        _ => false,
    }
}

impl Updater {
    pub fn source(&self) -> Source {
        self.source
    }

    pub fn with_source(mut self, source: Source) -> Self {
        self.source = source;
        self
    }

    /// The running executable, when it can replace itself. A copy in a
    /// folder the user cannot write to cannot, and says so instead of
    /// failing halfway through an install.
    pub fn installation(&self) -> Result<Installation, Unsupported> {
        // The release asset this updater installs is the Windows
        // `We-App.exe`. On Linux and macOS there is no asset it may
        // swap in — downloading the exe over a native binary would
        // break the installation — so those copies only get the
        // popup's "Download from GitHub" link, never a download.
        #[cfg(not(windows))]
        {
            return Err(Unsupported(
                "Automatic update is only available on Windows for now. Download the new version from GitHub.".into(),
            ));
        }
        #[cfg(windows)]
        {
            let executable = std::env::current_exe()
                .map_err(|error| Unsupported(format!("We-App cannot find itself: {error}")))?;
            let folder = executable
                .parent()
                .ok_or_else(|| Unsupported("We-App cannot find its folder.".into()))?;
            let probe = folder.join(".weapp-update-probe");
            match std::fs::write(&probe, b"") {
                Ok(()) => {
                    let _ = std::fs::remove_file(&probe);
                    Ok(Installation {
                        executable,
                        kind: Kind::Portable,
                    })
                }
                Err(_) => Err(Unsupported(
                    "We-App cannot update itself in this folder. Move it somewhere you can write to, or download the new version from GitHub.".into(),
                )),
            }
        }
    }

    /// The latest release, when it is newer than this build and carries
    /// the Windows executable. A release without the asset is not an
    /// update the app can install, so it is not offered.
    pub fn check(&self) -> anyhow::Result<Option<Release>> {
        let Some(release) = self.latest_release()? else {
            return Ok(None);
        };
        if !is_newer(&release.version, env!("CARGO_PKG_VERSION")) {
            return Ok(None);
        }
        Ok(Some(release))
    }

    fn latest_release(&self) -> anyhow::Result<Option<Release>> {
        let body = self
            .client
            .get(format!(
                "https://api.github.com/repos/{REPO}/releases/latest"
            ))
            .header("Accept", "application/vnd.github+json")
            .send()?
            .error_for_status()?
            .text()?;
        let body: serde_json::Value = serde_json::from_str(&body)?;
        let tag = body["tag_name"].as_str().unwrap_or_default();
        let version = tag.trim_start_matches('v').to_owned();
        let has_asset = body["assets"]
            .as_array()
            .is_some_and(|assets| assets.iter().any(|asset| asset["name"] == ASSET));
        if version.is_empty() || !has_asset {
            return Ok(None);
        }
        Ok(Some(Release {
            version,
            url: body["html_url"]
                .as_str()
                .unwrap_or("https://github.com/RiseYagamiChan/weapp-desktop/releases")
                .to_owned(),
            published_at: body["published_at"].as_str().map(str::to_owned),
            notes: notes_from_body(body["body"].as_str().unwrap_or_default()),
        }))
    }

    /// Downloads the release's executable beside the running one,
    /// reporting progress. The file is checked to be a Windows
    /// executable of a plausible size before it counts as ready.
    pub fn download(
        &self,
        release: &Release,
        mut progress: impl FnMut(u64, u64),
    ) -> anyhow::Result<Prepared> {
        let installation = self
            .installation()
            .map_err(|reason| anyhow::anyhow!("{reason}"))?;
        let url = format!(
            "https://github.com/{REPO}/releases/download/v{}/{ASSET}",
            release.version
        );
        let mut response = self.client.get(&url).send()?.error_for_status()?;
        let total = response.content_length().unwrap_or(0);
        let folder = installation
            .executable
            .parent()
            .ok_or_else(|| anyhow::anyhow!("We-App cannot find its folder."))?;
        let downloaded = folder.join(format!(".We-App-{}.exe", release.version));
        let mut file = std::fs::File::create(&downloaded)?;
        let mut received = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = response.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            use std::io::Write;
            file.write_all(&buffer[..read])?;
            received += read as u64;
            progress(received, total);
        }
        drop(file);
        let head = std::fs::read(&downloaded).unwrap_or_default();
        if received < 1_000_000 || !head.starts_with(b"MZ") {
            let _ = std::fs::remove_file(&downloaded);
            anyhow::bail!("The downloaded update is not a We-App executable. Try again.");
        }
        progress(received, received);
        Ok(Prepared {
            installation,
            version: release.version.clone(),
            downloaded,
        })
    }

    /// Hands the swap to a helper that waits for this process to exit,
    /// replaces the executable, and starts the new version with the
    /// same arguments. The caller then quits.
    pub fn handoff(&self, prepared: Prepared, arguments: Vec<String>) -> anyhow::Result<()> {
        if prepared.downloaded.as_os_str().is_empty() || !prepared.downloaded.exists() {
            anyhow::bail!("The downloaded update is gone. Download it again.");
        }
        let current = &prepared.installation.executable;
        #[cfg(windows)]
        {
            // A batch helper: wait for the old exe to unlock, move the
            // new one over it, start it, delete itself. It lives in the
            // temp folder, not beside the exe: launched through
            // `cmd /C start /min <path>`, a spaced exe folder
            // ("D:\\Mister Download Manager\\Download") split the path
            // and left a visible console saying the batch file could
            // not be found on every update.
            let script =
                std::env::temp_dir().join(format!(".weapp-update-{}.cmd", std::process::id()));
            let quoted = |path: &std::path::Path| format!("\"{}\"", path.display());
            let args = arguments
                .iter()
                .map(|arg| format!("\"{}\"", arg.replace('"', "")))
                .collect::<Vec<_>>()
                .join(" ");
            let body = format!(
                "@echo off\r\n\
                 :wait\r\n\
                 move /y {new} {current} >nul 2>&1\r\n\
                 if errorlevel 1 (\r\n\
                   timeout /t 1 /nobreak >nul\r\n\
                   goto wait\r\n\
                 )\r\n\
                 start \"\" {current} {args}\r\n\
                 del \"%~f0\"\r\n",
                new = quoted(&prepared.downloaded),
                current = quoted(current),
            );
            std::fs::write(&script, body)?;
            // Directly, and with no console window at all: the swap
            // happens invisibly, as an update should.
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .arg("/C")
                .arg(&script)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            log::info!("update {} handed to the swap helper", prepared.version);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            // Unreachable through `installation`/`download`, which
            // refuse off Windows; refuse here too rather than ever
            // rename a Windows executable over a native binary.
            let _ = (arguments, current);
            anyhow::bail!(
                "Automatic update is only available on Windows for now. Download the new version from GitHub."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_recognised() {
        assert!(is_newer("0.23.0", "0.22.1"));
        assert!(is_newer("v0.23.0-weapp", "0.22.1"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.22.1", "0.22.1"));
        assert!(!is_newer("0.22.0", "0.22.1"));
        assert!(!is_newer("bukan versi", "0.22.1"));
    }

    #[test]
    fn release_notes_come_from_the_yang_baru_section_only() {
        let body = "Yang baru di We-App v0.24.0:\n\n- Satu\n- Dua\n\n## Download\n\n- Windows: We-App.exe\n- Linux: tar.gz\n";
        assert_eq!(notes_from_body(body), ["Satu", "Dua"]);
        let headed = "# Yang baru di versi ini\n\n* Satu\n\nCatatan lain.\n";
        assert_eq!(notes_from_body(headed), ["Satu"]);
    }

    #[test]
    fn a_generic_release_body_has_no_notes() {
        // The placeholder the workflow used to publish: no bullets, so
        // the popup falls back instead of showing an old list as new.
        assert!(
            notes_from_body(
                "Update We-App. Yang baru bisa dilihat di popup update di dalam aplikasi."
            )
            .is_empty()
        );
        assert!(notes_from_body("").is_empty());
    }

    #[test]
    fn bullets_without_a_heading_still_count() {
        assert_eq!(notes_from_body("- Satu\n- Dua\n"), ["Satu", "Dua"]);
    }

    #[test]
    fn the_updater_starts_on_github() {
        assert!(updater().unwrap().source().is_github());
    }
}
