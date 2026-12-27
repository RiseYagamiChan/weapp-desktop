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
    use super::{cookie_header, embed_url, find_mp4};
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
    #[test]
    fn tiktok_play_addr_and_cookies() {
        let html = r#"{"playAddr":"https:\u002F\u002Fv16.tiktok.com\u002Fvideo\u002Ftos\u002Fx\u002F?mime_type=video_mp4&sig=1"}"#;
        let found = find_mp4(html, &["playAddr"]).unwrap();
        assert!(found.starts_with("https://v16.tiktok.com/video/tos/"), "{found}");
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(reqwest::header::SET_COOKIE, "ttwid=abc; Path=/; HttpOnly".parse().unwrap());
        headers.append(reqwest::header::SET_COOKIE, "tt_chain_token=xyz; Path=/".parse().unwrap());
        assert_eq!(cookie_header(&headers).unwrap(), "ttwid=abc; tt_chain_token=xyz");
    }
}

/// Resolve + download a playable MP4 for inline playback. Err is a
/// user-facing honest reason (platform blocks direct streams etc).
pub fn download_inline(url: &str) -> Result<std::path::PathBuf, String> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36");
    if let Some(proxy) = crate::proxy::reqwest_proxy() { builder = builder.proxy(proxy); }
    let client = builder.build().map_err(|e| e.to_string())?;
    let resolved = resolve_direct(&client, url)?;
    let direct = resolved.url.clone();
    // Cache by hash of original url.
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new(); url.hash(&mut h);
    let dir = std::env::temp_dir().join("weapp-video-links");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{:x}.mp4", h.finish()));
    if path.is_file() && std::fs::metadata(&path).map(|m| m.len() > 100_000).unwrap_or(false) { return Ok(path); }
    let mut req = client.get(&direct).header("Referer", resolved.referer.as_deref().unwrap_or(url));
    if let Some(cookie) = &resolved.cookie { req = req.header("Cookie", cookie); }
    let mut resp = req.send().and_then(|r| r.error_for_status()).map_err(|_| "Video tidak bisa diambil langsung dari platformnya.".to_owned())?;
    let mut bytes = Vec::new();
    use std::io::Read;
    resp.by_ref().take(250_000_000).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() < 10_000 || !bytes.windows(4).take(64).any(|w| w == b"ftyp") {
        return Err("Platform ini memblokir pemutaran langsung di dalam We-App.".into());
    }
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

fn fetch_text(client: &reqwest::blocking::Client, url: &str) -> Option<String> {
    client.get(url).send().ok()?.error_for_status().ok()?.text().ok()
}
fn unescape(s: &str) -> String {
    s.replace("\\u002F", "/").replace("\\/", "/").replace("\\u0026", "&").replace("&amp;", "&").replace("\\u003D", "=")
}
fn find_mp4(html: &str, keys: &[&str]) -> Option<String> {
    let text = unescape(html);
    for key in keys {
        let mut from = 0;
        while let Some(pos) = text[from..].find(key) {
            let rest = &text[from + pos + key.len()..];
            if let Some(start) = rest.find("http") {
                let cand: String = rest[start..].chars().take_while(|c| !matches!(c, '"' | '\'' | '<' | '>' | ' ' | '\\')).collect();
                if cand.contains(".mp4") || cand.contains("mime_type=video_mp4") || cand.contains("/video/tos/") { return Some(cand); }
            }
            from += pos + key.len();
        }
    }
    None
}
fn og_video(html: &str) -> Option<String> {
    for key in ["og:video:secure_url", "og:video:url", "og:video", "twitter:player:stream"] {
        if let Some(pos) = html.find(key) {
            let tag = &html[pos..(pos + 600).min(html.len())];
            if let Some(s) = tag.find("content=\"") {
                let rest = &tag[s + 9..];
                if let Some(e) = rest.find('"') { return Some(unescape(&rest[..e])); }
            }
        }
    }
    None
}

