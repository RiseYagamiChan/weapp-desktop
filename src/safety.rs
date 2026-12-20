//! Validation at the boundary between message content and desktop handlers.

use std::path::Path;

/// Invisible formatting characters that can make a name read as something
/// else: the bidirectional controls (U+202E shows `invoice\u{202E}fdp.scr` as
/// `invoicercs.pdf`) and the zero-width ones that hide inside it. The joiners
/// U+200C and U+200D stay, since scripts and emoji sequences need them.
pub fn disguises(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// A sender's file name with every control or disguising character replaced
/// by `_`, so the name shown is the name saved.
pub fn plain_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || disguises(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Whether `value` holds a character no URL handed to the desktop should.
fn hides_anything(value: &str) -> bool {
    value.chars().any(|c| c.is_control() || disguises(c)) || value.contains('\\')
}

/// Preview metadata may supply a bare host, but never a desktop URI scheme.
pub fn preview_url(value: &str) -> Option<String> {
    if hides_anything(value) {
        return None;
    }
    let value = value.trim();
    let url = match reqwest::Url::parse(value) {
        Ok(url) => url,
        Err(_) => reqwest::Url::parse(&format!("https://{value}")).ok()?,
    };
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.to_string())
}

/// The first web address in `text`, without the punctuation around it.
pub fn first_link(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|token| {
        let token = token.trim_start_matches(['(', '[', '<', '"', '\'']);
        (token.starts_with("http://") || token.starts_with("https://")).then(|| {
            let mut link = token;
            loop {
                let trimmed = link.trim_end_matches(['.', ',', '?', '!', ';', ':', '>', '"', '\'']);
                // A closing bracket stays while the link opened one for it.
                let closes = |open: char, close: char| {
                    trimmed.ends_with(close)
                        && trimmed.matches(close).count() > trimmed.matches(open).count()
                };
                let trimmed = if closes('(', ')') || closes('[', ']') {
                    &trimmed[..trimmed.len() - 1]
                } else {
                    trimmed
                };
                if trimmed.len() == link.len() {
                    break trimmed.to_owned();
                }
                link = trimmed;
            }
        })
    })
}

/// Check again at the action boundary, including previews already in archives.
pub fn external_url(value: &str) -> Option<String> {
    if hides_anything(value) {
        return None;
    }
    let url = reqwest::Url::parse(value).ok()?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some() => Some(url.to_string()),
        "mailto" if !url.path().is_empty() => Some(url.to_string()),
        _ => None,
    }
}

/// Image formats decoded by ZapFast's in-process preview.
pub fn can_preview_image(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp"
    )
}

/// The code of a WhatsApp group invite link such as
/// `https://chat.whatsapp.com/AbCd123` or `whatsapp://chat/?code=AbCd123`,
/// which ZapFast opens itself.
pub fn group_invite_code(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = reqwest::Url::parse(trimmed)
        && matches!(url.scheme(), "whatsapp" | "whatsapp-send")
    {
        let host = url.host_str().unwrap_or_default();
        if host.eq_ignore_ascii_case("chat") {
            for (key, val) in url.query_pairs() {
                if key == "code" {
                    if is_valid_group_invite_code(&val) {
                        return Some(val.into_owned());
                    }
                    if let Some(code) = http_group_invite_code(&val) {
                        return Some(code);
                    }
                }
            }
        } else if host.eq_ignore_ascii_case("invite")
            && let Some(segments) = url.path_segments()
        {
            let mut iter = segments.filter(|s| !s.is_empty());
            if let Some(code) = iter.next()
                && iter.next().is_none()
                && is_valid_group_invite_code(code)
            {
                return Some(code.to_owned());
            }
        }
        return None;
    }
    http_group_invite_code(trimmed)
}

