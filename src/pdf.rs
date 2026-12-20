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
    // Positioned glyphs first: table columns survive as tabs.
    if let Ok(bytes) = std::fs::read(path)
        && let Ok(pdf) = hayro::hayro_syntax::Pdf::new(bytes)
    {
        let pages: Vec<String> = (0..pdf.pages().len())
            .map(|page| glyphs_to_text(&page_glyphs(&pdf, page)).trim().to_owned())
            .collect();
        if pages.iter().any(|page| !page.is_empty()) {
            return Ok(pages);
        }
    }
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
    render_page_scaled(bytes, page, 1600.0)
}

/// One page rendered about `target_width` pixels across (thumbnails).
pub fn render_page_scaled(
    bytes: &[u8],
    page: usize,
    target_width: f32,
) -> Result<egui::ColorImage, String> {
    let owned = bytes.to_vec();
    let rendered = std::panic::catch_unwind(move || {
        let pdf = hayro::hayro_syntax::Pdf::new(owned).map_err(|error| format!("{error:?}"))?;
        let pages = pdf.pages();
        let page = pages.get(page).ok_or("no such page")?;
        let (width, _height) = page.render_dimensions();
        let scale = if width > 0.0 {
            (target_width / width).clamp(0.1, 3.0)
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
            Some(_) if glyph.x > line_end + glyph.height * 1.4 => {
                // A wide gap is a table column break: keep it as a tab
                // so Word conversion can rebuild the table.
                if !text.ends_with('\t') && !text.ends_with('\n') {
                    text.push('\t');
                }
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
    /// Floating panel width the person dragged it to; None = default.
    pub panel_width: Option<f32>,
    pub fullscreen: bool,
    pub tools_open: bool,
    pub detail_open: bool,
    pub toc_open: bool,
    /// Daftar Isi page thumbnails, rendered small on their own thread
    /// when the sidebar first opens; `None` per page until it lands.
    pub thumbs: Vec<Option<egui::ColorImage>>,
    pub thumb_textures: Vec<Option<egui::TextureHandle>>,
    thumbs_requested: bool,
    thumb_answer: Option<std::sync::mpsc::Receiver<Vec<Option<egui::ColorImage>>>>,
    /// Custom compress target, kilobytes.
    pub compress_kb: u32,
    pub convert_to: String,
    pub tool_status: Option<String>,
    tool_answer: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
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
            panel_width: None,
            fullscreen: false,
            tools_open: false,
            detail_open: false,
            toc_open: false,
            thumbs: Vec::new(),
            thumb_textures: Vec::new(),
            thumbs_requested: false,
            thumb_answer: None,
            compress_kb: 500,
            convert_to: "docx".to_owned(),
            tool_status: None,
            tool_answer: None,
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
        if let Some(answer) = &self.thumb_answer {
            match answer.try_recv() {
                Ok(thumbs) => {
                    self.thumb_textures = thumbs.iter().map(|_| None).collect();
                    self.thumbs = thumbs;
                    self.thumb_answer = None;
                    arrived = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.thumb_answer = None;
                }
            }
        }
        if self.toc_open && !self.thumbs_requested && self.page_count() > 0 {
            self.thumbs_requested = true;
            let (sender, answer) = std::sync::mpsc::channel();
            self.thumb_answer = Some(answer);
            let path = self.path.clone();
            let held = self.bytes.clone();
            let count = self.page_count();
            std::thread::Builder::new()
                .name("pdf-thumbs".to_owned())
                .spawn(move || {
                    let bytes = match held {
                        Some(bytes) => Some(bytes),
                        None => std::fs::read(&path).ok().map(std::sync::Arc::new),
                    };
                    let thumbs = match bytes {
                        Some(bytes) => (0..count)
                            .map(|page| render_page_scaled(&bytes, page, 260.0).ok())
                            .collect(),
                        None => vec![None; count],
                    };
                    let _ = sender.send(thumbs);
                })
                .ok();
        }
        if let Some(answer) = &self.tool_answer {
            match answer.try_recv() {
                Ok(result) => {
                    self.tool_status = Some(match result {
                        Ok(note) => note,
                        Err(error) => error,
                    });
                    self.tool_answer = None;
                    arrived = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.tool_answer = None;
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

    /// Runs a convert/compress job on its own thread; the save
    /// dialog already happened in the view.
    pub fn run_tool(&mut self, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.tool_answer.is_some() {
            return;
        }
        self.tool_status = Some("Memproses…".to_owned());
        let (sender, answer) = std::sync::mpsc::channel();
        self.tool_answer = Some(answer);
        std::thread::Builder::new()
            .name("pdf-tool".to_owned())
            .spawn(move || {
                let _ = sender.send(job());
            })
            .ok();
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
        self.answer.is_some() || self.text_answer.is_some() || self.tool_answer.is_some() || self.thumb_answer.is_some()
    }
}

// ---- Local document tools (convert / compress) ----
// Honest limits: conversion carries the text (paragraphs/lines), not
// the original layout, tables or pictures; a scanned PDF with no text
// layer converts to an empty Word file and the viewer says so.
// Compression re-renders pages as JPEG pictures inside a new PDF, so
// the compressed file has no selectable text layer.

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A .docx (zip of XML) holding `pages` as paragraphs, page breaks
/// between pages.
pub fn pages_to_docx(pages: &[String]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut body = String::new();
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        }
        let lines: Vec<&str> = page.lines().collect();
        let mut at = 0;
        while at < lines.len() {
            // Consecutive tab-separated lines are a table: emit a real
            // Word table with borders, not loose paragraphs.
            if lines[at].contains('\t') {
                let start = at;
                while at < lines.len() && lines[at].contains('\t') {
                    at += 1;
                }
                if at - start >= 2 {
                    body.push_str(
                        "<w:tbl><w:tblPr><w:tblBorders>                         <w:top w:val=\"single\" w:sz=\"4\"/><w:left w:val=\"single\" w:sz=\"4\"/>                         <w:bottom w:val=\"single\" w:sz=\"4\"/><w:right w:val=\"single\" w:sz=\"4\"/>                         <w:insideH w:val=\"single\" w:sz=\"4\"/><w:insideV w:val=\"single\" w:sz=\"4\"/>                         </w:tblBorders></w:tblPr>",
                    );
                    for row in &lines[start..at] {
                        body.push_str("<w:tr>");
                        for cell in row.split('\t') {
                            body.push_str(&format!(
                                "<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
                                xml_escape(cell.trim())
                            ));
                        }
                        body.push_str("</w:tr>");
                    }
                    body.push_str("</w:tbl><w:p/>");
                    continue;
                }
                at = start;
            }
            body.push_str(&format!(
                "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                xml_escape(lines[at].replace('\t', "  ").trim())
            ));
            at += 1;
        }
        if page.trim().is_empty() {
            body.push_str("<w:p/>");
        }
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body}</w:body></w:document>"
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in [
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", rels),
        ("word/document.xml", document.as_str()),
    ] {
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        zip.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
}

/// Paragraph texts from a .docx's document.xml.
pub fn docx_paragraphs(bytes: &[u8]) -> Result<Vec<String>, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
        .map_err(|_| "bukan file Word (.docx) yang valid".to_owned())?;
    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .map_err(|_| "file Word ini tidak punya isi dokumen".to_owned())?
        .read_to_string(&mut xml)
        .map_err(|e| e.to_string())?;
    let mut paragraphs = Vec::new();
    for chunk in xml.split("</w:p>") {
        let mut text = String::new();
        let mut rest = chunk;
        while let Some(at) = rest.find("<w:t") {
            rest = &rest[at..];
            let Some(open) = rest.find('>') else { break };
            rest = &rest[open + 1..];
            let Some(close) = rest.find("</w:t>") else {
                break;
            };
            text.push_str(&rest[..close]);
            rest = &rest[close + 6..];
        }
        let text = text
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        if !text.trim().is_empty() {
            paragraphs.push(text);
        }
    }
    Ok(paragraphs)
}

fn pdf_escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '(' => "\\(".to_owned(),
            ')' => "\\)".to_owned(),
            '\\' => "\\\\".to_owned(),
            c if (c as u32) < 128 => c.to_string(),
            _ => "?".to_owned(),
        })
        .collect()
}

/// A simple text PDF (Helvetica, wrapped lines) from paragraphs.
pub fn paragraphs_to_pdf(paragraphs: &[String]) -> Vec<u8> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in paragraphs {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if line.len() + word.len() + 1 > 92 && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
        lines.push(String::new());
    }
    let pages: Vec<&[String]> = lines.chunks(46).collect();
    let pages = if pages.is_empty() {
        vec![&[][..]]
    } else {
        pages
    };
    // Objects: 1 catalog, 2 pages, 3 font, then page+content pairs.
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + i * 2))
        .collect();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    );
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    for page in &pages {
        let content_at = objects.len() + 2;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {content_at} 0 R >>"
            )
            .into_bytes(),
        );
        let mut stream = String::from("BT /F1 11 Tf 48 794 Td 15 TL\n");
        for line in page.iter() {
            stream.push_str(&format!("({}) Tj T*\n", pdf_escape(line)));
        }
        stream.push_str("ET");
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    assemble_pdf(&objects)
}

