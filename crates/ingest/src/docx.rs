//! Word files, which three of the parliaments' records come only as: a file's
//! parts, and the text in their XML.

use anyhow::{anyhow, Context, Result};
use regex::Regex;
use std::io::{Cursor, Read};
use std::sync::LazyLock;

pub struct Docx<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    /// What the file is, as its errors name it: "the Bills List".
    what: &'static str,
}

impl<'a> Docx<'a> {
    pub fn open(file: &'a [u8], what: &'static str) -> Result<Self> {
        let zip = zip::ZipArchive::new(Cursor::new(file))
            .map_err(|e| anyhow!("{what} is not a Word document ({e})"))?;
        Ok(Docx { zip, what })
    }

    /// The document itself, which every Word file has.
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

/// A Word file of the given parts.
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
        let mut docx = Docx::open(&made, "the test file").unwrap();
        assert_eq!(docx.body().unwrap(), "<w:t>Body</w:t>");
        assert!(docx.part("word/footnotes.xml").unwrap().is_none());

        let bare = file(&[("other.xml", "")]);
        let err = Docx::open(&bare, "the test file").unwrap().body();
        assert_eq!(
            err.unwrap_err().to_string(),
            "the test file has no document body"
        );
        let err = Docx::open(b"<html>", "the test file").err().unwrap();
        assert!(err
            .to_string()
            .starts_with("the test file is not a Word document"));
    }

    #[test]
    fn runs_join_up_and_breaks_separate_them() {
        let xml = "<w:p><w:r><w:t>Bill</w:t></w:r><w:r><w:t xml:space=\"preserve\">s &amp;</w:t></w:r><w:r><w:br/><w:t>Acts</w:t></w:r></w:p>";
        assert_eq!(runs(xml), "Bills &amp; Acts ");
    }
}
