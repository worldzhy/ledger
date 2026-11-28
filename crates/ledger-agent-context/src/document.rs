use std::fs::File;
use std::io::Read;
use std::path::Path;

use ledger_types::DocumentSummary;

/// PDF and Word files are parsed in-process, so only profile modest files.
pub(super) const MAX_DOCUMENT_PROFILE_BYTES: u64 = 32 * 1024 * 1024;
/// Guards DOCX parsing against a zip bomb hiding a huge document body.
const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;

/// Counts PDF pages and, when extraction succeeds, text volume.
///
/// Encrypted or unusually encoded documents keep the page count alone, so a
/// partial profile still reaches L2 instead of dropping back to L1.
pub(super) fn profile_pdf(path: &Path) -> Result<DocumentSummary, &'static str> {
    let document = lopdf::Document::load(path).map_err(|_| "PDF 无法解析")?;
    let pages: Vec<u32> = document.get_pages().keys().copied().collect();
    let mut summary = DocumentSummary {
        pages: Some(pages.len() as u64),
        paragraphs: None,
        characters: None,
        headings: None,
        tables: None,
        images: None,
    };
    if let Ok(text) = document.extract_text(&pages) {
        summary.characters = Some(
            text.chars()
                .filter(|character| !character.is_whitespace())
                .count() as u64,
        );
        summary.paragraphs = Some(
            text.split("\n\n")
                .filter(|paragraph| !paragraph.trim().is_empty())
                .count() as u64,
        );
    }
    Ok(summary)
}

/// Counts Word paragraphs, headings, tables, images and characters.
///
/// Only `word/document.xml` is read and its size is capped, so a crafted
/// archive cannot expand into an unbounded parse.
pub(super) fn profile_docx(path: &Path) -> Result<DocumentSummary, &'static str> {
    let file = File::open(path).map_err(|_| "DOCX 无法读取")?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| "DOCX 无法解析")?;
    let mut body = archive
        .by_name("word/document.xml")
        .map_err(|_| "DOCX 缺少正文")?;
    let mut bytes = Vec::new();
    (&mut body)
        .take(MAX_DOCX_XML_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "DOCX 无法读取")?;
    if bytes.len() as u64 > MAX_DOCX_XML_BYTES {
        return Err("DOCX 正文过大");
    }

    let mut reader = quick_xml::Reader::from_reader(bytes.as_slice());
    reader.config_mut().trim_text(false);
    let mut paragraphs = 0u64;
    let mut headings = 0u64;
    let mut tables = 0u64;
    let mut images = 0u64;
    let mut characters = 0u64;
    let mut in_text = false;
    let mut heading_paragraph = false;

    loop {
        let event = reader.read_event().map_err(|_| "DOCX 正文无法解析")?;
        match event {
            quick_xml::events::Event::Start(ref element)
            | quick_xml::events::Event::Empty(ref element) => match element.local_name().as_ref() {
                "p" => {
                    paragraphs += 1;
                    heading_paragraph = false;
                }
                "tbl" => tables += 1,
                "drawing" | "pict" => images += 1,
                "t" => in_text = true,
                "pStyle" => heading_paragraph |= is_heading(element),
                _ => {}
            },
            quick_xml::events::Event::Text(ref text) => {
                if in_text {
                    characters += text.chars().count() as u64;
                }
            }
            quick_xml::events::Event::End(ref element) => match element.local_name().as_ref() {
                "p" => {
                    if heading_paragraph {
                        headings += 1;
                        heading_paragraph = false;
                    }
                }
                "t" => in_text = false,
                _ => {}
            },
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }

    Ok(DocumentSummary {
        pages: None,
        paragraphs: Some(paragraphs),
        characters: Some(characters),
        headings: Some(headings),
        tables: Some(tables),
        images: Some(images),
    })
}

fn is_heading(element: &quick_xml::events::BytesStart<'_>) -> bool {
    element.attributes().flatten().any(|attribute| {
        attribute.key.local_name().as_ref() == "val"
            && attribute.value.as_ref().starts_with("Heading")
    })
}

/// Renders document statistics without any text content.
pub(super) fn render_document(document: &DocumentSummary) -> String {
    let mut parts = Vec::new();
    if let Some(pages) = document.pages {
        parts.push(format!("{pages} 页"));
    }
    if let Some(paragraphs) = document.paragraphs {
        parts.push(format!("{paragraphs} 段"));
    }
    if let Some(characters) = document.characters {
        parts.push(format!("{characters} 字符"));
    }
    if let Some(headings) = document.headings.filter(|count| *count > 0) {
        parts.push(format!("{headings} 标题"));
    }
    if let Some(tables) = document.tables.filter(|count| *count > 0) {
        parts.push(format!("{tables} 表格"));
    }
    if let Some(images) = document.images.filter(|count| *count > 0) {
        parts.push(format!("{images} 图片"));
    }
    if parts.is_empty() {
        String::from("未解析结构")
    } else {
        parts.join(" | ")
    }
}
