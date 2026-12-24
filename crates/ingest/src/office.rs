//! Office files, which several of the parliaments' records come only as: a
//! file's parts, the text in a Word document's XML, and a spreadsheet's rows.

use crate::html::strip_html;
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use std::io::{Cursor, Read};
use std::sync::LazyLock;

pub struct Office<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    /// What the file is, as its errors name it: "the Bills List".
    what: &'static str,
}

impl<'a> Office<'a> {
    pub fn open(file: &'a [u8], what: &'static str) -> Result<Self> {
        let zip = zip::ZipArchive::new(Cursor::new(file))
            .map_err(|e| anyhow!("{what} is not an Office file ({e})"))?;
        Ok(Office { zip, what })
    }

    /// A Word file's document.
    pub fn body(&mut self) -> Result<String> {
        self.part("word/document.xml")?
            .ok_or_else(|| anyhow!("{} has no document body", self.what))
    }

    /// One part of the file, if it has it.
    pub fn part(&mut self, name: &str) -> Result<Option<String>> {
        let Ok(mut part) = self.zip.by_name(name) else {
            return Ok(None);
        };
        let mut xml = String::new();
        part.read_to_string(&mut xml)
            .with_context(|| format!("reading {name} in {}", self.what))?;
        Ok(Some(xml))
    }
}

/// A spreadsheet's first sheet as rows of text, each cell in its column's
/// place: a sheet leaves its empty cells out.
pub fn sheet(file: &[u8], what: &'static str) -> Result<Vec<Vec<String>>> {
    static STRING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<si>(.*?)</si>|<si\s*/>").unwrap());
    static ROW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<row\b[^>]*?(?:/>|>(.*?)</row>)").unwrap());
    static CELL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<c\b([^>]*?)(?:/>|>(.*?)</c>)").unwrap());
    static COLUMN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\br="([A-Z]+)"#).unwrap());
    static TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<t(?:\s[^>]*)?>(.*?)</t>").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<v>(.*?)</v>").unwrap());

    // A string is one run of text, or several where its styling changes.
    let text = |xml: &str| -> String {
        let runs: String = TEXT
            .captures_iter(xml)
            .map(|run| run.get(1).map_or("", |t| t.as_str()))
            .collect();
        strip_html(&runs)
    };
    let mut office = Office::open(file, what)?;
    let shared = office.part("xl/sharedStrings.xml")?.unwrap_or_default();
    let strings: Vec<String> = STRING
        .captures_iter(&shared)
        .map(|si| si.get(1).map_or(String::new(), |xml| text(xml.as_str())))
        .collect();
    let xml = office
        .part("xl/worksheets/sheet1.xml")?
        .ok_or_else(|| anyhow!("{what} has no first sheet"))?;
    let mut rows = Vec::new();
    for row in ROW.captures_iter(&xml) {
        let mut cells: Vec<String> = Vec::new();
        for cell in CELL.captures_iter(row.get(1).map_or("", |r| r.as_str())) {
            let body = cell.get(2).map_or("", |b| b.as_str());
            let value = VALUE.captures(body).map(|v| v[1].to_string());
            let value = match (cell[1].contains("t=\"s\""), value) {
                (true, Some(index)) => strings
                    .get(index.trim().parse::<usize>().unwrap_or(usize::MAX))
                    .cloned()
                    .ok_or_else(|| anyhow!("{what} names a string it does not hold"))?,
                (_, Some(value)) => strip_html(&value),
                (_, None) => text(body),
            };
            let at = COLUMN.captures(&cell[1]).map_or(cells.len(), |column| {
                column[1]
                    .bytes()
                    .fold(0, |n, letter| n * 26 + usize::from(letter - b'A' + 1))
                    - 1
            });
            if at >= cells.len() {
                cells.resize(at + 1, String::new());
            }
            cells[at] = value;
        }
        rows.push(cells);
    }
    Ok(rows)
}

/// The text runs of some Word XML, entities and all, with the breaks, tabs
/// and paragraph ends that separate words read as spaces.
pub fn runs(xml: &str) -> String {
    static PIECE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)<w:t(?:\s[^>]*)?>(.*?)</w:t>|<w:br\s*/>|<w:tab\s*/>|</w:p>").unwrap()
    });
    PIECE
        .captures_iter(xml)
        .map(|piece| piece.get(1).map_or(" ", |run| run.as_str()))
        .collect()
}

/// An Office file of the given parts.
#[cfg(test)]
pub fn file(parts: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, xml) in parts {
        zip.start_file(*name, options).expect("start");
        zip.write_all(xml.as_bytes()).expect("write");
    }
    zip.finish().expect("finish").into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_parts_are_read_and_what_is_missing_is_named() {
        let made = file(&[("word/document.xml", "<w:t>Body</w:t>")]);
        let mut office = Office::open(&made, "the test file").unwrap();
        assert_eq!(office.body().unwrap(), "<w:t>Body</w:t>");
        assert!(office.part("word/footnotes.xml").unwrap().is_none());

        let bare = file(&[("other.xml", "")]);
        let err = Office::open(&bare, "the test file").unwrap().body();
        assert_eq!(
            err.unwrap_err().to_string(),
            "the test file has no document body"
        );
        let err = Office::open(b"<html>", "the test file").err().unwrap();
        assert!(err
            .to_string()
            .starts_with("the test file is not an Office file"));
    }

    #[test]
    fn runs_join_up_and_breaks_separate_them() {
        let xml = "<w:p><w:r><w:t>Bill</w:t></w:r><w:r><w:t xml:space=\"preserve\">s &amp;</w:t></w:r><w:r><w:br/><w:t>Acts</w:t></w:r></w:p>";
        assert_eq!(runs(xml), "Bills &amp; Acts ");
    }

    #[test]
    fn a_sheets_cells_keep_their_columns_whichever_way_they_are_written() {
        let made = file(&[
            (
                "xl/sharedStrings.xml",
                "<sst><si><t>SURNAME</t></si><si><r><t>O</t></r><r><t>&apos;Brien</t></r></si><si/></sst>",
            ),
            (
                "xl/worksheets/sheet1.xml",
                "<worksheet><cols><col min=\"1\"/></cols><sheetData>\
                 <row r=\"1\"><c r=\"A1\" s=\"1\"/><c r=\"B1\" t=\"s\"><v>0</v></c></row>\
                 <row r=\"2\"><c r=\"B2\" t=\"s\"><v>1</v></c><c r=\"AA2\" t=\"inlineStr\"><is><t>last</t></is></c></row>\
                 <row r=\"3\"/><row r=\"4\"><c r=\"C4\"><v>2150</v></c><c r=\"D4\" t=\"str\"><v>a &amp; b</v></c></row>\
                 </sheetData></worksheet>",
            ),
        ]);
        let rows = sheet(&made, "the test sheet").unwrap();
        assert_eq!(rows[0], ["", "SURNAME"]);
        assert_eq!((rows[1][1].as_str(), rows[1].len()), ("O'Brien", 27));
        assert_eq!(rows[1][26], "last");
        assert!(rows[2].is_empty());
        assert_eq!(rows[3], ["", "", "2150", "a & b"]);
        assert!(sheet(&file(&[("other.xml", "")]), "the test sheet").is_err());
    }
}
