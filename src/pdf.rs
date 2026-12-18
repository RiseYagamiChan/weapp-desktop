//! PDF documents inside We-App: rendering a received PDF's pages as
//! they really look, finding PDFs on this computer for the composer's
//! `@pdf` picker, and recognising that command in the composer.
//!
//! Pages render with hayro, a pure-Rust PDF rasteriser, so layout,
//! tables, pictures and scanned pages survive — the leger table Wynne
//! opened used to come up empty because the viewer only extracted text
//! (pdf-extract) and that page's text layer was unreadable to it. Text
//! extraction stays as the fallback for a page hayro cannot render, and
//! Save / Open externally stay beside the page either way.

use std::path::{Path, PathBuf};

/// Whether `path` names a PDF by its extension.
pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// Whether a document message is a PDF, by file name or downloaded path.
pub fn is_pdf_document(file_name: &str, path: Option<&Path>) -> bool {
    is_pdf_path(Path::new(file_name)) || path.is_some_and(is_pdf_path)
}

/// The text of every page of the PDF at `path`, in order. A page with no
/// extractable text (a scan, a picture) comes back empty rather than
/// failing the whole document.
pub fn extract_pages(path: &Path) -> Result<Vec<String>, String> {
    pdf_extract::extract_text_by_pages(path)
        .map(|pages| {
            pages
                .into_iter()
                .map(|page| page.trim().to_owned())
                .collect()
        })
        .map_err(|error| error.to_string())
}

/// One PDF the `@pdf` picker can attach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// Last modified, unix seconds; 0 when the filesystem does not say.
    pub modified: i64,
}

/// How deep under each root the picker looks. Downloads folders nest a
/// little (a browser's subfolder, an unzipped archive); a whole home
/// directory walk would take far longer than a picker may.
const MAX_DEPTH: usize = 4;
/// Files examined before the search stops, however many roots there are.
const MAX_VISITED: usize = 20_000;
/// Matches kept, newest first.
pub const MAX_RESULTS: usize = 50;

/// The folders `@pdf` searches: the person's Downloads, Documents and
/// Desktop, the folder We-App downloads into when one is set, and the
/// app's own media cache where received documents land. Duplicates and
/// missing folders are dropped.
pub fn search_roots(download_folder: Option<&Path>, media_cache: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_dir() && !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(dirs) = directories::UserDirs::new() {
        for dir in [dirs.download_dir(), dirs.document_dir(), dirs.desktop_dir()] {
            if let Some(dir) = dir {
                push(dir.to_path_buf());
            }
        }
    }
    if let Some(folder) = download_folder {
        push(folder.to_path_buf());
    }
    push(media_cache.to_path_buf());
    roots
}

/// PDFs under `roots` whose name holds every word of `query`
/// (case-insensitive; an empty query lists them all), newest first.
/// Bounded by [`MAX_DEPTH`], [`MAX_VISITED`] and [`MAX_RESULTS`], and
/// never follows a symlinked folder, so a link loop cannot hang it.
pub fn search(roots: &[PathBuf], query: &str) -> Vec<Found> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.to_lowercase())
        .collect();
    let mut found: Vec<Found> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|root| (root.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_VISITED {
                break;
            }
            let path = entry.path();
            // `file_type` does not follow links: a symlinked folder is
            // neither entered nor listed, a symlinked PDF still counts.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !is_pdf_path(&path) || seen.contains(&path) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if !words.iter().all(|word| lower.contains(word)) {
                continue;
            }
            let metadata = entry.metadata().ok();
            seen.push(path.clone());
            found.push(Found {
                path,
                name,
                size: metadata.as_ref().map_or(0, |meta| meta.len()),
                modified: metadata
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_secs() as i64),
            });
        }
        if visited > MAX_VISITED {
            break;
        }
    }
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    found.truncate(MAX_RESULTS);
    found
}

