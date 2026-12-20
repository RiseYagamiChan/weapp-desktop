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
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);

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
    /// This release's own "Yang baru" lines, so the popup never shows
    /// an older release's list: parsed from its GitHub release body,
    /// or — when that body is the workflow's generic placeholder —
    /// fetched from `RELEASE_NOTES.md` at the release's tag.
    pub notes: Vec<String>,
}

/// Bullet lines from a release body: the notes of THIS release only.
///
/// When the body carries a "Yang baru" heading (the shape
/// `RELEASE_NOTES.md` is published in), only that section's bullets
/// count, so download links or other lists the release page adds
/// below it never leak into the popup. A body with no such heading
/// keeps the old reading — every bullet — and a body with no bullets
/// at all (the generic "Update We-App…" placeholder the release
/// workflow publishes) yields none, which is what sends the check to
/// the `RELEASE_NOTES.md` committed at the release's tag.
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
            .take_while(|line| !line.trim().trim_start_matches('#').trim().to_lowercase().starts_with("what"))
            .collect()
    } else {
        lines.collect()
    };
    section.into_iter().filter_map(bullet).take(20).collect()
}

/// The version a `RELEASE_NOTES.md` declares, when it declares one:
/// in its title heading (`# We-App v0.24.13`, the shape the file is
/// written in now) or in its "Yang baru" heading (`Yang baru di
/// We-App v0.24.1:`, the older shape). Reading only the "Yang baru"
/// heading missed the title's version, so every fetched file was
/// judged another release's and the popup fell back to the generic
/// line. Shared by the popup's bundled-notes fallback and the
/// fetched-notes check below, so both judge a notes file the same way.
pub fn notes_declared_version(notes: &str) -> Option<String> {
    notes
        .lines()
        .filter(|line| {
            let line = line.trim();
            let heading = line.trim_start_matches('#').trim().to_lowercase();
            heading.starts_with("yang baru")
                || (line.starts_with('#') && heading.contains("we-app"))
        })
        .find_map(|line| {
            line.split_whitespace().find_map(|word| {
                let version = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
                let version = version.strip_prefix('v').unwrap_or(version);
                (version.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && version.contains('.'))
                .then(|| version.to_owned())
            })
        })
}

/// Where the `RELEASE_NOTES.md` committed at a release's tag lives.
/// The release workflow writes only a generic body, and the running
/// build's bundled notes describe its own (older) version, so this
/// file — tagged with the release itself — is the one place the new
/// version's real "Yang baru" list can be read from. `None` for a
/// version that could not be a plain tag name, so a malformed tag
/// never turns into a request for some other path.
/// Every place the same tagged `RELEASE_NOTES.md` can be read from.
/// One fetch failing used to leave the popup with the generic line
/// even though the notes existed at the tag, so the check tries the
/// raw file, then two mirrors of the same tagged file, and only
/// gives up when all three fail. Each answer still has to declare
/// the offered version (see `notes_from_fetched`).
fn release_notes_urls(version: &str) -> Vec<String> {
    let plain = !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !plain {
        return Vec::new();
    }
    vec![
        format!("https://raw.githubusercontent.com/{REPO}/v{version}/RELEASE_NOTES.md"),
        format!("https://cdn.jsdelivr.net/gh/{REPO}@v{version}/RELEASE_NOTES.md"),
        format!("https://api.github.com/repos/{REPO}/contents/RELEASE_NOTES.md?ref=v{version}"),
        // The download portal embeds the same changelog; it is updated
        // with every release and reachable when GitHub raw is not.
        "https://we-app.wadezig.web.id/".to_owned(),
    ]
}

/// Notes from a fetched `RELEASE_NOTES.md`, accepted only when the
/// file declares the very version being offered. A tag whose notes
/// file still names the previous release (committed late, or the tag
/// moved) yields none, and the popup keeps its honest fallback
/// instead of dressing the old list as the new one.
fn notes_from_fetched(fetched: &str, version: &str) -> Vec<String> {
    if notes_declared_version(fetched).as_deref() == Some(version) {
        notes_from_body(fetched)
    } else {
        Vec::new()
    }
}