struct Resolved { url: String, cookie: Option<String>, referer: Option<String> }
impl From<String> for Resolved { fn from(url: String) -> Self { Self { url, cookie: None, referer: None } } }
impl From<&str> for Resolved { fn from(url: &str) -> Self { Self::from(url.to_owned()) } }
/// Cookie header from a response's Set-Cookie headers (name=value pairs).
fn cookie_header(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let pairs: Vec<String> = headers.get_all(reqwest::header::SET_COOKIE).iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next().map(|p| p.trim().to_owned()))
        .filter(|p| p.contains('=')).collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}
fn resolve_direct(client: &reqwest::blocking::Client, url: &str) -> Result<Resolved, String> {
    let (host, path, _q) = host_path(url).ok_or("Link tidak valid")?;
    let lower = path.to_ascii_lowercase();
    if [".mp4", ".webm", ".mov", ".m4v"].iter().any(|e| lower.ends_with(e)) { return Ok(url.into()); }
    let plain = |r: Result<String, String>| r.map(Resolved::from);
    match host.as_str() {
        "youtube.com" | "youtube-nocookie.com" | "music.youtube.com" | "youtu.be" =>
            Err("YouTube memblokir stream langsung; video tidak bisa diputar inline tanpa player resminya.".into()),
        "twitch.tv" | "clips.twitch.tv" =>
            Err("Twitch memblokir stream langsung di aplikasi luar.".into()),
        "tiktok.com" | "vm.tiktok.com" | "vt.tiktok.com" => {
            // Short links redirect to the canonical video page. The
            // playAddr stream 403s without the session cookies that
            // page set (ttwid etc), so carry them to the download.
            let resp = client.get(url).send().map_err(|_| "TikTok tidak bisa dijangkau.".to_owned())?;
            let cookie = cookie_header(resp.headers());
            let final_url = resp.url().to_string();
            let html = resp.text().unwrap_or_default();
            let stream = find_mp4(&html, &["playAddr", "play_addr"])
                .ok_or_else(|| "TikTok memblokir video ini untuk diputar langsung.".to_owned())?;
            Ok(Resolved { url: stream, cookie, referer: Some(final_url) })
        }
        "instagram.com" | "facebook.com" | "fb.watch" | "fb.com" | "x.com" | "twitter.com" => plain({
            let html = fetch_text(client, url).ok_or("Halaman video tidak bisa dibuka.")?;
            og_video(&html).filter(|u| u.contains(".mp4"))
                .or_else(|| find_mp4(&html, &["video_url", "playable_url", "contentUrl"]))
                .ok_or_else(|| "Platform ini butuh login / memblokir stream langsung.".into())
        }),
        "vimeo.com" => plain({
            let id = seg(&path, 0).ok_or("Link Vimeo tidak valid")?;
            let cfg = fetch_text(client, &format!("https://player.vimeo.com/video/{id}/config")).ok_or("Vimeo tidak bisa dijangkau.")?;
            find_mp4(&cfg, &["\"url\""]).ok_or_else(|| "Vimeo memblokir stream langsung untuk video ini.".into())
        }),
        "dailymotion.com" | "dai.ly" => plain({
            let id = if host == "dai.ly" { seg(&path, 0).unwrap_or("") } else { seg(&path, 1).unwrap_or("").split('_').next().unwrap_or("") };
            let meta = fetch_text(client, &format!("https://www.dailymotion.com/player/metadata/video/{id}")).ok_or("Dailymotion tidak bisa dijangkau.")?;
            find_mp4(&meta, &["\"url\""]).ok_or_else(|| "Dailymotion hanya memberi stream adaptif untuk video ini.".into())
        }),
        "streamable.com" => plain({
            let html = fetch_text(client, url).ok_or("Streamable tidak bisa dibuka.")?;
            og_video(&html).or_else(|| find_mp4(&html, &["mp4"])).ok_or_else(|| "Streamable memblokir stream langsung.".into())
        }),
        "reddit.com" | "old.reddit.com" => plain({
            let json_url = format!("{}.json", url.split('?').next().unwrap_or(url).trim_end_matches('/'));
            let json = fetch_text(client, &json_url).ok_or("Reddit tidak bisa dibuka.")?;
            find_mp4(&json, &["fallback_url"]).ok_or_else(|| "Reddit memblokir stream langsung untuk post ini.".into())
        }),
        _ => Err("Link video ini belum didukung untuk diputar inline.".into()),
    }
}