fn http_group_invite_code(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let url_to_parse =
        if lower.starts_with("chat.whatsapp.com/") || lower.starts_with("www.chat.whatsapp.com/") {
            format!("https://{trimmed}")
        } else {
            trimmed.to_owned()
        };
    let url = reqwest::Url::parse(&url_to_parse).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    if !host.eq_ignore_ascii_case("chat.whatsapp.com")
        && !host.eq_ignore_ascii_case("www.chat.whatsapp.com")
    {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|segment| !segment.is_empty());
    let first = segments.next()?;
    let code = if first == "invite" {
        segments.next()?
    } else {
        first
    };
    (segments.next().is_none() && is_valid_group_invite_code(code)).then(|| code.to_owned())
}

fn is_valid_group_invite_code(code: &str) -> bool {
    (10..=40).contains(&code.len())
        && code
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
}

/// A WhatsApp call link such as `https://call.whatsapp.com/voice/AbCd123`:
/// its token, and whether it is a video call's (`/video/`) rather than a
/// voice call's (`/voice/`, or `/audio/` as whatsapp-rust writes it).
/// ZapFast joins these itself.
pub fn call_link(value: &str) -> Option<(String, bool)> {
    let url = reqwest::Url::parse(value.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.host_str()?.eq_ignore_ascii_case("call.whatsapp.com")
    {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|segment| !segment.is_empty());
    let video = match segments.next()? {
        "voice" | "audio" => false,
        "video" => true,
        _ => return None,
    };
    let token = segments.next()?;
    (segments.next().is_none()
        && (8..=64).contains(&token.len())
        && token
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_')))
    .then(|| (token.to_owned(), video))
}

/// Only common document/media formats go to their desktop application.
/// Unknown files, scripts, installers and application bundles can be revealed
/// in their folder instead. Sender-provided MIME types cannot grant permission.
pub fn can_open_attachment(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "avif"
            | "mp4"
            | "m4v"
            | "mov"
            | "webm"
            | "mkv"
            | "3gp"
            | "mp3"
            | "m4a"
            | "aac"
            | "ogg"
            | "opus"
            | "wav"
            | "flac"
            | "pdf"
            | "txt"
            | "log"
            | "csv"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "rtf"
    )
}

/// Detail + safety report for a file: name/type/size/hash and warnings
/// (extension vs magic, embedded scripts/macros/links, disguised APK
/// with suspicious permissions). Returns (lines, dangerous).
/// A real embedded file, structurally: an EmbeddedFile stream object,
/// the EmbeddedFiles name tree, or an /EF reference to one. The bare
/// word in page text (a text-only PDF talking about attachments, or a
/// generator's metadata) is not an attachment and must not caution.
fn pdf_has_embedded_file(text: &str) -> bool {
    [
        "/Type/EmbeddedFile",
        "/Type /EmbeddedFile",
        "/EmbeddedFiles",
        "/EF<<",
        "/EF <<",
        "/EF ",
        "/EF\n",
        "/EF\r",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

pub fn file_report(path: &Path, shown_name: &str) -> (Vec<String>, u8) {
    use sha2::Digest;
    let bytes = std::fs::read(path).unwrap_or_default();
    let ext = Path::new(shown_name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let magic = if bytes.starts_with(b"%PDF") {
        "PDF"
    } else if bytes.starts_with(b"PK\x03\x04") {
        "ZIP/Office/APK"
    } else if bytes.starts_with(b"MZ") {
        "Windows EXE/DLL"
    } else if bytes.starts_with(&[0x7f, b'E', b'L', b'F']) {
        "Linux ELF"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "PNG"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "JPEG"
    } else {
        "tidak dikenal"
    };
    let mut lines = vec![
        format!("Nama: {shown_name}"),
        format!("Ekstensi: .{ext}"),
        format!("Isi sebenarnya (magic): {magic}"),
        format!("Ukuran: {} byte", bytes.len()),
        format!(
            "SHA-256: {}",
            sha2::Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
    ];
    // 0 aman, 1 hati-hati (kuning), 2 berbahaya (merah).
    let mut level = 0u8;
    let mut caution = false;
    let mut warn = |lines: &mut Vec<String>, text: &str| {
        level = 2;
        lines.push(format!("PERINGATAN: {text}"));
    };
    // Extension vs magic mismatch.
    let mismatch = match ext.as_str() {
        "pdf" => magic != "PDF",
        "docx" | "xlsx" | "pptx" | "apk" | "zip" => magic != "ZIP/Office/APK",
        "png" => magic != "PNG",
        "jpg" | "jpeg" => magic != "JPEG",
        _ => false,
    };
    if mismatch {
        warn(
            &mut lines,
            "ekstensi tidak cocok dengan isi file, bisa jadi file samaran",
        );
    }
    if magic == "Windows EXE/DLL" || magic == "Linux ELF" {
        warn(
            &mut lines,
            "ini file program yang bisa dijalankan, bukan dokumen",
        );
    }
    let text = String::from_utf8_lossy(&bytes);
    if magic == "PDF" {
        for (needle, label) in [
            ("/JavaScript", "PDF berisi JavaScript"),
            ("/OpenAction", "PDF menjalankan aksi saat dibuka"),
            ("/Launch", "PDF mencoba menjalankan program lain"),
        ] {
            if text.contains(needle) {
                warn(&mut lines, label);
            }
        }
        // File sisipan saja bukan berarti berbahaya (PDF normal
        // sering punya lampiran): kuning, kecuali isinya payload
        // executable/script.
        if pdf_has_embedded_file(&text) {
            let payload = [".exe", ".apk", ".bat", ".ps1", ".vbs", ".js"]
                .iter()
                .any(|needle| text.to_lowercase().contains(needle));
            if payload {
                warn(&mut lines, "PDF berisi file sisipan executable/script");
            } else {
                caution = true;
                lines.push("HATI-HATI: PDF berisi file sisipan, periksa sebelum membuka sisipannya".to_owned());
            }
        }
        let links = text.matches("/URI").count();
        if links > 0 {
            lines.push(format!("Tautan di dalam PDF: {links}"));
        }
    }
    // ZIP-based: Office macros or an APK in disguise.
    if magic == "ZIP/Office/APK"
        && let Ok(zip) = zip::ZipArchive::new(std::io::Cursor::new(bytes.clone()))
    {
        let names: Vec<String> = zip
            .file_names()
            .filter_map(|n| n.ok().map(|n| n.into_owned()))
            .collect();
        if names.iter().any(|n| n.contains("vbaProject")) {
            warn(
                &mut lines,
                "dokumen Office berisi macro (vbaProject), bisa berbahaya",
            );
        }
        let is_apk = names.iter().any(|n| n == "AndroidManifest.xml")
            && names
                .iter()
                .any(|n| n.starts_with("classes") && n.ends_with(".dex"));
        if is_apk {
            if ext != "apk" {
                warn(
                    &mut lines,
                    "ini sebenarnya aplikasi Android (APK) menyamar sebagai dokumen/undangan, jangan dibuka/diinstall",
                );
            } else {
                lines.push("Jenis: aplikasi Android (APK)".to_owned());
            }
            // Permissions live as strings in the binary manifest.
            let manifest = {
                use std::io::Read;
                let mut zip = zip;
                let mut out = Vec::new();
                if let Ok(mut file) = zip.by_name("AndroidManifest.xml") {
                    let _ = file.read_to_end(&mut out);
                }
                out
            };
            let utf16: String = manifest
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .filter_map(|unit| char::from_u32(u32::from(unit)))
                .collect();
            let haystack = format!("{}\n{}", String::from_utf8_lossy(&manifest), utf16);
            for (needle, label) in [
                ("READ_SMS", "membaca SMS (bisa mencuri OTP)"),
                ("RECEIVE_SMS", "menerima SMS (bisa mencuri OTP)"),
                ("SEND_SMS", "mengirim SMS"),
                (
                    "BIND_ACCESSIBILITY_SERVICE",
                    "aksesibilitas (mengendalikan HP)",
                ),
                ("SYSTEM_ALERT_WINDOW", "overlay di atas aplikasi lain"),
                ("REQUEST_INSTALL_PACKAGES", "menginstall aplikasi lain"),
                ("READ_CONTACTS", "membaca kontak"),
                ("RECORD_AUDIO", "merekam suara"),
            ] {
                if haystack.contains(needle) {
                    warn(&mut lines, &format!("APK minta izin berbahaya: {label}"));
                }
            }
        }
    }
    if level == 0 && caution {
        level = 1;
    }
    if level == 0 {
        lines.push("Tidak ditemukan tanda berbahaya dari cek dasar ini.".to_owned());
    }
    (lines, level)
}

/// Phishing signs in a link: brand impersonation on a non-official
/// domain, brand buried in a subdomain, URL shorteners, IP hosts,
/// punycode. Empty = nothing suspicious found.
pub fn phishing_reasons(value: &str) -> Vec<String> {
    let Ok(url) = reqwest::Url::parse(value.trim()) else {
        return Vec::new();
    };
    let Some(host) = url.host_str() else {
        return Vec::new();
    };
    let host = host.to_lowercase();
    let mut reasons = Vec::new();
    const BRANDS: &[(&str, &[&str])] = &[
        ("dana", &["dana.id"]),
        ("ovo", &["ovo.id"]),
        ("gopay", &["gopay.co.id", "gojek.com"]),
        ("shopeepay", &["shopee.co.id", "shopeepay.co.id"]),
        ("bca", &["bca.co.id", "klikbca.com"]),
        ("bri", &["bri.co.id"]),
        ("bni", &["bni.co.id"]),
        ("mandiri", &["bankmandiri.co.id", "livin.id"]),
        ("whatsapp", &["whatsapp.com", "whatsapp.net"]),
        ("telegram", &["telegram.org", "t.me"]),
        ("google", &["google.com", "google.co.id"]),
        ("netflix", &["netflix.com"]),
        ("paypal", &["paypal.com"]),
    ];
    for (brand, official) in BRANDS {
        if host.contains(brand)
            && !official
                .iter()
                .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
        {
            reasons.push(format!(
                "mengaku/mirip {brand} tapi domainnya bukan domain resmi {brand} ({})",
                official.join(", ")
            ));
        }
    }
    const SHORTENERS: &[&str] = &[
        "bit.ly",
        "tinyurl.com",
        "s.id",
        "t.co",
        "cutt.ly",
        "rebrand.ly",
        "shorturl.at",
        "rb.gy",
        "is.gd",
        "v.gd",
        "ow.ly",
        "buff.ly",
        "lnkd.in",
        "sourl.id",
        "shorten.id",
    ];
    if SHORTENERS.iter().any(|domain| host == *domain) {
        reasons.push("link pendek (shortener), tujuan aslinya disembunyikan".to_owned());
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        reasons.push("domainnya alamat IP, bukan nama situs".to_owned());
    }
    if host.contains("xn--") {
        reasons.push("domain punycode, bisa meniru huruf situs resmi".to_owned());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() >= 4 {
        reasons.push("subdomain bertumpuk, ciri situs samaran".to_owned());
    }
    if url.scheme() == "http" && BRANDS.iter().any(|(brand, _)| host.contains(brand)) {
        reasons.push("memakai http tanpa enkripsi untuk situs keuangan/akun".to_owned());
    }
    reasons
}

/// Anti-virtex: abnormal stacked combining marks / invisible unicode
/// floods that lag or crash renderers. Normal accented text passes.
pub fn is_virtex(text: &str) -> bool {
    let mut combining_run = 0usize;
    let mut combining = 0usize;
    let mut invisible = 0usize;
    let mut total = 0usize;
    for c in text.chars() {
        total += 1;
        let code = c as u32;
        let is_combining = (0x300..=0x36f).contains(&code)
            || (0x1ab0..=0x1aff).contains(&code)
            || (0x1dc0..=0x1dff).contains(&code)
            || (0x20d0..=0x20ff).contains(&code)
            || (0xfe20..=0xfe2f).contains(&code);
        if is_combining {
            combining += 1;
            combining_run += 1;
            if combining_run >= 8 {
                return true;
            }
        } else {
            combining_run = 0;
        }
        if disguises(c) || code == 0x034f || (0xe0000..=0xe01ef).contains(&code) {
            invisible += 1;
        }
    }
    total > 200 && (combining * 3 > total || invisible * 2 > total)
        || invisible > 100
        || combining > 300
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_cannot_hide_their_extension() {
        assert_eq!(plain_file_name("invoice\u{202E}fdp.scr"), "invoice_fdp.scr");
        assert_eq!(
            plain_file_name("a\u{2066}b\u{200F}c\u{FEFF}\u{200B}.pdf"),
            "a_b_c__.pdf"
        );
        assert_eq!(plain_file_name("tab\there.txt"), "tab_here.txt");
        // Joiners belong to scripts and emoji sequences, not disguises.
        let joined = "می\u{200C}خواهم 👩\u{200D}💻.pdf";
        assert_eq!(plain_file_name(joined), joined);
        assert!(external_url("https://example.com/\u{202E}fdp.exe").is_none());
        assert!(preview_url("example.com/\u{2067}x").is_none());
    }

    #[test]
    fn pdf_caution_needs_a_real_embedded_file_not_the_word() {
        assert!(!pdf_has_embedded_file("%PDF text about /EmbeddedFile here"));
        assert!(!pdf_has_embedded_file("%PDF /FontFile2 stream"));
        assert!(pdf_has_embedded_file("<< /Type /EmbeddedFile /Length 3 >>"));
        assert!(pdf_has_embedded_file("/Names << /EmbeddedFiles << >> >>"));
        assert!(pdf_has_embedded_file("/EF << /F 12 0 R >>"));
    }

    #[test]
    fn first_link_trims_punctuation() {
        assert_eq!(
            first_link("see https://ex.com/a, ok?").as_deref(),
            Some("https://ex.com/a")
        );
        assert_eq!(
            first_link("(https://ex.com/a)").as_deref(),
            Some("https://ex.com/a")
        );
        let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        assert_eq!(first_link(wiki).as_deref(), Some(wiki));
        assert_eq!(
            first_link("(see https://en.wikipedia.org/wiki/Rust_(programming_language))")
                .as_deref(),
            Some(wiki)
        );
        assert_eq!(
            first_link("(https://en.wikipedia.org/wiki/Rust_(programming_language)).").as_deref(),
            Some(wiki)
        );
        assert_eq!(
            first_link("https://ex.com/a). Next").as_deref(),
            Some("https://ex.com/a")
        );
        assert_eq!(first_link("no link here"), None);
    }

    #[test]
    fn call_links_are_recognised_and_nothing_else() {
        let token = "AbCdEf1234567890";
        assert_eq!(
            call_link(&format!("https://call.whatsapp.com/voice/{token}")),
            Some((token.to_owned(), false))
        );
        assert_eq!(
            call_link(&format!("https://call.whatsapp.com/audio/{token}?utm=1")),
            Some((token.to_owned(), false))
        );
        assert_eq!(
            call_link(&format!("https://CALL.whatsapp.com/video/{token}/")),
            Some((token.to_owned(), true))
        );
        for link in [
            "https://call.whatsapp.com/",
            "https://call.whatsapp.com/voice/",
            "https://call.whatsapp.com/voice/short",
            "https://call.whatsapp.com/screen/AbCdEf1234567890",
            "https://call.whatsapp.com.evil.example/voice/AbCdEf1234567890",
            "https://call.whatsapp.com/voice/AbCdEf1234567890/extra",
            "https://call.whatsapp.com/voice/AbCd%20Ef1234567890",
            "https://chat.whatsapp.com/AbCdEf1234567890",
            "whatsapp://call.whatsapp.com/voice/AbCdEf1234567890",
        ] {
            assert_eq!(call_link(link), None, "{link}");
        }
    }

    #[test]
    fn group_invite_links_are_recognised_and_nothing_else() {
        let code = "AbCdEf1234567890XyZ";
        for link in [
            format!("https://chat.whatsapp.com/{code}"),
            format!("https://www.chat.whatsapp.com/{code}"),
            format!("https://chat.whatsapp.com/invite/{code}"),
            format!("http://CHAT.whatsapp.com/{code}/"),
            format!("https://chat.whatsapp.com/{code}?utm=1"),
            format!("chat.whatsapp.com/{code}"),
            format!("www.chat.whatsapp.com/{code}"),
            format!("whatsapp://chat/?code={code}"),
            format!("whatsapp://chat/?code=https%3A%2F%2Fchat.whatsapp.com%2F{code}"),
            format!("whatsapp://chat/?code=https://chat.whatsapp.com/{code}"),
            format!("whatsapp://chat?code={code}"),
            format!("whatsapp-send://chat?code={code}"),
            format!("whatsapp://invite/{code}"),
        ] {
            assert_eq!(group_invite_code(&link).as_deref(), Some(code), "{link}");
        }
        for link in [
            "https://chat.whatsapp.com/",
            "https://chat.whatsapp.com/short",
            "https://evil.example/AbCdEf1234567890XyZ",
            "https://chat.whatsapp.com.evil.example/AbCdEf1234567890XyZ",
            "https://chat.whatsapp.com/AbCdEf1234567890XyZ/extra",
            "https://chat.whatsapp.com/AbCd-Ef1234567890XyZ",
            "whatsapp://chat.whatsapp.com/AbCdEf1234567890XyZ",
            "whatsapp://chat/?code=https://evil.example/AbCdEf1234567890XyZ",
            "whatsapp://chat/?code=https%3A%2F%2Fevil.example%2FAbCdEf1234567890XyZ",
        ] {
            assert_eq!(group_invite_code(link), None, "{link}");
        }
    }

    #[test]
    fn previews_and_actions_reject_desktop_handlers() {
        for value in [
            "file:///tmp/example",
            "ms-appinstaller://example",
            "javascript:alert(1)",
            "data:text/html,example",
            "shell:AppsFolder",
            "https:\\example.com",
            "https://example.com\n",
            "mailto:test@example.com",
        ] {
            assert_eq!(preview_url(value), None, "{value}");
            if !value.starts_with("mailto:") {
                assert_eq!(external_url(value), None, "{value}");
            }
        }
        assert_eq!(
            preview_url("example.com/page"),
            Some("https://example.com/page".into())
        );
        assert_eq!(
            preview_url("HTTPS://example.com"),
            Some("https://example.com/".into())
        );
        assert_eq!(
            external_url("mailto:test@example.com"),
            Some("mailto:test@example.com".into())
        );
    }

    #[test]
    fn only_supported_raster_images_open_in_the_native_preview() {
        for name in [
            "photo.JPG",
            "photo.jpeg",
            "photo.png",
            "photo.webp",
            "photo.gif",
        ] {
            assert!(can_preview_image(Path::new(name)), "{name}");
        }
        for name in [
            "photo.bmp",
            "photo.heic",
            "photo.avif",
            "photo.jpg.exe",
            "photo",
        ] {
            assert!(!can_preview_image(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn only_recognized_document_and_media_extensions_can_launch() {
        for name in ["photo.JPG", "document.pdf", "voice.ogg", "sheet.xlsx"] {
            assert!(can_open_attachment(Path::new(name)), "{name}");
        }
        for name in [
            "invoice.pdf.exe",
            "setup.msi",
            "script.ps1",
            "script.js",
            "script.bat",
            "script.cmd",
            "script.vbs",
            "screen.scr",
            "link.lnk",
            "link.url",
            "app.desktop",
            "app.AppImage",
            "app.app",
            "script.command",
            "no-extension",
            "macro.docm",
            "file.pdf ",
            "file.pdf:payload.exe",
            "file.unknown",
        ] {
            assert!(!can_open_attachment(Path::new(name)), "{name}");
        }
    }
}
