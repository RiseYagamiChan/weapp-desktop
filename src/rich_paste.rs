//! Rich text pasted from elsewhere, as WhatsApp-marked text.
//!
//! Copying from a browser, a document or WhatsApp Web puts HTML on the
//! clipboard beside the plain text. Pasting that into the composer used
//! to keep only the plain text, so bold, italic and lists arrived flat.
//! This reads the HTML the clipboard offers and writes WhatsApp's own
//! markers (`*bold*`, `_italic_`, `~struck~`, ` ```mono``` `, `> `
//! quotes, `- ` and `1. ` lists), so the paste is formatted again.
//! Anything the HTML does not say stays as the plain text said it, and a
//! paste with no formatting in it converts to nothing, leaving the plain
//! paste exactly as it was.

use crate::markup::{StyledPiece, emit_styled};

/// Converts clipboard HTML to WhatsApp-marked text, or `None` when it
/// carries no formatting worth keeping (no styled run, quote or list),
/// so the caller pastes the plain text untouched.
pub fn html_to_whatsapp(html: &str) -> Option<String> {
    let fragment = fragment_of(html);
    let mut converter = Converter::default();
    converter.run(fragment);
    if !converter.formatted {
        return None;
    }
    let text = emit_styled(&converter.pieces);
    let text = tidy(&text);
    (!text.trim().is_empty()).then_some(text)
}

/// The part of clipboard HTML that is the copied fragment: Windows wraps
/// it in a CF_HTML header (`Version:`, `StartHTML:` …) and
/// `<!--StartFragment-->` markers, and browsers add `<html><head>` with
/// styles around it. The converter skips `head`/`style` itself; the
/// header lines are plain text to it, so they are cut here.
fn fragment_of(html: &str) -> &str {
    let mut fragment = html;
    if let Some(at) = fragment.find("<!--StartFragment-->") {
        fragment = &fragment[at + "<!--StartFragment-->".len()..];
    } else if fragment.starts_with("Version:") {
        // A CF_HTML header without fragment markers: the markup starts
        // at the first tag.
        if let Some(at) = fragment.find('<') {
            fragment = &fragment[at..];
        }
    }
    if let Some(at) = fragment.find("<!--EndFragment-->") {
        fragment = &fragment[..at];
    }
    fragment
}

#[derive(Default)]
struct Converter {
    pieces: Vec<StyledPiece>,
    /// Open-element style counts; a run is styled while its count is up.
    bold: usize,
    italic: usize,
    strike: usize,
    mono: usize,
    /// Inside `<pre>`: whitespace is the text's own.
    pre: usize,
    /// Inside an element whose text is not the reader's (`head`, `style`,
    /// `script`).
    skipped: usize,
    /// Blockquote depth: lines inside wear `> `.
    quote: usize,
    /// Open lists, innermost last: the next item's number, or `None`
    /// for a bulleted list.
    lists: Vec<Option<usize>>,
    /// The open link's address, while its text is being read.
    link: Option<String>,
    /// Where the link's text started among the pieces, to decide whether
    /// the address needs writing beside it.
    link_start: usize,
    /// Inline styles now open, by element name: a closing tag carries
    /// no style of its own, so what its opening tag added is remembered
    /// here to take back off.
    style_stack: Vec<(String, [bool; 4])>,
    /// Whether anything formatted was seen, so a plain paste stays plain.
    formatted: bool,
    /// A line break is owed before the next words (a block ended).
    break_owed: bool,
    /// The next words start a line, so a quote or list prefix is owed.
    at_line_start: bool,
    /// A list item's prefix, owed at its first words.
    item_prefix: Option<String>,
}

impl Converter {
    fn run(&mut self, html: &str) {
        self.at_line_start = true;
        let mut rest = html;
        while !rest.is_empty() {
            if let Some(tag) = rest.strip_prefix('<') {
                // Comments and declarations carry no words.
                if let Some(comment) = tag.strip_prefix("!--") {
                    rest = match comment.find("-->") {
                        Some(end) => &comment[end + 3..],
                        None => "",
                    };
                    continue;
                }
                let Some(end) = tag.find('>') else {
                    break;
                };
                self.tag(&tag[..end]);
                rest = &tag[end + 1..];
            } else {
                let end = rest.find('<').unwrap_or(rest.len());
                self.text(&decode_entities(&rest[..end]));
                rest = &rest[end..];
            }
        }
        self.close_link();
    }