fn assemble_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// Compress: pages re-rendered as JPEGs in a new PDF, quality/scale
/// lowered until it fits `target_bytes` or the floor is reached.
/// Returns the bytes; caller reports the real size honestly.
pub fn compress_pdf(bytes: &[u8], target_bytes: usize) -> Result<Vec<u8>, String> {
    let count = page_count(bytes)?;
    if count == 0 {
        return Err("PDF tidak punya halaman".to_owned());
    }
    let rendered: Vec<egui::ColorImage> = (0..count)
        .map(|page| render_page(bytes, page))
        .collect::<Result<_, _>>()?;
    // (width px, jpeg quality) steps from crisp to small.
    let steps = [
        (1400u32, 82u8),
        (1200, 72),
        (1000, 62),
        (850, 52),
        (700, 42),
        (550, 34),
        (420, 26),
        (320, 20),
    ];
    let mut smallest: Option<Vec<u8>> = None;
    for (width, quality) in steps {
        let mut objects: Vec<Vec<u8>> = Vec::new();
        let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
        objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
        objects.push(
            format!(
                "<< /Type /Pages /Kids [{}] /Count {count} >>",
                kids.join(" ")
            )
            .into_bytes(),
        );
        for image in &rendered {
            let [w, h] = image.resolution();
            let scale = (width as f32 / w.max(1) as f32).min(1.0);
            let (nw, nh) = (
                ((w as f32 * scale) as u32).max(1),
                ((h as f32 * scale) as u32).max(1),
            );
            let rgba: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
            let buffer = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
                .ok_or("halaman gagal dibaca")?;
            let resized =
                image::imageops::resize(&buffer, nw, nh, image::imageops::FilterType::Triangle);
            let rgb = image::DynamicImage::ImageRgba8(resized).to_rgb8();
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&rgb)
                .map_err(|e| e.to_string())?;
            let image_at = objects.len() + 2;
            let content_at = objects.len() + 3;
            objects.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 {}] \
                     /Resources << /XObject << /Im {image_at} 0 R >> >> \
                     /Contents {content_at} 0 R >>",
                    (595.0 * nh as f32 / nw as f32) as u32
                )
                .into_bytes(),
            );
            let mut image_object = format!(
                "<< /Type /XObject /Subtype /Image /Width {nw} /Height {nh} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode \
                 /Length {} >>\nstream\n",
                jpeg.len()
            )
            .into_bytes();
            image_object.extend_from_slice(&jpeg);
            image_object.extend_from_slice(b"\nendstream");
            objects.push(image_object);
            let height_pt = (595.0 * nh as f32 / nw as f32) as u32;
            let stream = format!("q 595 0 0 {height_pt} 0 0 cm /Im Do Q");
            objects.push(
                format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                )
                .into_bytes(),
            );
        }
        let pdf = assemble_pdf(&objects);
        if pdf.len() <= target_bytes {
            return Ok(pdf);
        }
        smallest = Some(pdf);
    }
    smallest.ok_or_else(|| "kompres gagal".to_owned())
}

