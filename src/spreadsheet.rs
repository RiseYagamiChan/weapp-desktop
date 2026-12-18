//! Spreadsheets inside We-App: an Excel or OpenDocument file a chat
//! sent, read as tables the viewer can draw. calamine reads the
//! formats in pure Rust (xls, xlsx, xlsm, xlsb, ods); CSV is plain
//! text and parsed here. Values only — calamine does not read
//! formatting, so colours and merged-cell styling do not survive,
//! and the viewer says so. Save / Open externally stay beside the
//! table for the file as it really looks.

use std::path::{Path, PathBuf};

/// Rows and columns one sheet shows at most. A leger is dozens of
/// rows; a runaway export must not freeze the window drawing it.
pub const MAX_ROWS: usize = 2_000;
pub const MAX_COLS: usize = 64;

/// Whether `path` names a spreadsheet We-App can open.
pub fn is_sheet_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["xlsx", "xls", "xlsm", "xlsb", "ods", "csv"]
            .iter()
            .any(|kind| extension.eq_ignore_ascii_case(kind))
    })
}

/// Whether a document message is a spreadsheet, by file name or
/// downloaded path.
pub fn is_sheet_document(file_name: &str, path: Option<&Path>) -> bool {
    is_sheet_path(Path::new(file_name)) || path.is_some_and(is_sheet_path)
}

/// One worksheet as text cells, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    /// The sheet held more than the viewer shows.
    pub truncated: bool,
}

fn cell_text(cell: &calamine::Data) -> String {
    use calamine::Data;
    match cell {
        Data::Empty => String::new(),
        Data::Int(value) => value.to_string(),
        Data::Float(value) => {
            if value.fract() == 0.0 && value.abs() < 1e15 {
                format!("{}", *value as i64)
            } else {
                let text = format!("{value:.6}");
                text.trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        }
        Data::String(text) => text.clone(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(when) => serial_text(when.as_f64()),
        Data::DateTimeIso(text) | Data::DurationIso(text) => text.clone(),
        Data::Error(error) => format!("{error:?}"),
    }
}

/// An Excel serial date as `YYYY-MM-DD` (with `HH:MM` when it carries
/// a time). Serial 1 is 1900-01-01, and Excel's invented 1900 leap
/// day shifts everything after February 1900 by one.
fn serial_text(serial: f64) -> String {
    if !(1.0..=2_958_465.0).contains(&serial) {
        return serial.to_string();
    }
    let mut days = serial.floor() as i64;
    if days > 59 {
        days -= 1;
    }
    // Days since 1899-12-31 to a civil date (Howard Hinnant's
    // algorithm, epoch shifted to 1970-01-01 = serial day 25568
    // after the leap-day fix above).
    let z = days - 25_568 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    let fraction = serial.fract();
    if fraction < 0.000_01 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        let minutes = (fraction * 24.0 * 60.0).round() as i64;
        format!(
            "{year:04}-{month:02}-{day:02} {:02}:{:02}",
            (minutes / 60) % 24,
            minutes % 60
        )
    }
}

fn capped(rows: Vec<Vec<String>>) -> (Vec<Vec<String>>, bool) {
    let truncated = rows.len() > MAX_ROWS || rows.iter().any(|row| row.len() > MAX_COLS);
    let rows = rows
        .into_iter()
        .take(MAX_ROWS)
        .map(|mut row| {
            row.truncate(MAX_COLS);
            row
        })
        .collect();
    (rows, truncated)
}

/// Every sheet of the workbook at `path`, values as text.
pub fn read_sheets(path: &Path) -> Result<Vec<Sheet>, String> {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"))
    {
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let (rows, truncated) = capped(parse_csv(&text));
        return Ok(vec![Sheet {
            name: "CSV".to_owned(),
            rows,
            truncated,
        }]);
    }
    use calamine::Reader;
    let mut workbook = calamine::open_workbook_auto(path).map_err(|error| error.to_string())?;
    let names = workbook.sheet_names().to_owned();
    if names.is_empty() {
        return Err("the workbook has no sheets".to_owned());
    }
    let mut sheets = Vec::new();
    for name in names {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| error.to_string())?;
        let rows: Vec<Vec<String>> = range
            .rows()
            .map(|row| row.iter().map(cell_text).collect())
            .collect();
        let (rows, truncated) = capped(rows);
        sheets.push(Sheet {
            name,
            rows,
            truncated,
        });
    }
    Ok(sheets)
}