    fn tag(&mut self, raw: &str) {
        let raw = raw.trim();
        let (closing, raw) = match raw.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        let name_end = raw
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(raw.len());
        let name = raw[..name_end].to_ascii_lowercase();
        let attrs = &raw[name_end..];
        match name.as_str() {
            "head" | "style" | "script" | "title" => {
                if closing {
                    self.skipped = self.skipped.saturating_sub(1);
                } else {
                    self.skipped += 1;
                }
            }
            "b" | "strong" => toggle_count(&mut self.bold, closing),
            "i" | "em" => toggle_count(&mut self.italic, closing),
            "s" | "strike" | "del" => toggle_count(&mut self.strike, closing),
            "code" | "kbd" | "samp" | "tt" => toggle_count(&mut self.mono, closing),
            "pre" => {
                self.block_break();
                toggle_count(&mut self.pre, closing);
                toggle_count(&mut self.mono, closing);
                if closing {
                    self.block_break();
                }
            }
            "blockquote" => {
                self.block_break();
                if closing {
                    self.quote = self.quote.saturating_sub(1);
                } else {
                    self.quote += 1;
                    self.formatted = true;
                }
                self.block_break();
            }
            "ul" | "ol" => {
                self.block_break();
                if closing {
                    self.lists.pop();
                } else {
                    let start = attr(attrs, "start")
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(1);
                    self.lists.push((name == "ol").then_some(start));
                    self.formatted = true;
                }
                self.block_break();
            }
            "li" => {
                if closing {
                    self.block_break();
                } else {
                    self.block_break();
                    let indent = "  ".repeat(self.lists.len().saturating_sub(1));
                    let marker = match self.lists.last_mut() {
                        Some(Some(next)) => {
                            let marker = format!("{indent}{next}. ");
                            *next += 1;
                            marker
                        }
                        _ => format!("{indent}- "),
                    };
                    self.item_prefix = Some(marker);
                    self.formatted = true;
                }
            }
            "a" => {
                if closing {
                    self.close_link();
                } else {
                    self.close_link();
                    self.link = attr(attrs, "href").map(|href| decode_entities(&href));
                    self.link_start = self.pieces.len();
                }
            }
            "br" => {
                if !closing {
                    self.line_break();
                }
            }
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "table" | "section"
            | "article" | "header" | "footer" | "figure" | "figcaption" => {
                self.block_break();
            }
            "td" | "th" => {
                if !closing {
                    self.text(" ");
                }
            }
            _ => {}
        }
        // Inline styles say the same as the elements do, and some
        // editors (and WhatsApp Web) use only those.
        if self.skipped == 0 {
            if closing {
                if let Some(at) = self.style_stack.iter().rposition(|(open, _)| *open == name) {
                    let (_, flags) = self.style_stack.remove(at);
                    for (count, on) in [
                        (&mut self.bold, flags[0]),
                        (&mut self.italic, flags[1]),
                        (&mut self.strike, flags[2]),
                        (&mut self.mono, flags[3]),
                    ] {
                        if on {
                            *count = count.saturating_sub(1);
                        }
                    }
                }
            } else if let Some(style) = attr(attrs, "style") {
                let style = style.to_ascii_lowercase();
                let flags = [
                    style.contains("font-weight")
                        && (style.contains("bold")
                            || style.contains("700")
                            || style.contains("800")
                            || style.contains("900")),
                    style.contains("font-style") && style.contains("italic"),
                    style.contains("line-through"),
                    style.contains("monospace")
                        || style.contains("consolas")
                        || style.contains("courier"),
                ];
                if flags.iter().any(|on| *on) {
                    for (count, on) in [
                        (&mut self.bold, flags[0]),
                        (&mut self.italic, flags[1]),
                        (&mut self.strike, flags[2]),
                        (&mut self.mono, flags[3]),
                    ] {
                        if on {
                            *count += 1;
                        }
                    }
                    // A self-closing tag styles nothing after it.
                    if !raw.ends_with('/') {
                        self.style_stack.push((name, flags));
                    } else {
                        for (count, on) in [
                            (&mut self.bold, flags[0]),
                            (&mut self.italic, flags[1]),
                            (&mut self.strike, flags[2]),
                            (&mut self.mono, flags[3]),
                        ] {
                            if on {
                                *count = count.saturating_sub(1);
                            }
                        }
                    }
                }
            }
        }
    }

    fn block_break(&mut self) {
        if self.skipped == 0 && !self.pieces.is_empty() {
            self.break_owed = true;
        }
    }

    fn line_break(&mut self) {
        if self.skipped > 0 {
            return;
        }
        self.break_owed = false;
        self.push_piece("\n".to_owned(), false);
        self.at_line_start = true;
    }