// ---- Multi-format conversion (local) ----
// Feasible matrix: pdf/docx/pptx/xlsx/txt/images between each other
// where a text or picture path exists. Layout is preserved best for
// PDF->PPTX (each page becomes a full-slide picture, looks identical,
// text not editable) and PDF->image. Other directions carry text /
// rows / slides in tidy order; original styling, tables-as-tables and
// animations do not survive. The viewer states this.

fn zip_write(files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(*name, options).map_err(|e| e.to_string())?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
}

fn zip_read(bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
        .map_err(|_| "file bukan format Office yang valid".to_owned())?;
    let mut out = Vec::new();
    zip.by_name(name)
        .map_err(|_| format!("isi {name} tidak ada"))?
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn xml_texts(xml: &str, tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    while let Some(at) = rest.find(&open) {
        rest = &rest[at..];
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') {
            rest = &rest[gt + 1..];
            continue;
        }
        rest = &rest[gt + 1..];
        let Some(end) = rest.find(&close) else { break };
        out.push(
            rest[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
        rest = &rest[end + close.len()..];
    }
    out
}

/// Text "pages" (slides/sheets/pages) from any supported source.
pub fn source_pages(path: &Path, bytes: &[u8]) -> Result<Vec<String>, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => extract_pages(path),
        "docx" => Ok(vec![docx_paragraphs(bytes)?.join("\n")]),
        "txt" | "md" | "csv" => Ok(vec![String::from_utf8_lossy(bytes).into_owned()]),
        "pptx" => {
            let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
                .map_err(|_| "file bukan PPTX yang valid".to_owned())?;
            let mut names: Vec<String> = zip
                .file_names()
                .filter_map(|name| name.ok().map(|name| name.into_owned()))
                .filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
                .collect();
            names.sort_by_key(|n| {
                n.trim_start_matches("ppt/slides/slide")
                    .trim_end_matches(".xml")
                    .parse::<usize>()
                    .unwrap_or(0)
            });
            let mut slides = Vec::new();
            for name in names {
                let xml = String::from_utf8_lossy(&zip_read(bytes, &name)?).into_owned();
                slides.push(xml_texts(&xml, "a:t").join("\n"));
            }
            Ok(slides)
        }
        "xlsx" => {
            let shared = zip_read(bytes, "xl/sharedStrings.xml")
                .map(|xml| xml_texts(&String::from_utf8_lossy(&xml), "t"))
                .unwrap_or_default();
            let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
                .map_err(|_| "file bukan XLSX yang valid".to_owned())?;
            let names: Vec<String> = zip
                .file_names()
                .filter_map(|name| name.ok().map(|name| name.into_owned()))
                .filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml"))
                .collect();
            let mut sheets = Vec::new();
            for name in names {
                let xml = String::from_utf8_lossy(&zip_read(bytes, &name)?).into_owned();
                let mut rows = Vec::new();
                for row in xml.split("</row>") {
                    // Place each cell at its real column (r="C3"), padding
                    // gaps, so sparse sheets keep their table shape.
                    let mut cells: Vec<String> = Vec::new();
                    for cell in row.split("<c ").skip(1) {
                        let column = cell
                            .split("r=\"")
                            .nth(1)
                            .map(|rest| {
                                rest.chars()
                                    .take_while(|c| c.is_ascii_alphabetic())
                                    .fold(0usize, |acc, c| {
                                        acc * 26 + (c.to_ascii_uppercase() as usize - 64)
                                    })
                            })
                            .filter(|col| *col > 0)
                            .map(|col| col - 1)
                            .unwrap_or(cells.len());
                        let value = xml_texts(cell, "v").into_iter().next().unwrap_or_default();
                        let inline = xml_texts(cell, "t").join("");
                        let text = if !inline.is_empty() {
                            inline
                        } else if cell.contains("t=\"s\"") {
                            let index: usize = value.parse().unwrap_or(usize::MAX);
                            shared.get(index).cloned().unwrap_or_default()
                        } else {
                            value
                        };
                        if cells.len() <= column {
                            cells.resize(column + 1, String::new());
                        }
                        cells[column] = text.replace(['\t', '\n'], " ");
                    }
                    while cells.last().is_some_and(|c| c.is_empty()) {
                        cells.pop();
                    }
                    if cells.iter().any(|c| !c.is_empty()) {
                        rows.push(cells.join("\t"));
                    }
                }
                sheets.push(rows.join("\n"));
            }
            Ok(sheets)
        }
        _ => Err(format!("format .{ext} belum bisa diconvert")),
    }
}

