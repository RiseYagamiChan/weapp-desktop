//! Instant View: clean in-app article reader (Telegram-style).
//! Fetches the page, strips scripts/ads/navigation, and keeps the
//! title, source, hero image, and article paragraphs. No scripts run.
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Article {
    pub url: String,
    pub title: String,
    pub source: String,
    pub author: Option<String>,
    pub date: Option<String>,
    pub hero: Option<String>,
    pub hero_bytes: Option<Vec<u8>>,
    pub paragraphs: Vec<String>,
}

pub enum State {
    Loading(String),
    Ready(Box<Article>),
    Failed(String),
}

pub struct Viewer {
    pub state: State,
    rx: Option<Receiver<Result<Article, String>>>,
}

impl Viewer {
    pub fn open(url: String) -> Self {
        if let Some(article) = cache().lock().unwrap().get(&url).cloned() {
            return Self {
                state: State::Ready(Box::new(article)),
                rx: None,
            };
        }
        let (tx, rx): (Sender<Result<Article, String>>, _) = std::sync::mpsc::channel();
        let target = url.clone();
        std::thread::spawn(move || {
            let result = fetch(&target);
            if let Ok(article) = &result {
                cache()
                    .lock()
                    .unwrap()
                    .insert(target.clone(), article.clone());
            }
            let _ = tx.send(result);
        });
        Self {
            state: State::Loading(url),
            rx: Some(rx),
        }
    }
    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            if let Ok(result) = rx.try_recv() {
                self.state = match result {
                    Ok(article) => State::Ready(Box::new(article)),
                    Err(url) => State::Failed(url),
                };
                self.rx = None;
            }
        }
    }
    pub fn url(&self) -> &str {
        match &self.state {
            State::Loading(url) | State::Failed(url) => url,
            State::Ready(article) => &article.url,
        }
    }
}

fn cache() -> &'static Mutex<HashMap<String, Article>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Article>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fetch(url: &str) -> Result<Article, String> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36");
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|_| url.to_owned())?;
    let html = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(|_| url.to_owned())?;
    let mut article = extract(&html, url).ok_or_else(|| url.to_owned())?;
    // egui has no HTTP image loader here, so fetch hero bytes ourselves.
    if let Some(hero) = article.hero.clone() {
        if let Ok(resp) = client.get(&hero).header("Referer", url).send().and_then(|r| r.error_for_status()) {
            if let Ok(bytes) = resp.bytes() {
                if bytes.len() > 1024 && bytes.len() < 15_000_000 {
                    article.hero_bytes = Some(bytes.to_vec());
                }
            }
        }
    }
    Ok(article)
}

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("&#") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 2..];
        let end = tail.find(';').unwrap_or(0);
        let code = &tail[..end.min(tail.len())];
        let ch = code.strip_prefix(['x', 'X'])
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .or_else(|| code.parse::<u32>().ok())
            .and_then(char::from_u32);
        match ch {
            Some(c) => { out.push(c); rest = &tail[end + 1..]; }
            None => { out.push_str("&#"); rest = tail; }
        }
    }
    out.push_str(rest);
    let s = &out;
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn meta(html: &str, key: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    for needle in [
        format!("property=\"{key}\""),
        format!("name=\"{key}\""),
        format!("property='{key}'"),
        format!("name='{key}'"),
    ] {
        if let Some(pos) = lower.find(&needle) {
            let start = lower[..pos].rfind('<').unwrap_or(pos);
            let end = lower[pos..].find('>').map(|e| pos + e).unwrap_or(html.len());
            let tag = &html[start..end];
            for attr in ["content=\"", "content='"] {
                if let Some(s) = tag.find(attr) {
                    let rest = &tag[s + attr.len()..];
                    let quote = attr.chars().last().unwrap();
                    if let Some(e) = rest.find(quote) {
                        let value = decode(&rest[..e]).trim().to_owned();
                        if !value.is_empty() {
                            return Some(value);
                        }
                    }
                }
            }
        }
    }
    None
}

fn between<'a>(html: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = html.to_ascii_lowercase().find(open)? + open.len();
    let end = html[start..].to_ascii_lowercase().find(close)? + start;
    Some(&html[start..end])
}