    /// Writes the owed line break and any quote or list prefix before
    /// words that are about to land.
    fn before_words(&mut self) {
        if self.break_owed {
            self.break_owed = false;
            self.push_piece("\n".to_owned(), false);
            self.at_line_start = true;
        }
        if self.at_line_start {
            self.at_line_start = false;
            let mut prefix = String::new();
            if self.quote > 0 {
                prefix.push_str("> ");
            }
            if let Some(item) = self.item_prefix.take() {
                prefix.push_str(&item);
            }
            if !prefix.is_empty() {
                self.push_piece(prefix, false);
            }
        } else {
            // An item whose first words never came (an empty `<li>`)
            // leaves no prefix behind for the next line.
            self.item_prefix = None;
        }
    }

    fn text(&mut self, text: &str) {
        if self.skipped > 0 || text.is_empty() {
            return;
        }
        if self.pre > 0 {
            // Preformatted text keeps its own spacing and lines; the
            // mono markers wrap each line as it is written out.
            let text = text.strip_prefix('\n').unwrap_or(text);
            if text.is_empty() {
                return;
            }
            self.before_words();
            self.formatted = true;
            self.push_piece(text.to_owned(), true);
            self.at_line_start = text.ends_with('\n');
            return;
        }
        // Outside `<pre>`, HTML whitespace is layout, not words: runs
        // collapse to one space, as the plain clipboard text has them.
        let mut collapsed = String::with_capacity(text.len());
        let mut space = false;
        for c in text.chars() {
            if c.is_whitespace() {
                space = true;
            } else {
                if space && !collapsed.is_empty() {
                    collapsed.push(' ');
                }
                space = false;
                collapsed.push(c);
            }
        }
        if collapsed.is_empty() {
            // A space between styled runs still separates the words.
            if space && !self.at_line_start && !self.break_owed {
                self.push_piece(" ".to_owned(), false);
            }
            return;
        }
        let leading_space = text.starts_with(|c: char| c.is_whitespace());
        let trailing_space = text.ends_with(|c: char| c.is_whitespace());
        self.before_words();
        if leading_space && !self.pieces.is_empty() {
            self.push_piece(" ".to_owned(), false);
        }
        self.push_piece(collapsed, true);
        if trailing_space {
            self.push_piece(" ".to_owned(), false);
        }
    }

    /// Adds a piece with the styles now open. `styled` is false for the
    /// converter's own text (breaks, prefixes, separating spaces), which
    /// never wears markers. Text that already wears its markers — copied
    /// from WhatsApp itself, where the HTML wraps the marked text in a
    /// styled element too — is not marked twice.
    fn push_piece(&mut self, text: String, styled: bool) {
        if text.is_empty() {
            return;
        }
        let core = text.trim();
        let already = |marker: &str| {
            core.len() > marker.len() * 2 && core.starts_with(marker) && core.ends_with(marker)
        };
        let piece = StyledPiece {
            bold: styled && self.bold > 0 && !already("*"),
            italic: styled && self.italic > 0 && !already("_"),
            strike: styled && self.strike > 0 && !already("~"),
            mono: styled && self.mono > 0 && !already("```"),
            text,
        };
        if piece.bold
            || piece.italic
            || piece.strike
            || piece.mono
            || (styled && (self.bold > 0 || self.italic > 0 || self.strike > 0 || self.mono > 0))
        {
            self.formatted = true;
        }
        self.pieces.push(piece);
    }

    /// Ends a link: WhatsApp has no link syntax, so an address the words
    /// do not already say is written after them, and a link with no
    /// words is its address.
    fn close_link(&mut self) {
        let Some(href) = self.link.take() else {
            return;
        };
        let href = href.trim().to_owned();
        if href.is_empty()
            || href.starts_with('#')
            || href.to_ascii_lowercase().starts_with("javascript:")
        {
            return;
        }
        let words: String = self.pieces[self.link_start..]
            .iter()
            .map(|piece| piece.text.as_str())
            .collect();
        let words = words.trim();
        if words == href || words.contains(&href) {
            return;
        }
        self.before_words();
        if words.is_empty() {
            self.push_piece(href, false);
        } else {
            self.push_piece(format!(" ({href})"), false);
        }
    }
}

fn toggle_count(count: &mut usize, closing: bool) {
    if closing {
        *count = count.saturating_sub(1);
    } else {
        *count += 1;
    }
}