fn pages_to_pptx_text(pages: &[String]) -> Result<Vec<u8>, String> {
    let slides: Vec<Vec<u8>> = pages
        .iter()
        .map(|page| {
            let mut shapes = String::new();
            for (i, line) in page.lines().filter(|l| !l.trim().is_empty()).take(24).enumerate() {
                shapes.push_str(&format!(
                    "<p:sp><p:nvSpPr><p:cNvPr id=\"{}\" name=\"Text\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
                     <p:spPr><a:xfrm><a:off x=\"457200\" y=\"{}\"/><a:ext cx=\"8229600\" cy=\"365760\"/></a:xfrm></p:spPr>\
                     <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"id-ID\" sz=\"1800\"/><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>",
                    i + 2,
                    274320 + i * 365760,
                    xml_escape(line)
                ));
            }
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
                 xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
                 xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
                 <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
                 <p:grpSpPr/>{shapes}</p:spTree></p:cSld></p:sld>"
            )
            .into_bytes()
        })
        .collect();
    pptx_package(&slides, &[])
}

/// PPTX where each PDF page is a full-slide picture: layout identical.
fn pdf_to_pptx_images(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let count = page_count(bytes)?;
    let mut slides = Vec::new();
    let mut media = Vec::new();
    for page in 0..count {
        let image = render_page(bytes, page)?;
        let [w, h] = image.resolution();
        let rgba: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
        let buffer =
            image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("halaman gagal dibaca")?;
        let rgb = image::DynamicImage::ImageRgba8(buffer).to_rgb8();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&rgb)
            .map_err(|e| e.to_string())?;
        media.push(jpeg);
        slides.push(
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
                 xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
                 xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
                 <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>\
                 <p:pic><p:nvPicPr><p:cNvPr id=\"2\" name=\"Halaman {}\"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>\
                 <p:blipFill><a:blip r:embed=\"rId1\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>\
                 <p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"9144000\" cy=\"{}\"/></a:xfrm>\
                 <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>\
                 </p:spTree></p:cSld></p:sld>",
                page + 1,
                (9144000.0 * h as f32 / w.max(1) as f32) as u32
            )
            .into_bytes(),
        );
    }
    pptx_package(&slides, &media)
}

