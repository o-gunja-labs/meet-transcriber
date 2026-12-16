//! Локальное извлечение текста из прикреплённых документов (`.docx`, `.xlsx`, `.pptx`, `.pdf`,
//! `.txt`, `.md`, `.csv`, `.json`, исходный код) для провайдеров без файловых инструментов
//! (Ollama, LM Studio, OpenAI-compat) и быстрого превью материалов в чате.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const DEFAULT_MAX_CHARS: usize = 20_000;

/// Извлечь читаемый текст из файла вложения с ограничением по символам.
/// Возвращает `None` для бинарных изображений и неподдерживаемых форматов (их CLI-агенты читают сами).
pub fn extract_attachment_text(path: &Path, max_chars: usize) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let raw = match ext.as_str() {
        "txt" | "md" | "markdown" | "csv" | "tsv" | "json" | "yaml" | "yml" | "toml" | "xml"
        | "html" | "htm" | "log" | "sql" | "rs" | "py" | "ts" | "tsx" | "js" | "jsx" | "go"
        | "java" | "sh" | "ps1" | "ini" | "conf" | "cfg" => fs::read_to_string(path).ok()?,
        "docx" => extract_docx(path)?,
        "xlsx" => extract_xlsx(path)?,
        "pptx" => extract_pptx(path)?,
        "pdf" => extract_pdf(path)?,
        _ => return None,
    };

    let cleaned = collapse_blank_lines(&raw);
    if cleaned.trim().is_empty() {
        return None;
    }
    let limit = if max_chars == 0 {
        DEFAULT_MAX_CHARS
    } else {
        max_chars
    };
    let count = cleaned.chars().count();
    if count <= limit {
        Some(cleaned)
    } else {
        let mut head: String = cleaned.chars().take(limit).collect();
        head.push_str("\n[…содержимое файла сокращено по лимиту контекста…]");
        Some(head)
    }
}

fn extract_docx(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut doc = archive.by_name("word/document.xml").ok()?;
    let mut xml = String::new();
    doc.read_to_string(&mut xml).ok()?;
    Some(extract_xml_paragraphs(&xml, "w:p", "w:t"))
}