/// CSV rows, honouring quoted fields with commas, quotes and line
/// breaks inside them. The delimiter is a comma, or a semicolon when
/// the first line uses those instead (Indonesian Excel writes those).
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let first = text.lines().next().unwrap_or_default();
    let delimiter = if first.matches(';').count() > first.matches(',').count() {
        ';'
    } else {
        ','
    };
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' if field.is_empty() => quoted = true,
            '"' if quoted => quoted = false,
            character if character == delimiter && !quoted => {
                row.push(std::mem::take(&mut field));
            }
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            character => field.push(character),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A spreadsheet open in the viewer. It reads on a thread of its own:
/// a big workbook must not freeze the window while it parses.
pub struct Viewer {
    pub path: PathBuf,
    pub name: String,
    /// `None` while the workbook is still reading.
    pub sheets: Option<Result<Vec<Sheet>, String>>,
    /// The sheet on screen, 0-based.
    pub sheet: usize,
    /// Wynnie beside the table.
    pub wynnie: crate::gemini::DocPanel,
    answer: Option<std::sync::mpsc::Receiver<Result<Vec<Sheet>, String>>>,
}

impl Viewer {
    pub fn open(path: PathBuf, name: String) -> Self {
        let (sender, answer) = std::sync::mpsc::channel();
        let reading = path.clone();
        std::thread::Builder::new()
            .name("sheet-read".to_owned())
            .spawn(move || {
                let _ = sender.send(read_sheets(&reading));
            })
            .ok();
        Self {
            path,
            name,
            sheets: None,
            sheet: 0,
            wynnie: crate::gemini::DocPanel::default(),
            answer: Some(answer),
        }
    }

    /// Takes the reading's answer when it has landed.
    pub fn poll(&mut self) -> bool {
        let Some(answer) = &self.answer else {
            return false;
        };
        match answer.try_recv() {
            Ok(sheets) => {
                self.sheets = Some(sheets);
                self.answer = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.sheets = Some(Err("the reader stopped".to_owned()));
                self.answer = None;
                true
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.answer.is_some()
    }

    /// The workbook as text for Wynnie: every sheet's cells, rows on
    /// their own lines, cells tabbed apart so a table stays a table.
    /// `None` while the workbook is still reading.
    pub fn doc_text(&self) -> Option<String> {
        match &self.sheets {
            None => None,
            Some(Err(_)) => Some(String::new()),
            Some(Ok(sheets)) => Some(sheets_text(sheets)),
        }
    }
}

/// Sheets as tabbed text, for Wynnie.
pub fn sheets_text(sheets: &[Sheet]) -> String {
    let mut text = String::new();
    for sheet in sheets {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&sheet.name);
        text.push('\n');
        for row in &sheet.rows {
            text.push_str(&row.join("\t"));
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_names_are_recognised() {
        assert!(is_sheet_path(Path::new("leger.XLSX")));
        assert!(is_sheet_document("nilai.xls", None));
        assert!(is_sheet_document("data", Some(Path::new("/tmp/data.ods"))));
        assert!(!is_sheet_document("rapor.pdf", None));
    }

    #[test]
    fn csv_quotes_and_semicolons_parse() {
        let rows = parse_csv("nama;nilai\n\"Sari; A\";90\nBudi;85\n");
        assert_eq!(rows[0], ["nama", "nilai"]);
        assert_eq!(rows[1], ["Sari; A", "90"]);
        let rows = parse_csv("a,b\n\"x,\"\"y\"\"\",2");
        assert_eq!(rows[1], ["x,\"y\"", "2"]);
    }

    #[test]
    fn sheets_read_as_tabbed_text_for_wynnie() {
        let sheets = vec![Sheet {
            name: "Leger".into(),
            rows: vec![
                vec!["Nama".into(), "Total".into()],
                vec!["Abdul Soleh".into(), "1204".into()],
            ],
            truncated: false,
        }];
        assert_eq!(
            sheets_text(&sheets),
            "Leger\nNama\tTotal\nAbdul Soleh\t1204\n"
        );
    }

    #[test]
    fn excel_serial_dates_read_as_dates() {
        assert_eq!(serial_text(45_943.0), "2025-10-13");
        assert_eq!(serial_text(45_943.5), "2025-10-13 12:00");
        assert_eq!(serial_text(1.0), "1900-01-01");
    }

    /// A minimal xlsx written by hand (a zip of XML), so the real
    /// calamine path is exercised without a fixture binary.
    fn tiny_xlsx(path: &Path) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        let parts: &[(&str, &str)] = &[
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Leger" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2"><si><t>Nama</t></si><si><t>Abdul Soleh</t></si></sst>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"><v>81</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2"><v>1204</v></c></row></sheetData></worksheet>"#,
            ),
        ];
        for (name, body) in parts {
            zip.start_file(*name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn an_xlsx_reads_as_a_table() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("leger.xlsx");
        tiny_xlsx(&path);
        let sheets = read_sheets(&path).unwrap();
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].name, "Leger");
        assert_eq!(sheets[0].rows[0], ["Nama", "81"]);
        assert_eq!(sheets[0].rows[1], ["Abdul Soleh", "1204"]);
    }
}