fn pptx_package(slides: &[Vec<u8>], media: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let count = slides.len().max(1);
    let mut types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Default Extension=\"jpg\" ContentType=\"image/jpeg\"/>\
         <Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>\
         <Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/>\
         <Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/>\
         <Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
    );
    for i in 1..=count {
        types.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));
    }
    types.push_str("</Types>");
    let slide_ids: Vec<String> = (1..=count)
        .map(|i| format!("<p:sldId id=\"{}\" r:id=\"rId{}\"/>", 255 + i, i + 1))
        .collect();
    let presentation = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst>\
         <p:sldIdLst>{}</p:sldIdLst><p:sldSz cx=\"9144000\" cy=\"6858000\"/></p:presentation>",
        slide_ids.join("")
    );
    let mut pres_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>",
    );
    for i in 1..=count {
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{i}.xml\"/>",
            i + 1
        ));
    }
    pres_rels.push_str("</Relationships>");
    let master = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
        <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>\
        <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
        <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst></p:sldMaster>";
    let master_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>\
        <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>";
    let layout = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\">\
        <p:cSld name=\"Blank\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>";
    let layout_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>";
    let theme = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"We-App\">\
        <a:themeElements><a:clrScheme name=\"We-App\">\
        <a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1><a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1>\
        <a:dk2><a:srgbClr val=\"1F497D\"/></a:dk2><a:lt2><a:srgbClr val=\"EEECE1\"/></a:lt2>\
        <a:accent1><a:srgbClr val=\"4F81BD\"/></a:accent1><a:accent2><a:srgbClr val=\"C0504D\"/></a:accent2>\
        <a:accent3><a:srgbClr val=\"9BBB59\"/></a:accent3><a:accent4><a:srgbClr val=\"8064A2\"/></a:accent4>\
        <a:accent5><a:srgbClr val=\"4BACC6\"/></a:accent5><a:accent6><a:srgbClr val=\"F79646\"/></a:accent6>\
        <a:hlink><a:srgbClr val=\"0000FF\"/></a:hlink><a:folHlink><a:srgbClr val=\"800080\"/></a:folHlink></a:clrScheme>\
        <a:fontScheme name=\"We-App\"><a:majorFont><a:latin typeface=\"Calibri\"/></a:majorFont>\
        <a:minorFont><a:latin typeface=\"Calibri\"/></a:minorFont></a:fontScheme>\
        <a:fmtScheme name=\"We-App\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst>\
        <a:lnStyleLst><a:ln><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst>\
        <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
        <a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme>\
        </a:themeElements></a:theme>";
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>";
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), types.into_bytes()),
        ("_rels/.rels".into(), root_rels.into()),
        ("ppt/presentation.xml".into(), presentation.into_bytes()),
        (
            "ppt/_rels/presentation.xml.rels".into(),
            pres_rels.into_bytes(),
        ),
        ("ppt/slideMasters/slideMaster1.xml".into(), master.into()),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
            master_rels.into(),
        ),
        ("ppt/slideLayouts/slideLayout1.xml".into(), layout.into()),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
            layout_rels.into(),
        ),
        ("ppt/theme/theme1.xml".into(), theme.into()),
    ];
    for i in 1..=count {
        files.push((
            format!("ppt/slides/slide{i}.xml"),
            slides.get(i - 1).cloned().unwrap_or_default(),
        ));
        let rels = if media.get(i - 1).is_some() {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/image{i}.jpg\"/></Relationships>"
            )
        } else {
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"/>"
                .to_owned()
        };
        files.push((
            format!("ppt/slides/_rels/slide{i}.xml.rels"),
            rels.into_bytes(),
        ));
        if let Some(image) = media.get(i - 1) {
            files.push((format!("ppt/media/image{i}.jpg"), image.clone()));
        }
    }
    let refs: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.clone()))
        .collect();
    zip_write(&refs)
}