fn clean_paragraph(text: &str) -> Option<String> {
    let mut t = text.trim().trim_start_matches(['⚠', '•', '|', ' ']).trim().to_owned();
    for junk in ["**", "__", "``"] { t = t.replace(junk, ""); }
    let lower = t.to_ascii_lowercase();
    const JUNK: &[&str] = &["tautan telah disalin", "link telah disalin", "bagikan artikel",
        "share artikel", "baca juga", "lihat juga", "simak juga", "scroll untuk melanjutkan",
        "advertisement", "iklan -", "dapatkan update berita", "follow whatsapp channel",
        "ikuti whatsapp channel", "klik di sini untuk", "sumber:", "editor:"];
    if JUNK.iter().any(|j| lower.contains(j)) { return None; }
    // Caption merged into paragraph: cut at Foto:/Ilustrasi markers.
    for marker in [" (Foto:", " Foto:", " (Ilustrasi", " Ilustrasi:"] {
        if let Some(pos) = t.find(marker) {
            if pos > 60 { t.truncate(pos); } else { return None; }
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (t.chars().count() >= 40).then_some(t)
}

pub fn extract(html: &str, url: &str) -> Option<Article> {
    let title = meta(html, "og:title")
        .or_else(|| between(html, "<title", "</title>").map(|t| strip_tags(&format!("<x{t}"))))
        .filter(|t| !t.is_empty())?;
    let source = meta(html, "og:site_name").unwrap_or_else(|| {
        url.split("://")
            .nth(1)
            .unwrap_or(url)
            .split('/')
            .next()
            .unwrap_or_default()
            .trim_start_matches("www.")
            .to_owned()
    });
    // Prefer <article>/<main> body, else whole page; drop noisy blocks.
    let body = between(html, "<article", "</article>")
        .or_else(|| between(html, "<main", "</main>"))
        .unwrap_or(html);
    let mut cleaned = body.to_owned();
    for tag in ["script", "style", "nav", "footer", "header", "aside", "form", "noscript", "figure", "figcaption", "button", "svg", "iframe"] {
        loop {
            let lower = cleaned.to_ascii_lowercase();
            let Some(start) = lower.find(&format!("<{tag}")) else { break };
            let Some(end_rel) = lower[start..].find(&format!("</{tag}>")) else { break };
            let end = start + end_rel + tag.len() + 3;
            cleaned.replace_range(start..end.min(cleaned.len()), " ");
        }
    }
    let mut paragraphs = Vec::new();
    let lower = cleaned.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<p") {
        let start = pos + rel;
        let Some(gt) = cleaned[start..].find('>') else { break };
        let content_start = start + gt + 1;
        let Some(end_rel) = lower[content_start..].find("</p>") else { break };
        let raw = strip_tags(&cleaned[content_start..content_start + end_rel]);
        if let Some(text) = clean_paragraph(&raw).filter(|t| !paragraphs.contains(t)) {
            paragraphs.push(text);
        }
        pos = content_start + end_rel + 4;
        if paragraphs.len() >= 120 {
            break;
        }
    }
    let total: usize = paragraphs.iter().map(|p| p.chars().count()).sum();
    if total < 280 {
        return None;
    }
    Some(Article {
        url: url.to_owned(),
        title,
        source,
        author: meta(html, "author").or_else(|| meta(html, "article:author")),
        date: meta(html, "article:published_time")
            .map(|d| d.chars().take(10).collect()),
        hero: meta(html, "og:image").or_else(|| meta(html, "twitter:image")),
        hero_bytes: None,
        paragraphs,
    })
}

/// First http(s) URL in text/caption (status link preview).
pub fn find_url(text: &str) -> Option<String> {
    let start = text.find("http://").or_else(|| text.find("https://"))?;
    let url: String = text[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '"' && *c != '<')
        .collect();
    Some(url.trim_end_matches(['.', ',', ')', ']']).to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn extracts_article() {
        let html = "<html><head><title>T</title><meta property=\"og:title\" content=\"Judul\">\
        <meta property=\"og:site_name\" content=\"Situs\"></head><body><nav>menu</nav><article>\
        <p>Paragraf pertama yang cukup panjang untuk lolos saringan ekstraksi artikel ini ya.</p>\
        <p>Paragraf kedua juga cukup panjang supaya total teksnya melewati batas minimalnya.</p>\
        <p>Paragraf ketiga menutup artikel dengan isi yang tetap panjang dan jelas terbaca.</p>\
        <p>Paragraf keempat menambah isi agar total karakter artikel cukup untuk ditampilkan.</p>\
        </article><script>alert(1)</script></body></html>";
        let a = super::extract(html, "https://example.com/a").unwrap();
        assert_eq!(a.title, "Judul");
        assert_eq!(a.paragraphs.len(), 4);
        assert!(super::clean_paragraph("⚠ Tautan telah disalin ke clipboard anda sekarang juga ya").is_none());
        assert_eq!(super::decode("a &#8212; b &#x2014; c"), "a — b — c");
    }
}

/// Reader window over the app, Telegram Instant View style.
pub fn show(app: &mut crate::app::App, ctx: &egui::Context) {
    let Some(viewer) = &mut app.instant_view else { return };
    viewer.poll();
    let palette = app.palette;
    let mut close = false;
    let mut open_original: Option<String> = None;
    let screen = ctx.content_rect();
    let default_size = egui::vec2(640.0_f32.min(screen.width() - 32.0), 760.0_f32.min(screen.height() - 32.0));
    egui::Window::new(egui::RichText::new("⚡ Instant View").size(13.0).strong())
        .id(egui::Id::unique("instant-view-window"))
        .collapsible(false)
        .movable(true)
        .resizable(true)
        .default_size(default_size)
        .default_pos(screen.center() - default_size / 2.0)
        .min_size([360.0, 420.0])
        .frame(
            egui::Frame::new()
                .fill(palette.window)
                .corner_radius(12.0)
                .inner_margin(egui::Margin::symmetric(14, 8)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("✕").clicked() {
                        close = true;
                    }
                    if ui.button("Buka aslinya").clicked() {
                        open_original = Some(viewer.url().to_owned());
                    }
                });
            });
            ui.separator();
            match &viewer.state {
                State::Loading(_) => {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.label("Memuat artikel…");
                    });
                }
                State::Failed(_) => {
                    ui.add_space(30.0);
                    ui.label("Artikel ini tidak bisa ditampilkan sebagai Instant View. Buka aslinya di browser ya.");
                }
                State::Ready(article) => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(&article.source)
                                .size(13.0)
                                .strong()
                                .color(palette.accent),
                        );
                        ui.label(
                            egui::RichText::new(&article.title)
                                .size(26.0)
                                .strong()
                                .color(palette.text),
                        );
                        let byline = [article.author.clone(), article.date.clone()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if !byline.is_empty() {
                            ui.label(
                                egui::RichText::new(byline)
                                    .size(13.0)
                                    .color(palette.secondary),
                            );
                        }
                        if let Some(bytes) = &article.hero_bytes {
                            ui.add_space(8.0);
                            ui.add(
                                egui::Image::from_bytes(
                                    format!("bytes://instant-hero-{}", article.url),
                                    bytes.clone(),
                                )
                                .max_width(ui.available_width())
                                .corner_radius(10.0),
                            );
                        }
                        ui.add_space(10.0);
                        for paragraph in &article.paragraphs {
                            ui.label(
                                egui::RichText::new(paragraph)
                                    .size(16.0)
                                    .color(palette.text),
                            );
                            ui.add_space(10.0);
                        }
                    });
                }
            }
        });
    if close {
        app.instant_view = None;
    }
    if let Some(url) = open_original {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
}

/// Repost editor: caption editable/removable before sending to own status.
pub fn repost_show(app: &mut crate::app::App, ctx: &egui::Context) {
    let Some((id, caption)) = &mut app.repost_status else { return };
    let id = id.clone();
    let mut send = false;
    let mut cancel = false;
    egui::Window::new("Repost status")
        .collapsible(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([420.0, 240.0])
        .show(ctx, |ui| {
            ui.label("Caption untuk status kamu (boleh diubah atau dihapus):");
            ui.add(egui::TextEdit::multiline(caption).desired_rows(4).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                if ui.button("Repost ke status saya").clicked() {
                    send = true;
                }
                if ui.button("Batal").clicked() {
                    cancel = true;
                }
            });
        });
    if cancel {
        app.repost_status = None;
    }
    if send {
        let caption = app.repost_status.take().map(|(_, c)| c).unwrap_or_default();
        app.confirm_repost(&id, caption);
    }
}