/// Notes embedded in the download portal's changelog array:
/// `['v0.24.37','Terbaru','Latest', ['line','line'], ['en',...]]`.
/// The Indonesian list is the first bracketed list after the version.
fn notes_from_portal(page: &str, version: &str) -> Vec<String> {
    let needle = format!("['v{version}'");
    let Some(at) = page.find(&needle) else {
        return Vec::new();
    };
    let rest = &page[at..];
    // Skip the version/badge strings, take the first nested list.
    let Some(open) = rest.find("\n [") else {
        return Vec::new();
    };
    let list = &rest[open + 3..];
    let Some(close) = list.find(']') else {
        return Vec::new();
    };
    list[..close]
        .split("','")
        .map(|line| line.trim().trim_matches('\'').trim().to_owned())
        .filter(|line| !line.is_empty())
        .take(20)
        .collect()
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
        .user_agent(concat!("We-App/", env!("CARGO_PKG_VERSION")))
        // No total timeout: the asset is ~78 MB on a slow line,
        // and a dropped body resumes instead of failing.
        .connect_timeout(Duration::from_secs(15));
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
        let Some(mut release) = self.latest_release()? else {
            return Ok(None);
        };
        if !is_newer(&release.version, env!("CARGO_PKG_VERSION")) {
            return Ok(None);
        }
        // The workflow's generic release body carries no notes, and
        // this build's bundled notes name this build, not the new
        // one — so read the new release's own `RELEASE_NOTES.md` at
        // its tag. Only for a release actually being offered, and
        // only when the body gave nothing: a real body still wins.
        if release.notes.is_empty() {
            release.notes = self.fetched_notes(&release.version);
        }
        Ok(Some(release))
    }

    /// The "Yang baru" lines from `RELEASE_NOTES.md` at the release's
    /// tag, through the same proxy-aware client as the check itself.
    /// Any failure — offline, no such file, a notes file naming a
    /// different version — is simply no notes: the popup then shows
    /// its bundled fallback or the release-notes link, exactly as
    /// before, and the update itself is never held up by its notes.
    fn fetched_notes(&self, version: &str) -> Vec<String> {
        // Two rounds: one dropped connection used to genericise the
        // popup even though the notes existed at the tag.
        for _round in 0..2 {
            for url in release_notes_urls(version) {
                let fetched = (|| -> anyhow::Result<String> {
                    let mut request = self.client.get(&url).timeout(Duration::from_secs(15));
                    if url.contains("api.github.com") {
                        request = request.header("Accept", "application/vnd.github.raw+json");
                    }
                    let mut response = request.send()?.error_for_status()?;
                    let mut text = String::new();
                    response
                        .by_ref()
                        .take(1024 * 1024)
                        .read_to_string(&mut text)?;
                    Ok(text)
                })();
                match fetched {
                    Ok(text) => {
                        let notes = notes_from_fetched(&text, version);
                        let notes = if notes.is_empty() {
                            notes_from_portal(&text, version)
                        } else {
                            notes
                        };
                        if !notes.is_empty() {
                            return notes;
                        }
                    }
                    Err(error) => {
                        log::info!("update notes for {version} could not be fetched: {error}");
                    }
                }
            }
        }
        Vec::new()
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
    ///
    /// One dropped connection used to fail the whole 78 MB download
    /// with an EOF body error, and clicking again restarted from
    /// zero into the same drop (Wynne, 0.24.24 -> 0.24.25, internet
    /// fine). So the download resumes: bytes already on disk stay,
    /// each retry asks GitHub for the rest with a Range request, and
    /// a partial file left by a failed download is picked up by the
    /// next click instead of thrown away.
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
        let folder = installation
            .executable
            .parent()
            .ok_or_else(|| anyhow::anyhow!("We-App cannot find its folder."))?;
        let downloaded = folder.join(format!(".We-App-{}.exe", release.version));
        // A leftover partial that is not an executable at all is
        // not worth resuming.
        if downloaded.exists() && !starts_with_mz(&downloaded) {
            let _ = std::fs::remove_file(&downloaded);
        }
        let mut received = std::fs::metadata(&downloaded)
            .map(|meta| meta.len())
            .unwrap_or(0);
        let mut total = 0u64;
        let mut last_error: Option<anyhow::Error> = None;
        for attempt in 0..DOWNLOAD_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(download_backoff(attempt));
            }
            match self.download_once(&url, &downloaded, &mut received, &mut total, &mut progress) {
                Ok(()) => {
                    last_error = None;
                    break;
                }
                Err(error) => {
                    log::info!(
                        "update download attempt {} stopped at {received} bytes: {error}",
                        attempt + 1
                    );
                    // A refused request (no such asset, forbidden)
                    // fails the same way every retry; only dropped
                    // or busy answers are worth resuming.
                    let refused = error
                        .downcast_ref::<reqwest::Error>()
                        .and_then(|error| error.status())
                        .is_some_and(|status| {
                            status.is_client_error()
                                && !matches!(
                                    status,
                                    reqwest::StatusCode::REQUEST_TIMEOUT
                                        | reqwest::StatusCode::TOO_MANY_REQUESTS
                                )
                        });
                    last_error = Some(error);
                    if refused {
                        break;
                    }
                }
            }
        }
        if let Some(error) = last_error {
            // The partial file stays: the next click resumes it.
            return Err(error);
        }
        if received < 1_000_000 || !starts_with_mz(&downloaded) {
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

    /// One download attempt, resuming from `received` bytes already
    /// in `downloaded`. Returns Ok only when the whole asset is on
    /// disk; a short or dropped body is an error the caller retries
    /// from where this attempt stopped.
    fn download_once(
        &self,
        url: &str,
        downloaded: &std::path::Path,
        received: &mut u64,
        total: &mut u64,
        progress: &mut impl FnMut(u64, u64),
    ) -> anyhow::Result<()> {
        use std::io::Write;
        let mut request = self.client.get(url);
        if *received > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={received}-"));
        }
        let response = request.send()?;
        let status = response.status();
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && *received > 0 {
            // The partial is already the whole file (or longer than
            // the asset now is): trust it only when its size is the
            // size the server names.
            if let Some(named) = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(content_range_total)
            {
                *total = named;
                if *received == named {
                    return Ok(());
                }
            }
            let _ = std::fs::remove_file(downloaded);
            *received = 0;
            anyhow::bail!("The partial update did not match the release. Starting over.");
        }
        let mut response = response.error_for_status()?;
        let append = *received > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
        if append {
            if let Some(named) = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(content_range_total)
            {
                *total = named;
            } else if let Some(rest) = response.content_length() {
                *total = *received + rest;
            }
        } else {
            // A fresh answer (or a server that ignored the Range):
            // start the file over with what this answer carries.
            *received = 0;
            *total = response.content_length().unwrap_or(0);
        }
        let mut file = if append {
            std::fs::OpenOptions::new().append(true).open(downloaded)?
        } else {
            std::fs::File::create(downloaded)?
        };
        progress(*received, *total);
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = response.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            *received += read as u64;
            progress(*received, *total);
        }
        file.flush()?;
        drop(file);
        if *total > 0 && *received != *total {
            anyhow::bail!("The update download stopped at {received} of {total} bytes. Retrying.");
        }
        Ok(())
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

