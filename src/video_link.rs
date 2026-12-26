//! In-app playback for video links: official embed pages opened in a
//! chromeless app window (Edge/Chrome app mode), so the video plays
//! without browser tabs/address bar. Platforms that restrict embedding
//! or need login fall back to the normal browser.

fn host_path(url: &str) -> Option<(String, String, String)> {
    let rest = url.split("://").nth(1)?;
    let (host, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = host
        .split('@')
        .last()
        .unwrap_or(host)
        .split(':')
        .next()
        .unwrap_or(host)
        .trim_start_matches("www.")
        .trim_start_matches("m.")
        .to_ascii_lowercase();
    let (path, query) = match tail.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (tail.to_owned(), String::new()),
    };
    Some((host, path, query))
}

fn seg(path: &str, n: usize) -> Option<&str> {
    path.split('/').filter(|s| !s.is_empty()).nth(n)
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_owned())
    })
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Embed/player URL for a supported video link, if any.
pub fn embed_url(url: &str) -> Option<String> {
    let (host, path, query) = host_path(url)?;
    let lower = path.to_ascii_lowercase();
    // Direct media files play with the browser engine's own controls.
    if [".mp4", ".webm", ".mov", ".m4v"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        return Some(url.to_owned());
    }
    match host.as_str() {
        "youtube.com" | "youtube-nocookie.com" | "music.youtube.com" => {
            let id = if path == "/watch" {
                query_param(&query, "v")?
            } else if ["shorts", "live", "embed", "v"].contains(&seg(&path, 0).unwrap_or("")) {
                seg(&path, 1)?.to_owned()
            } else {
                return None;
            };
            Some(format!(
                "https://www.youtube-nocookie.com/embed/{id}?autoplay=1&rel=0"
            ))
        }
        "youtu.be" => Some(format!(
            "https://www.youtube-nocookie.com/embed/{}?autoplay=1&rel=0",
            seg(&path, 0)?
        )),
        "tiktok.com" | "vm.tiktok.com" | "vt.tiktok.com" => {
            if let Some(id) = path.split("/video/").nth(1) {
                let id: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !id.is_empty() {
                    return Some(format!("https://www.tiktok.com/embed/v2/{id}"));
                }
            }
            Some(url.to_owned()) // short link: player page itself
        }
        "instagram.com" => {
            let kind = seg(&path, 0)?;
            if ["p", "reel", "reels", "tv"].contains(&kind) {
                let code = seg(&path, 1)?;
                let kind = if kind == "reels" { "reel" } else { kind };
                return Some(format!("https://www.instagram.com/{kind}/{code}/embed"));
            }
            None
        }
        "facebook.com" | "fb.watch" | "fb.com" => Some(format!(
            "https://www.facebook.com/plugins/video.php?href={}&show_text=false&autoplay=true",
            enc(url)
        )),
        "x.com" | "twitter.com" => {
            let id = path.split("/status/").nth(1)?;
            let id: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
            (!id.is_empty()).then(|| {
                format!("https://platform.twitter.com/embed/Tweet.html?id={id}&theme=dark")
            })
        }
        "vimeo.com" => {
            let id = seg(&path, 0)?;
            id.chars()
                .all(|c| c.is_ascii_digit())
                .then(|| format!("https://player.vimeo.com/video/{id}?autoplay=1"))
        }
        "dailymotion.com" | "dai.ly" => {
            let id = if host == "dai.ly" {
                seg(&path, 0)?.to_owned()
            } else {
                seg(&path, 1)?.split('_').next()?.to_owned()
            };
            Some(format!(
                "https://www.dailymotion.com/embed/video/{id}?autoplay=1"
            ))
        }
        "twitch.tv" | "clips.twitch.tv" => Some(url.to_owned()),
        "streamable.com" => Some(format!(
            "https://streamable.com/e/{}?autoplay=1",
            seg(&path, 0)?
        )),
        "reddit.com" | "old.reddit.com" => {
            lower.contains("/comments/").then(|| url.to_owned())
        }
        _ => None,
    }
}

/// Open the embed in a chromeless app window. False = caller falls
/// back to the regular browser.
pub fn play_in_app(embed: &str) -> bool {
    let args = [
        format!("--app={embed}"),
        "--window-size=960,640".to_owned(),
        "--no-first-run".to_owned(),
    ];
    #[cfg(windows)]
    {
        let candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ];
        for exe in candidates {
            if std::path::Path::new(exe).exists()
                && std::process::Command::new(exe).args(&args).spawn().is_ok()
            {
                return true;
            }
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        for app in ["Google Chrome", "Microsoft Edge", "Chromium"] {
            if std::process::Command::new("open")
                .args(["-a", app, "--args"])
                .args(&args)
                .spawn()
                .is_ok()
            {
                return true;
            }
        }
        false
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for exe in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "brave-browser",
        ] {
            if std::process::Command::new(exe).args(&args).spawn().is_ok() {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::embed_url;
    #[test]
    fn detects_supported_video_links() {
        assert!(embed_url("https://www.youtube.com/watch?v=abc123").unwrap().contains("/embed/abc123"));
        assert!(embed_url("https://youtu.be/abc123").unwrap().contains("/embed/abc123"));
        assert!(embed_url("https://www.youtube.com/shorts/xyz").unwrap().contains("/embed/xyz"));
        assert!(embed_url("https://www.tiktok.com/@a/video/123456").unwrap().contains("embed/v2/123456"));
        assert!(embed_url("https://www.instagram.com/reel/CODE/").unwrap().contains("/reel/CODE/embed"));
        assert!(embed_url("https://x.com/a/status/123").unwrap().contains("id=123"));
        assert!(embed_url("https://vimeo.com/12345").unwrap().contains("player.vimeo.com/video/12345"));
        assert!(embed_url("https://example.com/movie.mp4").is_some());
        assert!(embed_url("https://example.com/article").is_none());
    }
}