/// One attribute's value out of a tag's attribute text, quoted or not.
fn attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut search = lower.as_str();
    loop {
        let at = search.find(name)?;
        let before_ok = at == 0
            || !search[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-');
        let rest = &search[at + name.len()..];
        let rest = rest.trim_start();
        if before_ok && let Some(value) = rest.strip_prefix('=') {
            let value = value.trim_start();
            let offset = attrs.len() - value.len();
            let value = &attrs[offset..];
            return Some(match value.chars().next() {
                Some(quote @ ('"' | '\'')) => value[1..]
                    .split(quote)
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                _ => value
                    .split(|c: char| c.is_whitespace() || c == '>')
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
        search = &search[at + name.len()..];
    }
}

/// HTML entities back to the characters they stand for: the named few
/// editors actually emit, and numeric ones.
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(end) = tail.find(';').filter(|end| *end <= 12) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|digits| digits.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The converted text with its edges trimmed, each line's trailing
/// spaces gone, and no run of blank lines longer than one: block
/// boundaries in HTML are paragraph breaks, not blank-line stacks.
fn tidy(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let mut out = String::new();
    let mut blank = false;
    for line in lines {
        if line.trim().is_empty() {
            if blank {
                continue;
            }
            blank = true;
        } else {
            blank = false;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_runs_become_whatsapp_markers() {
        assert_eq!(
            html_to_whatsapp("<p>Hello <b>bold</b> and <i>italic</i> and <s>gone</s></p>")
                .as_deref(),
            Some("Hello *bold* and _italic_ and ~gone~")
        );
        assert_eq!(
            html_to_whatsapp("<strong><em>both</em></strong> plain").as_deref(),
            Some("*_both_* plain")
        );
        assert_eq!(
            html_to_whatsapp("run <code>cargo test</code> now").as_deref(),
            Some("run ```cargo test``` now")
        );
        // Inline styles, as editors and WhatsApp Web emit them.
        assert_eq!(
            html_to_whatsapp(
                "<span style=\"font-weight: bold\">B</span> \
                 <span style=\"font-style:italic\">I</span> \
                 <span style=\"text-decoration: line-through\">S</span>"
            )
            .as_deref(),
            Some("*B* _I_ ~S~")
        );
    }

    #[test]
    fn quotes_lists_and_links_survive() {
        assert_eq!(
            html_to_whatsapp("<blockquote><p>quoted <b>words</b></p></blockquote><p>after</p>")
                .as_deref(),
            Some("> quoted *words*\nafter")
        );
        assert_eq!(
            html_to_whatsapp("<ul><li>one</li><li><b>two</b></li></ul>").as_deref(),
            Some("- one\n- *two*")
        );
        assert_eq!(
            html_to_whatsapp("<ol start=\"3\"><li>three</li><li>four</li></ol>").as_deref(),
            Some("3. three\n4. four")
        );
        assert_eq!(
            html_to_whatsapp(
                "<b>see</b> <a href=\"https://example.com/x\">the page</a> \
                 and <a href=\"https://example.com\">https://example.com</a>"
            )
            .as_deref(),
            Some("*see* the page (https://example.com/x) and https://example.com")
        );
    }

    #[test]
    fn a_windows_clipboard_fragment_is_unwrapped() {
        let html = "Version:0.9\r\nStartHTML:00000097\r\nEndHTML:00000210\r\n\
                    StartFragment:00000131\r\nEndFragment:00000174\r\n\
                    <html><head><style>.x{font-weight:bold}</style></head><body>\
                    <!--StartFragment--><p>hi <b>there</b></p><!--EndFragment-->\
                    </body></html>";
        assert_eq!(html_to_whatsapp(html).as_deref(), Some("hi *there*"));
    }

    #[test]
    fn plain_html_converts_to_nothing() {
        // No formatting: the caller pastes the plain text as it was.
        assert_eq!(html_to_whatsapp("<p>just words</p><p>two lines</p>"), None);
        assert_eq!(html_to_whatsapp("just words"), None);
        assert_eq!(html_to_whatsapp(""), None);
    }

    #[test]
    fn markers_already_there_are_not_doubled() {
        // Copied from WhatsApp: the words already wear their markers,
        // and the HTML styles them too.
        assert_eq!(
            html_to_whatsapp("<p><b>*already bold*</b> and <i>_soft_</i></p>").as_deref(),
            Some("*already bold* and _soft_")
        );
    }

    #[test]
    fn entities_and_preformatted_text() {
        assert_eq!(
            html_to_whatsapp("<b>fish &amp; chips &lt;3</b>").as_deref(),
            Some("*fish & chips <3*")
        );
        assert_eq!(
            html_to_whatsapp("<pre>line one\n  indented</pre>").as_deref(),
            Some("```line one```\n```  indented```")
        );
    }
}