fn pages_to_xlsx(pages: &[String]) -> Result<Vec<u8>, String> {
    // Column widths from the widest cell, so the sheet opens tidy.
    let mut widths: Vec<usize> = Vec::new();
    for page in pages {
        for line in page.lines() {
            for (col, cell) in line.split('\t').enumerate() {
                if widths.len() <= col {
                    widths.resize(col + 1, 10);
                }
                widths[col] = widths[col].max(cell.chars().count() + 2).min(48);
            }
        }
    }
    let cols: String = widths
        .iter()
        .enumerate()
        .map(|(i, w)| {
            format!(
                "<col min=\"{}\" max=\"{}\" width=\"{w}\" customWidth=\"1\"/>",
                i + 1,
                i + 1
            )
        })
        .collect();
    let mut rows = String::new();
    let mut row_at = 0usize;
    for page in pages {
        for line in page.lines() {
            row_at += 1;
            let cells: Vec<String> = line
                .split('\t')
                .enumerate()
                .map(|(col, cell)| {
                    let mut name = String::new();
                    let mut n = col + 1;
                    while n > 0 {
                        name.insert(0, (b'A' + ((n - 1) % 26) as u8) as char);
                        n = (n - 1) / 26;
                    }
                    format!(
                        "<c r=\"{name}{row_at}\" t=\"inlineStr\"><is><t>{}</t></is></c>",
                        xml_escape(cell)
                    )
                })
                .collect();
            rows.push_str(&format!("<row r=\"{row_at}\">{}</row>", cells.join("")));
        }
    }
    let sheet = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <cols>{cols}</cols><sheetData>{rows}</sheetData></worksheet>"
    );
    let workbook = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
        <sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";
    let types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
        <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>";
    let wb_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    zip_write(&[
        ("[Content_Types].xml", types.into()),
        ("_rels/.rels", rels.into()),
        ("xl/workbook.xml", workbook.into()),
        ("xl/_rels/workbook.xml.rels", wb_rels.into()),
        ("xl/worksheets/sheet1.xml", sheet.into_bytes()),
    ])
}