/// An `@pdf` command in the composer: `@pdf` alone, or `@pdf` and the
/// words after it up to the cursor, which search the picker's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Byte offset of the `@`.
    pub start: usize,
    /// Byte offset just past the command (the cursor, or the text's end).
    pub end: usize,
    /// The search words after `@pdf`, trimmed.
    pub query: String,
}

/// The `@pdf` command the cursor sits in, if any. The `@` must start the
/// text or follow whitespace, so an address like `a@pdf.com` and a group
/// mention never trigger it; the command runs to the cursor, so text
/// typed after it (a caption written first) is left alone. A newline
/// ends it: the command is one line's business.
pub fn command_at(text: &str, cursor_chars: usize) -> Option<Command> {
    let cursor = text
        .char_indices()
        .nth(cursor_chars)
        .map_or(text.len(), |(at, _)| at);
    let before = &text[..cursor];
    // The last `@pdf` the cursor could still be inside: search backwards
    // from the cursor so a finished command earlier in the text, with
    // the cursor moved past it, does not reopen the picker.
    let lower = before.to_lowercase();
    let mut search_from = lower.len();
    loop {
        let at = lower[..search_from].rfind("@pdf")?;
        // Lowercasing can change a character's byte length; an offset
        // that does not land on a boundary of the original is not one.
        if !before.is_char_boundary(at) || !before.is_char_boundary(at + 4) {
            if at == 0 {
                return None;
            }
            search_from = at;
            continue;
        }
        let standalone = at == 0
            || before[..at]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_whitespace());
        let rest = &before[at + 4..];
        // `@pdf` must end the word: `@pdfx` is somebody's mention, and
        // `@pdf,` is punctuation the person typed, not a search.
        let word_ends = rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|character| character.is_whitespace());
        if standalone && word_ends && !rest.contains('\n') {
            return Some(Command {
                start: at,
                end: cursor,
                query: rest.trim().to_owned(),
            });
        }
        if at == 0 {
            return None;
        }
        search_from = at;
    }
}

/// The composer text with `command` taken out, for when a PDF is picked:
/// what remains is the caption. The gap the command leaves collapses to
/// one space, and the ends are trimmed only where the command touched
/// them, so a caption's own spacing survives.
pub fn without_command(text: &str, command: &Command) -> String {
    let before = &text[..command.start];
    let after = &text[command.end..];
    // "@pdf rapor" at the start leaves " caption"; "halo @pdf rapor"
    // with a caption after it leaves "halo  caption". The join takes
    // one space; the caption's own spacing elsewhere survives.
    let after = if before.ends_with(' ') && after.starts_with(' ') {
        &after[1..]
    } else {
        after
    };
    format!("{before}{after}").trim().to_owned()
}

/// Renders one page of the PDF in `bytes` to an RGBA image, the page
/// as it really looks. White behind it, as paper. A page hayro chokes
/// on (it is young, and PDFs are hostile) comes back as an error for
/// the text fallback, never a crash: the render runs inside
/// `catch_unwind` on the viewer's own thread.
pub fn render_page(bytes: &[u8], page: usize) -> Result<egui::ColorImage, String> {
    let owned = bytes.to_vec();
    let rendered = std::panic::catch_unwind(move || {
        let pdf = hayro::hayro_syntax::Pdf::new(owned).map_err(|error| format!("{error:?}"))?;
        let pages = pdf.pages();
        let page = pages.get(page).ok_or("no such page")?;
        let (width, _height) = page.render_dimensions();
        // About 1600px across: crisp at the viewer's width and zoomed
        // in a step, without a huge bitmap for a poster-sized page.
        let scale = if width > 0.0 {
            (1600.0 / width).clamp(1.0, 3.0)
        } else {
            2.0
        };
        let cache = hayro::RenderCache::new();
        let pixmap = hayro::render(
            page,
            &cache,
            &hayro::hayro_interpret::InterpreterSettings::default(),
            &hayro::RenderSettings::default(),
            &hayro::PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        let size = [usize::from(pixmap.width()), usize::from(pixmap.height())];
        if size[0] == 0 || size[1] == 0 {
            return Err("the page rendered empty".to_owned());
        }
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            size,
            pixmap.data_as_u8_slice(),
        ))
    });
    match rendered {
        Ok(answer) => answer,
        Err(_) => Err("the renderer stopped on this page".to_owned()),
    }
}