/// How many times one click tries to finish the download, resuming
/// each time, before it reports failure (and keeps the partial).
const DOWNLOAD_ATTEMPTS: u32 = 10;

/// The pause before retry `attempt` (1-based): a breath that grows,
/// capped, so a flaky connection is not hammered.
fn download_backoff(attempt: u32) -> Duration {
    Duration::from_millis((800u64 << attempt.min(4)).min(8_000))
}

/// The whole asset's size from a `Content-Range` answer
/// (`bytes 100-199/1234`, or `bytes */1234` when the range was
/// refused). `None` when the server does not name a total.
fn content_range_total(value: &str) -> Option<u64> {
    value.rsplit('/').next()?.trim().parse().ok()
}

/// Whether a file starts with the Windows executable mark, read
/// from its first two bytes only — never the whole download.
fn starts_with_mz(path: &std::path::Path) -> bool {
    let mut head = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok_and(|()| &head == b"MZ")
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
    fn the_notes_file_declares_its_version_in_the_heading() {
        assert_eq!(
            notes_declared_version("Yang baru di We-App v0.24.1:\n\n- Satu\n").as_deref(),
            Some("0.24.1")
        );
        assert_eq!(
            notes_declared_version("Yang baru di versi ini:\n\n- Satu\n"),
            None
        );
        // The shape RELEASE_NOTES.md is written in now: the version in
        // the title, a plain "Yang baru" heading under it.
        assert_eq!(
            notes_declared_version("# We-App v0.24.13\n\n## Yang baru\n- Satu\n").as_deref(),
            Some("0.24.13")
        );
        assert_eq!(
            notes_from_fetched("# We-App v0.24.13\n\n## Yang baru\n- Satu\n", "0.24.13"),
            vec!["Satu".to_owned()]
        );
        assert_eq!(notes_declared_version("- Satu\n"), None);
    }

    #[test]
    fn fetched_notes_come_from_the_release_tag() {
        assert_eq!(
            release_notes_urls("0.24.1").first().map(String::as_str),
            Some(
                "https://raw.githubusercontent.com/RiseYagamiChan/weapp-desktop/v0.24.1/RELEASE_NOTES.md"
            )
        );
        // Mirrors of the same tagged file stand behind the raw one,
        // so one failed fetch cannot genericise the popup.
        assert_eq!(release_notes_urls("0.24.1").len(), 4);
        // A version that is not a plain tag name never becomes a path.
        assert!(release_notes_urls("").is_empty());
        assert!(release_notes_urls("../main").is_empty());

        assert!(release_notes_urls("0.24.1/RELEASE_NOTES.md").is_empty());
    }

    /// The fetched file stands in for the generic release body only
    /// when it names the version being offered — the 0.24.0 popup
    /// offering 0.24.1 must show 0.24.1's list, and a notes file
    /// still naming 0.24.0 must show nothing rather than the old list.
    #[test]
    fn fetched_notes_must_declare_the_offered_version() {
        let fetched = "Yang baru di We-App v0.24.1:\n\n- Satu\n- Dua\n";
        assert_eq!(notes_from_fetched(fetched, "0.24.1"), ["Satu", "Dua"]);
        assert!(notes_from_fetched(fetched, "0.24.2").is_empty());
        assert!(notes_from_fetched("Yang baru:\n\n- Satu\n", "0.24.1").is_empty());
        assert!(notes_from_fetched("", "0.24.1").is_empty());
    }

    #[test]
    fn a_dropped_download_resumes_instead_of_restarting() {
        // The total a Range answer names, both shapes GitHub's
        // asset host sends.
        assert_eq!(content_range_total("bytes 100-199/1234"), Some(1234));
        assert_eq!(content_range_total("bytes */1234"), Some(1234));
        assert_eq!(content_range_total("bytes 100-199/*"), None);
        assert_eq!(content_range_total("nonsense"), None);
        // Retries breathe, and the pause is capped.
        assert!(download_backoff(1) >= Duration::from_millis(800));
        assert!(download_backoff(9) <= Duration::from_secs(8));
        assert!(DOWNLOAD_ATTEMPTS > 1);
    }

    #[test]
    fn the_updater_starts_on_github() {
        assert!(updater().unwrap().source().is_github());
    }
}