/// Convert `source` file to `target` format (pdf/docx/pptx/xlsx/txt/
/// png/jpg). Returns bytes to write.
pub fn convert_file(source: &Path, target: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(source).map_err(|e| e.to_string())?;
    let ext = source
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // Pictures: into a one-page PDF, or re-encoded.
    if ["png", "jpg", "jpeg", "webp", "gif"].contains(&ext.as_str()) {
        let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        return match target {
            "pdf" => {
                let rgb = image.to_rgb8();
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88)
                    .encode_image(&rgb)
                    .map_err(|e| e.to_string())?;
                let (w, h) = (rgb.width(), rgb.height());
                let height_pt = (595.0 * h as f32 / w.max(1) as f32) as u32;
                let mut image_object = format!(
                    "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
                     /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode \
                     /Length {} >>\nstream\n",
                    jpeg.len()
                )
                .into_bytes();
                image_object.extend_from_slice(&jpeg);
                image_object.extend_from_slice(b"\nendstream");
                let stream = format!("q 595 0 0 {height_pt} 0 0 cm /Im Do Q");
                Ok(assemble_pdf(&[
                    b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                    b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                    format!(
                        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 {height_pt}] \
                         /Resources << /XObject << /Im 4 0 R >> >> /Contents 5 0 R >>"
                    )
                    .into_bytes(),
                    image_object,
                    format!(
                        "<< /Length {} >>\nstream\n{stream}\nendstream",
                        stream.len()
                    )
                    .into_bytes(),
                ]))
            }
            "png" | "jpg" => {
                let mut out = std::io::Cursor::new(Vec::new());
                let format = if target == "png" {
                    image::ImageFormat::Png
                } else {
                    image::ImageFormat::Jpeg
                };
                image
                    .write_to(&mut out, format)
                    .map_err(|e| e.to_string())?;
                Ok(out.into_inner())
            }
            _ => Err("gambar hanya bisa ke PDF/PNG/JPG".to_owned()),
        };
    }
    if ext == "pdf" && target == "pptx" {
        return pdf_to_pptx_images(&bytes);
    }
    if ext == "pdf" && (target == "png" || target == "jpg") {
        // First page as picture (multi-page: use compress/PPTX).
        let image = render_page(&bytes, 0)?;
        let [w, h] = image.resolution();
        let rgba: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
        let buffer =
            image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("halaman gagal dibaca")?;
        let mut out = std::io::Cursor::new(Vec::new());
        let format = if target == "png" {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::Jpeg
        };
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut out, format)
            .map_err(|e| e.to_string())?;
        return Ok(out.into_inner());
    }
    let pages = source_pages(source, &bytes)?;
    if pages.iter().all(|page| page.trim().is_empty()) && target != "txt" {
        return Err(
            "tidak ada teks yang bisa diambil (mungkin hasil scan); coba PDF ke PPTX/gambar untuk menjaga tampilannya"
                .to_owned(),
        );
    }
    match target {
        "txt" => Ok(pages.join("\n\n").into_bytes()),
        "docx" => pages_to_docx(&pages),
        "pptx" => pages_to_pptx_text(&pages),
        "xlsx" => pages_to_xlsx(&pages),
        "pdf" => Ok(paragraphs_to_pdf(
            &pages
                .iter()
                .flat_map(|page| page.lines().map(str::to_owned).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
        )),
        _ => Err(format!("format tujuan .{target} belum didukung")),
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
    #[test]
    fn convert_and_compress_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("uji.pdf");
        two_page_pdf(&path);
        let pages = extract_pages(&path).unwrap();
        let docx = pages_to_docx(&pages).unwrap();
        let paragraphs = docx_paragraphs(&docx).unwrap();
        assert!(
            paragraphs.iter().any(|p| p.contains("Halo")),
            "{paragraphs:?}"
        );
        let pdf = paragraphs_to_pdf(&paragraphs);
        assert_eq!(page_count(&pdf).unwrap(), 1);
        let bytes = std::fs::read(&path).unwrap();
        let small = compress_pdf(&bytes, 30_000).unwrap();
        assert_eq!(page_count(&small).unwrap(), 2);
        assert!(small.len() < 200_000, "{}", small.len());
        for target in ["docx", "pptx", "xlsx", "txt", "png", "jpg"] {
            let out = convert_file(&path, target).unwrap();
            assert!(!out.is_empty(), "{target}");
            if target == "pptx" {
                let slides = source_pages(Path::new("x.pptx"), &out).unwrap();
                assert_eq!(slides.len(), 2);
            }
            if target == "xlsx" {
                let sheets = source_pages(Path::new("x.xlsx"), &out).unwrap();
                assert!(sheets[0].contains("Halo"), "{sheets:?}");
            }
        }
        // Word/PPTX back to PDF.
        let docx_path = root.path().join("uji.docx");
        std::fs::write(&docx_path, &docx).unwrap();
        assert_eq!(
            page_count(&convert_file(&docx_path, "pdf").unwrap()).unwrap(),
            1
        );
    }
}
