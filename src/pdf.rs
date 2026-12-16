//! PDF documents inside We-App: reading a received PDF's pages as text,
//! finding PDFs on this computer for the composer's `@pdf` picker, and
//! recognising that command in the composer.
//!
//! Rendering is text extraction (pdf-extract, pure Rust over lopdf), not a
//! page rasteriser: layout, pictures and scanned pages do not survive it.
//! The viewer says so and offers Save / Open externally beside the text, so
//! the original file is always one click away.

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

/// A PDF open in the viewer. Its pages extract on a thread of their
/// own: a long document must not freeze the window while it reads.
pub struct Viewer {
    pub path: PathBuf,
    pub name: String,
    /// `None` while the pages are still extracting.
    pub pages: Option<Result<Vec<String>, String>>,
    /// The page on screen, 0-based.
    pub page: usize,
    /// Text zoom, 1.0 is the reading size.
    pub zoom: f32,
    answer: Option<std::sync::mpsc::Receiver<Result<Vec<String>, String>>>,
}

impl Viewer {
    pub fn open(path: PathBuf, name: String) -> Self {
        let (sender, answer) = std::sync::mpsc::channel();
        let reading = path.clone();
        std::thread::Builder::new()
            .name("pdf-extract".to_owned())
            .spawn(move || {
                let _ = sender.send(extract_pages(&reading));
            })
            .ok();
        Self {
            path,
            name,
            pages: None,
            page: 0,
            zoom: 1.0,
            answer: Some(answer),
        }
    }

    /// Takes the extraction's answer when it has landed. Answers
    /// whether the pages arrived this call.
    pub fn poll(&mut self) -> bool {
        let Some(answer) = &self.answer else {
            return false;
        };
        match answer.try_recv() {
            Ok(pages) => {
                self.pages = Some(pages);
                self.answer = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pages = Some(Err("the reader stopped".to_owned()));
                self.answer = None;
                true
            }
        }
    }

    pub fn page_count(&self) -> usize {
        match &self.pages {
            Some(Ok(pages)) => pages.len(),
            _ => 0,
        }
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
}