fn extract_pptx(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut slide_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    slide_names.sort_by_key(|name| {
        name.trim_start_matches("ppt/slides/slide")
            .trim_end_matches(".xml")
            .parse::<u32>()
            .unwrap_or(u32::MAX)
    });

    let mut out = String::new();
    for (idx, sname) in slide_names.into_iter().enumerate() {
        if let Ok(mut f) = archive.by_name(&sname) {
            let mut xml = String::new();
            if f.read_to_string(&mut xml).is_ok() {
                let text = extract_xml_paragraphs(&xml, "a:p", "a:t");
                if !text.trim().is_empty() {
                    out.push_str(&format!("--- Слайд {} ---\n{}\n\n", idx + 1, text.trim()));
                }
            }
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

fn extract_xlsx(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;

    // 1. Таблица общих строк `xl/sharedStrings.xml`
    let mut shared_strings: Vec<String> = Vec::new();
    if let Ok(mut ss) = archive.by_name("xl/sharedStrings.xml") {
        let mut xml = String::new();
        if ss.read_to_string(&mut xml).is_ok() {
            shared_strings = extract_xml_items(&xml, "si", "t");
        }
    }

    // 2. Все листы `xl/worksheets/sheet*.xml`
    let mut sheet_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    sheet_names.sort();

    let mut out = String::new();
    for (idx, sname) in sheet_names.into_iter().enumerate() {
        let Ok(mut f) = archive.by_name(&sname) else {
            continue;
        };
        let mut xml = String::new();
        if f.read_to_string(&mut xml).is_err() {
            continue;
        }
        let rows = parse_xlsx_sheet_rows(&xml, &shared_strings);
        if !rows.is_empty() {
            out.push_str(&format!("--- Лист {} ---\n", idx + 1));
            for row in rows.into_iter().take(200) {
                out.push_str(&row.join(" | "));
                out.push('\n');
            }
            out.push('\n');
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

fn extract_pdf(path: &Path) -> Option<String> {
    let path_owned = path.to_path_buf();
    // `pdf-extract` может паниковать на редких битых PDF — перехватываем панику безопасно.
    let res = std::panic::catch_unwind(move || pdf_extract::extract_text(&path_owned));
    match res {
        Ok(Ok(text)) if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#10;", "\n")
        .replace("&#13;", "\r")
        .replace("&#9;", "\t")
}

/// Извлечь текст внутри тегов `<text_tag>...</text_tag>`, разбивая по `<para_tag>`.
fn extract_xml_paragraphs(xml: &str, para_tag: &str, text_tag: &str) -> String {
    let open_p = format!("<{para_tag}");
    let close_p = format!("</{para_tag}>");
    let open_t = format!("<{text_tag}");
    let close_t = format!("</{text_tag}>");

    let mut out = String::new();
    let mut rest = xml;
    while let Some(p_start) = rest.find(&open_p) {
        let after_p = &rest[p_start + open_p.len()..];
        let Some(p_end) = after_p.find(&close_p) else {
            break;
        };
        let p_body = &after_p[..p_end];
        let mut line = String::new();
        let mut t_rest = p_body;
        while let Some(t_start) = t_rest.find(&open_t) {
            let after_open = &t_rest[t_start + open_t.len()..];
            let Some(gt) = after_open.find('>') else {
                break;
            };
            // Самозакрывающийся тег `<w:t/>`
            if gt > 0 && after_open.as_bytes()[gt - 1] == b'/' {
                t_rest = &after_open[gt + 1..];
                continue;
            }
            let content_start = &after_open[gt + 1..];
            let Some(t_end) = content_start.find(&close_t) else {
                break;
            };
            line.push_str(&unescape_xml(&content_start[..t_end]));
            t_rest = &content_start[t_end + close_t.len()..];
        }
        if !line.trim().is_empty() {
            out.push_str(line.trim());
            out.push('\n');
        }
        rest = &after_p[p_end + close_p.len()..];
    }
    out
}

fn extract_xml_items(xml: &str, item_tag: &str, text_tag: &str) -> Vec<String> {
    let open_i = format!("<{item_tag}");
    let close_i = format!("</{item_tag}>");
    let open_t = format!("<{text_tag}");
    let close_t = format!("</{text_tag}>");

    let mut items = Vec::new();
    let mut rest = xml;
    while let Some(i_start) = rest.find(&open_i) {
        let after_i = &rest[i_start + open_i.len()..];
        let Some(i_end) = after_i.find(&close_i) else {
            break;
        };
        let body = &after_i[..i_end];
        let mut val = String::new();
        let mut t_rest = body;
        while let Some(t_start) = t_rest.find(&open_t) {
            let after_open = &t_rest[t_start + open_t.len()..];
            let Some(gt) = after_open.find('>') else {
                break;
            };
            if gt > 0 && after_open.as_bytes()[gt - 1] == b'/' {
                t_rest = &after_open[gt + 1..];
                continue;
            }
            let content = &after_open[gt + 1..];
            let Some(t_end) = content.find(&close_t) else {
                break;
            };
            val.push_str(&unescape_xml(&content[..t_end]));
            t_rest = &content[t_end + close_t.len()..];
        }
        items.push(val);
        rest = &after_i[i_end + close_i.len()..];
    }
    items
}

fn parse_xlsx_sheet_rows(xml: &str, shared_strings: &[String]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut rest = xml;
    while let Some(r_start) = rest.find("<row") {
        let after_r = &rest[r_start + 4..];
        let Some(r_end) = after_r.find("</row>") else {
            break;
        };
        let row_body = &after_r[..r_end];
        let mut cells = Vec::new();
        let mut c_rest = row_body;
        while let Some(c_start) = c_rest.find("<c") {
            let after_c_tag = &c_rest[c_start + 2..];
            let next_b = after_c_tag.as_bytes().first().copied();
            if !matches!(next_b, Some(b' ' | b'>' | b'/')) {
                c_rest = after_c_tag;
                continue;
            }
            let Some(c_gt) = after_c_tag.find('>') else {
                break;
            };
            let attrs = &after_c_tag[..c_gt];
            if attrs.ends_with('/') {
                c_rest = &after_c_tag[c_gt + 1..];
                continue;
            }
            let body_after = &after_c_tag[c_gt + 1..];
            let Some(c_end) = body_after.find("</c>") else {
                break;
            };
            let cell_body = &body_after[..c_end];
            let is_shared = attrs.contains("t=\"s\"");
            let is_inline = attrs.contains("t=\"inlineStr\"");

            let value = if is_inline {
                extract_xml_items(cell_body, "is", "t").join("")
            } else if let Some(v_start) = cell_body.find("<v>") {
                let after_v = &cell_body[v_start + 3..];
                let raw_v = after_v
                    .find("</v>")
                    .map(|e| &after_v[..e])
                    .unwrap_or("")
                    .trim();
                if is_shared {
                    raw_v
                        .parse::<usize>()
                        .ok()
                        .and_then(|idx| shared_strings.get(idx))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    unescape_xml(raw_v)
                }
            } else {
                String::new()
            };

            if !value.trim().is_empty() {
                cells.push(value.trim().to_string());
            }
            c_rest = &body_after[c_end + 4..];
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
        rest = &after_r[r_end + 6..];
    }
    rows
}

fn collapse_blank_lines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut empty_run = 0usize;
    for line in raw.replace("\r\n", "\n").lines() {
        if line.trim().is_empty() {
            empty_run += 1;
            if empty_run <= 1 {
                out.push('\n');
            }
        } else {
            empty_run = 0;
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_text_from_docx_and_xlsx_archives() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Синтетический .docx
        let docx_path = dir.path().join("spec.docx");
        {
            let file = File::create(&docx_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("word/document.xml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                r#"<w:document><w:body><w:p><w:r><w:t>План релиза 1.0</w:t></w:r></w:p><w:p><w:r><w:t>Срок &amp; бюджет</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let docx_text = extract_attachment_text(&docx_path, 4000).unwrap();
        assert!(docx_text.contains("План релиза 1.0"));
        assert!(docx_text.contains("Срок & бюджет"));

        // 2. Синтетический .xlsx
        let xlsx_path = dir.path().join("sow.xlsx");
        {
            let file = File::create(&xlsx_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("xl/sharedStrings.xml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                "<sst><si><t>Этап</t></si><si><t>Часы</t></si><si><t>Пилот</t></si></sst>"
                    .as_bytes(),
            )
                .unwrap();
            zw.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                b"<worksheet><sheetData><row><c t=\"s\"><v>0</v></c><c t=\"s\"><v>1</v></c></row><row><c t=\"s\"><v>2</v></c><c><v>40</v></c></row></sheetData></worksheet>",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let xlsx_text = extract_attachment_text(&xlsx_path, 4000).unwrap();
        assert!(xlsx_text.contains("Этап | Часы"));
        assert!(xlsx_text.contains("Пилот | 40"));
    }

    #[test]
    fn extracts_plain_text_and_ignores_images() {
        let dir = tempfile::tempdir().unwrap();
        let md_path = dir.path().join("notes.md");
        fs::write(&md_path, "# Заметки\n\nПункт 1\n").unwrap();
        assert!(extract_attachment_text(&md_path, 1000)
            .unwrap()
            .contains("Пункт 1"));

        let png_path = dir.path().join("shot.png");
        fs::write(&png_path, [0x89, b'P', b'N', b'G']).unwrap();
        assert!(extract_attachment_text(&png_path, 1000).is_none());
    }
}