/// One piece of a page's text and where it sits, as fractions of the
/// page's rendered size (0..1), so the viewer can paint a highlight
/// over the rendered page at any zoom and copy what was swept.
/// Wynne asked for highlight + Ctrl+C on the rendered page itself
/// (2026-12-18); the page is a picture, so this layer is what makes
/// its words selectable.
#[derive(Clone, Debug, PartialEq)]
pub struct TextGlyph {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Collects a page's glyphs while hayro interprets it: the same pass
/// that renders the page, so a leger whose text layer pdf-extract
/// cannot read still gives up its words with their places.
struct GlyphCollector {
    glyphs: Vec<TextGlyph>,
    page_width: f64,
    page_height: f64,
}

impl hayro::hayro_interpret::Device<'_> for GlyphCollector {
    fn draw_path(
        &mut self,
        _path: &hayro::kurbo::BezPath,
        _props: hayro::hayro_interpret::DrawProps<'_>,
        _draw_mode: &hayro::hayro_interpret::DrawMode,
    ) {
    }
    fn push_clip_path(&mut self, _clip_path: &hayro::hayro_interpret::ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _opacity: f32,
        _mask: Option<hayro::hayro_interpret::SoftMask<'_>>,
        _blend_mode: hayro::hayro_interpret::BlendMode,
        _isolated: bool,
        _knockout: bool,
    ) {
    }
    fn draw_glyph_run(
        &mut self,
        glyph_run: &hayro::hayro_interpret::font::GlyphRun<'_, '_>,
        props: hayro::hayro_interpret::DrawProps<'_>,
        draw_mode: &hayro::hayro_interpret::DrawMode,
    ) {
        if matches!(draw_mode, hayro::hayro_interpret::DrawMode::Invisible) {
            return;
        }
        let glyphs = glyph_run.glyphs();
        for (at, glyph) in glyphs.iter().enumerate() {
            let Some(text) = glyph.as_unicode().map(|text| match text {
                hayro::hayro_interpret::hayro_cmap::BfString::Char(character) => {
                    character.to_string()
                }
                hayro::hayro_interpret::hayro_cmap::BfString::String(text) => text,
            }) else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            // Where the glyph lands on the rendered page: the run's
            // transform carries it into page space, the glyph's own
            // places it in the run. Coefficients are [a b c d e f];
            // e/f are the baseline origin and |d| * 1000 the font
            // size, as the renderer itself reads them.
            let transform = props.transform * glyph.transform();
            let [_, _, _, d, e, f] = transform.as_coeffs();
            let size = (d.abs() * 1000.0).max(1.0);
            // Width from the next glyph's origin in the same run;
            // the last glyph gets half its size, near enough for a
            // highlight.
            let width = glyphs
                .get(at + 1)
                .map(|next| {
                    let next = props.transform * next.transform();
                    (next.as_coeffs()[4] - e).abs()
                })
                .filter(|width| *width > 0.1 && *width < size * 3.0)
                .unwrap_or(size * 0.55);
            self.glyphs.push(TextGlyph {
                text,
                x: (e / self.page_width) as f32,
                // Baseline to box top: most of the glyph sits above it.
                y: ((f - size * 0.85) / self.page_height) as f32,
                width: (width / self.page_width) as f32,
                height: (size * 1.05 / self.page_height) as f32,
            });
        }
    }
    fn draw_image(
        &mut self,
        _image: hayro::hayro_interpret::Image<'_, '_>,
        _props: hayro::hayro_interpret::ImageDrawProps<'_>,
    ) {
    }
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// The positioned text of one page, through hayro's interpreter.
fn page_glyphs(pdf: &hayro::hayro_syntax::Pdf, page: usize) -> Vec<TextGlyph> {
    use hayro::hayro_interpret::TransformExt;
    let pages = pdf.pages();
    let Some(page) = pages.get(page) else {
        return Vec::new();
    };
    let (width, height) = page.render_dimensions();
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let cache = hayro::hayro_interpret::InterpreterCache::new();
    let mut context = hayro::hayro_interpret::Context::new(
        page.initial_transform(true).to_kurbo(),
        hayro::kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        &cache,
        page.xref(),
        hayro::hayro_interpret::InterpreterSettings::default(),
    );
    let mut collector = GlyphCollector {
        glyphs: Vec::new(),
        page_width: f64::from(width),
        page_height: f64::from(height),
    };
    hayro::hayro_interpret::interpret_page(page, &mut context, &mut collector);
    collector.glyphs
}

/// A page's glyphs as reading-order text: lines by their height on
/// the page, words by the gaps between them. A table keeps its rows,
/// which is what Wynnie needs to answer about a leger.
pub fn glyphs_to_text(glyphs: &[TextGlyph]) -> String {
    let mut order: Vec<&TextGlyph> = glyphs.iter().collect();
    order.sort_by(|a, b| {
        a.y.partial_cmp(&b.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut text = String::new();
    let mut line_y: Option<f32> = None;
    let mut line_end = 0.0f32;
    for glyph in order {
        match line_y {
            None => {}
            Some(y) if (glyph.y - y).abs() > glyph.height * 0.6 => {
                text.push('\n');
                line_end = 0.0;
            }
            Some(_) if glyph.x > line_end + glyph.height * 0.18 && !text.ends_with(' ') => {
                text.push(' ');
            }
            _ => {}
        }
        if line_y.is_none_or(|y| (glyph.y - y).abs() > glyph.height * 0.6) {
            line_y = Some(glyph.y);
        }
        text.push_str(&glyph.text);
        line_end = line_end.max(glyph.x + glyph.width);
    }
    text
}

/// The whole document's text for Wynnie, page by page through the
/// glyph layer, with pdf-extract as the fallback when a page gives
/// the interpreter nothing. Bounded: a huge document must not hang
/// the viewer, and the prompt caps the text anyway.
pub fn document_text(bytes: &[u8], path: &Path) -> String {
    const MAX_PAGES: usize = 60;
    let owned = bytes.to_vec();
    let gathered = std::panic::catch_unwind(move || {
        let pdf = hayro::hayro_syntax::Pdf::new(owned).ok()?;
        let count = pdf.pages().len().min(MAX_PAGES);
        let mut text = String::new();
        for page in 0..count {
            let page_text = glyphs_to_text(&page_glyphs(&pdf, page));
            if !page_text.trim().is_empty() {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&page_text);
            }
        }
        Some(text)
    });
    match gathered {
        Ok(Some(text)) if !text.trim().is_empty() => text,
        _ => extract_pages(path)
            .map(|pages| pages.join("\n\n"))
            .unwrap_or_default(),
    }
}

/// How many pages the PDF in `bytes` has.
pub fn page_count(bytes: &[u8]) -> Result<usize, String> {
    hayro::hayro_syntax::Pdf::new(bytes.to_vec())
        .map(|pdf| pdf.pages().len())
        .map_err(|error| format!("{error:?}"))
}

/// A PDF open in the viewer. Pages render on a thread of their own:
/// a heavy page must not freeze the window while it draws.
pub struct Viewer {
    pub path: PathBuf,
    pub name: String,
    /// The page on screen, 0-based.
    pub page: usize,
    /// Page zoom, 1.0 fits the viewer's width.
    pub zoom: f32,
    /// Pages in the document; `None` until the file is read.
    pub count: Option<Result<usize, String>>,
    /// The rendered page on screen, and which page it is.
    pub image: Option<(usize, egui::ColorImage)>,
    /// Its texture, made by the view from `image`.
    pub texture: Option<(usize, egui::TextureHandle)>,
    /// Why the page on screen did not render, when it did not.
    pub render_error: Option<String>,
    /// Text fallback, extracted only when a render fails.
    pub pages: Option<Result<Vec<String>, String>>,
    /// The positioned text of the page on screen, for highlight +
    /// Ctrl+C over the rendered page.
    pub text_layer: Option<(usize, Vec<TextGlyph>)>,
    /// The swept selection as glyph indices (anchor, head) into the
    /// page's text layer.
    pub selection: Option<(usize, usize)>,
    /// A text sweep is in progress (a drag that started on words,
    /// as opposed to a drag on empty page, which pans).
    pub selecting: bool,
    /// The document's text for Wynnie; `None` until read.
    pub doc_text: Option<String>,
    /// Wynnie beside the page.
    pub wynnie: crate::gemini::DocPanel,
    /// Where the page is panned to, kept so a manual drag and the
    /// scroll bars agree.
    pub scroll_offset: [f32; 2],
    bytes: Option<std::sync::Arc<Vec<u8>>>,
    requested: Option<usize>,
    answer: Option<
        std::sync::mpsc::Receiver<(
            usize,
            Result<usize, String>,
            Result<egui::ColorImage, String>,
            std::sync::Arc<Vec<u8>>,
            Vec<TextGlyph>,
            Option<String>,
        )>,
    >,
    text_answer: Option<std::sync::mpsc::Receiver<Result<Vec<String>, String>>>,
}

impl Viewer {
    pub fn open(path: PathBuf, name: String) -> Self {
        let mut viewer = Self {
            path,
            name,
            page: 0,
            zoom: 1.0,
            count: None,
            image: None,
            texture: None,
            render_error: None,
            pages: None,
            text_layer: None,
            selection: None,
            selecting: false,
            doc_text: None,
            wynnie: crate::gemini::DocPanel::default(),
            scroll_offset: [0.0, 0.0],
            bytes: None,
            requested: None,
            answer: None,
            text_answer: None,
        };
        viewer.request_page();
        viewer
    }

    /// Asks the render thread for the page on screen, once per page.
    fn request_page(&mut self) {
        if self.requested == Some(self.page) {
            return;
        }
        self.requested = Some(self.page);
        let (sender, answer) = std::sync::mpsc::channel();
        self.answer = Some(answer);
        let page = self.page;
        let path = self.path.clone();
        let held = self.bytes.clone();
        let need_doc_text = self.doc_text.is_none();
        std::thread::Builder::new()
            .name("pdf-render".to_owned())
            .spawn(move || {
                let bytes = match held {
                    Some(bytes) => bytes,
                    None => match std::fs::read(&path) {
                        Ok(bytes) => std::sync::Arc::new(bytes),
                        Err(error) => {
                            let _ = sender.send((
                                page,
                                Err(error.to_string()),
                                Err(error.to_string()),
                                std::sync::Arc::new(Vec::new()),
                                Vec::new(),
                                Some(String::new()),
                            ));
                            return;
                        }
                    },
                };
                let count = page_count(&bytes);
                let image = render_page(&bytes, page);
                // The text layer rides with the render, and the
                // document's text for Wynnie is read once, on this
                // thread, so opening the panel never freezes.
                let glyphs = {
                    let owned = bytes.to_vec();
                    std::panic::catch_unwind(move || {
                        hayro::hayro_syntax::Pdf::new(owned)
                            .map(|pdf| page_glyphs(&pdf, page))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default()
                };
                let doc_text = need_doc_text.then(|| document_text(&bytes, &path));
                let _ = sender.send((page, count, image, bytes, glyphs, doc_text));
            })
            .ok();
    }

    /// Takes a finished render, asks for the page on screen when it
    /// changed, and starts the text fallback when a render failed.
    /// Answers whether anything arrived this call.
    pub fn poll(&mut self) -> bool {
        let mut arrived = false;
        if let Some(answer) = &self.answer {
            match answer.try_recv() {
                Ok((page, count, image, bytes, glyphs, doc_text)) => {
                    self.count = Some(count);
                    if doc_text.is_some() {
                        self.doc_text = doc_text;
                    }
                    if page == self.page {
                        self.text_layer = Some((page, glyphs));
                        self.selection = None;
                        self.selecting = false;
                    }
                    if !bytes.is_empty() {
                        self.bytes = Some(bytes);
                    }
                    if page == self.page {
                        match image {
                            Ok(image) => {
                                self.image = Some((page, image));
                                self.texture = None;
                                self.render_error = None;
                            }
                            Err(error) => {
                                self.image = None;
                                self.texture = None;
                                self.render_error = Some(error);
                                self.request_text();
                            }
                        }
                    }
                    self.answer = None;
                    arrived = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.answer = None;
                    self.render_error = Some("the renderer stopped".to_owned());
                    self.request_text();
                    arrived = true;
                }
            }
        }
        if let Some(answer) = &self.text_answer {
            match answer.try_recv() {
                Ok(pages) => {
                    self.pages = Some(pages);
                    self.text_answer = None;
                    arrived = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pages = Some(Err("the reader stopped".to_owned()));
                    self.text_answer = None;
                    arrived = true;
                }
            }
        }
        // The reader turned the page: render the new one. The old
        // page's picture stays up until it lands, so turning pages
        // never flashes blank.
        if self.requested != Some(self.page) {
            self.request_page();
        }
        arrived
    }

    fn request_text(&mut self) {
        if self.pages.is_some() || self.text_answer.is_some() {
            return;
        }
        let (sender, answer) = std::sync::mpsc::channel();
        self.text_answer = Some(answer);
        let reading = self.path.clone();
        std::thread::Builder::new()
            .name("pdf-extract".to_owned())
            .spawn(move || {
                let _ = sender.send(extract_pages(&reading));
            })
            .ok();
    }

    pub fn page_count(&self) -> usize {
        match &self.count {
            Some(Ok(count)) => *count,
            _ => match &self.pages {
                Some(Ok(pages)) => pages.len(),
                _ => 0,
            },
        }
    }

    /// Whether a render or extraction is still on its way.
    pub fn busy(&self) -> bool {
        self.answer.is_some() || self.text_answer.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(text: &str) -> Option<Command> {
        command_at(text, text.chars().count())
    }

    #[test]
    fn pdf_names_are_recognised() {
        assert!(is_pdf_path(Path::new("rapor.PDF")));
        assert!(is_pdf_document("rapor.pdf", None));
        assert!(is_pdf_document("rapor", Some(Path::new("/tmp/rapor.pdf"))));
        assert!(!is_pdf_document("rapor.docx", None));
    }

    #[test]
    fn the_command_is_recognised_where_it_stands() {
        assert_eq!(
            command("@pdf"),
            Some(Command {
                start: 0,
                end: 4,
                query: String::new()
            })
        );
        assert_eq!(command("@pdf rapor kelas").unwrap().query, "rapor kelas");
        assert_eq!(command("@PDF Rapor").unwrap().query, "Rapor");
        let after = command("ini ya @pdf rapor").unwrap();
        assert_eq!((after.start, after.query.as_str()), (7, "rapor"));
        // Not an address, not a longer mention, not across a line.
        assert_eq!(command("kirim ke a@pdf.com"), None);
        assert_eq!(command("@pdfx halo"), None);
        assert_eq!(command("@pdf rapor\nbaris baru"), None);
        assert_eq!(command("halo @wynne"), None);
    }

    #[test]
    fn picking_a_pdf_leaves_only_the_caption() {
        let text = "@pdf rapor";
        assert_eq!(without_command(text, &command(text).unwrap()), "");
        let text = "ini rapornya @pdf rapor";
        assert_eq!(
            without_command(text, &command(text).unwrap()),
            "ini rapornya"
        );
        // A caption written after the command, cursor back inside it.
        let text = "@pdf rapor untuk ibu";
        let inside = command_at(text, 10).unwrap();
        assert_eq!(inside.query, "rapor");
        assert_eq!(without_command(text, &inside), "untuk ibu");
    }

    #[test]
    fn search_finds_pdfs_by_name_newest_first() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("kelas");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(root.path().join("Rapor Semester 1.pdf"), b"%PDF-").unwrap();
        std::fs::write(nested.join("rapor semester 2.PDF"), b"%PDF-").unwrap();
        std::fs::write(root.path().join("catatan.txt"), b"halo").unwrap();
        let roots = vec![root.path().to_path_buf()];
        let all = search(&roots, "");
        assert_eq!(all.len(), 2, "{all:?}");
        let one = search(&roots, "semester 2");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].name, "rapor semester 2.PDF");
        assert!(search(&roots, "tidakada").is_empty());
    }

    /// A two-page PDF written by hand, so extraction is exercised on a
    /// real file rather than a fixture binary.
    fn two_page_pdf(path: &Path) {
        let page = |contents: usize| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Contents {contents} 0 R /Resources << /Font << /F1 7 0 R >> >> >>"
            )
        };
        let stream = |text: &str| {
            let body = format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET");
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())
        };
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_owned(),
            page(4),
            stream("Halo Wynne halaman satu"),
            page(6),
            stream("Halaman dua"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn pages_extract_as_text() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("uji.pdf");
        two_page_pdf(&path);
        let pages = extract_pages(&path).unwrap();
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert!(pages[0].contains("Halo Wynne halaman satu"), "{pages:?}");
        assert!(pages[1].contains("Halaman dua"), "{pages:?}");
        assert!(extract_pages(&root.path().join("tidak-ada.pdf")).is_err());
    }

    #[test]
    fn glyphs_carry_their_places_and_read_as_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("uji.pdf");
        two_page_pdf(&path);
        let bytes = std::fs::read(&path).unwrap();
        let pdf = hayro::hayro_syntax::Pdf::new(bytes.clone()).unwrap();
        let glyphs = page_glyphs(&pdf, 0);
        assert!(!glyphs.is_empty(), "no glyphs collected");
        assert!(
            glyphs
                .iter()
                .all(|glyph| (0.0..=1.0).contains(&glyph.x) && (0.0..=1.0).contains(&glyph.y)),
            "{glyphs:?}"
        );
        let text = glyphs_to_text(&glyphs);
        assert!(text.contains("Halo"), "{text:?}");
        assert!(text.contains("Wynne"), "{text:?}");
        let whole = document_text(&bytes, &path);
        assert!(whole.contains("Halo"), "{whole:?}");
        assert!(whole.contains("Halaman dua"), "{whole:?}");
    }

    #[test]
    fn pages_render_as_they_look() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("uji.pdf");
        two_page_pdf(&path);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(page_count(&bytes).unwrap(), 2);
        let image = render_page(&bytes, 0).unwrap();
        assert!(
            image.resolution()[0] > 100 && image.resolution()[1] > 100,
            "{:?}",
            image.resolution()
        );
        // White paper, not a transparent or black sheet.
        assert_eq!(&image.pixels()[0].to_array()[..3], &[255, 255, 255]);
        // The text on the page painted dark pixels somewhere.
        assert!(
            image
                .pixels()
                .iter()
                .any(|pixel| pixel.r() < 80 && pixel.g() < 80 && pixel.b() < 80),
            "no ink on the rendered page"
        );
        assert!(render_page(&bytes, 9).is_err());
        assert!(render_page(b"bukan pdf", 0).is_err());
    }
}
