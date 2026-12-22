use std::io::Write;

use prebind::{serde_json, Result};
use pulldown_cmark::{Event, Parser};
use quick_xml::{events::Event as Xml, Reader};

use crate::{
    bad, bounded, contract::XmlSummary, parse_error, Limited, DEPTH, INPUT, ITEMS, OUTPUT,
};

pub fn csv(text: &str) -> Result<Vec<Vec<String>>> {
    bounded(text.len(), INPUT)?;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(text.as_bytes());
    let mut cells = 0;
    let mut rows = Vec::new();
    for row in reader.records() {
        let row = row.map_err(parse_error)?;
        cells += row.len();
        bounded(cells, ITEMS)?;
        bounded(rows.len() + 1, 1024)?;
        bounded(row.len(), 128)?;
        rows.push(row.iter().map(str::to_owned).collect());
    }
    Ok(rows)
}

pub fn markdown(text: &str) -> Result<String> {
    bounded(text.len(), INPUT)?;
    let mut remaining = ITEMS;
    let mut depth = 0u32;
    let mut overflow = false;
    let events = Parser::new(text).map_while(|event| {
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        if remaining == 0 || depth > DEPTH {
            overflow = true;
            return None;
        }
        remaining -= 1;
        Some(match event {
            Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
            other => other,
        })
    });
    let mut out = Limited::default();
    pulldown_cmark::html::write_html_io(&mut out, events)?;
    if overflow {
        return Err(bad("Markdown event or nesting limit exceeded"));
    }
    String::from_utf8(out.0).map_err(parse_error)
}

pub fn xml(text: &str) -> Result<XmlSummary> {
    bounded(text.len(), INPUT)?;
    let mut reader = Reader::from_str(text);
    reader.config_mut().enable_all_checks(true);
    let mut result = XmlSummary {
        root: String::new(),
        elements: 0,
        max_depth: 0,
        text_bytes: 0,
    };
    let mut depth = 0;
    let mut first = true;
    for _ in 0..=ITEMS {
        let event = reader.read_event().map_err(parse_error)?;
        let opens = matches!(event, Xml::Start(_));
        match event {
            Xml::Start(tag) | Xml::Empty(tag) => {
                let qname = tag.name();
                let name = std::str::from_utf8(qname.as_ref()).map_err(parse_error)?;
                if name.is_empty()
                    || name.chars().any(|c| {
                        c.is_whitespace() || matches!(c, '<' | '>' | '/' | '=' | '&' | '"' | '\'')
                    })
                {
                    return Err(bad("invalid XML element name"));
                }
                bounded(name.len(), 256)?;
                if depth == 0 {
                    if !result.root.is_empty() {
                        return Err(bad("XML requires exactly one root"));
                    }
                    result.root = name.to_owned();
                }
                let mut count = 0;
                for attribute in tag.attributes() {
                    let attribute = attribute.map_err(parse_error)?;
                    if attribute
                        .value
                        .iter()
                        .any(|byte| matches!(byte, b'&' | b'<'))
                    {
                        return Err(bad(
                            "XML entities and unescaped attribute markup are forbidden",
                        ));
                    }
                    count += 1;
                    bounded(count, 128)?;
                }
                result.elements += 1;
                result.max_depth = result.max_depth.max(depth + 1);
                if result.max_depth > DEPTH {
                    return Err(bad("XML depth limit exceeded"));
                }
                if opens {
                    depth += 1;
                }
            }
            Xml::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| bad("unexpected XML end tag"))?
            }
            Xml::Text(content) if depth != 0 => result.text_bytes += content.len() as u32,
            Xml::Text(content)
                if content
                    .iter()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')) => {}
            Xml::CData(content) if depth != 0 => result.text_bytes += content.len() as u32,
            Xml::Comment(_) => {}
            Xml::Decl(decl)
                if first
                    && decl.version().is_ok()
                    && decl.encoding().is_none_or(|value| {
                        value.is_ok_and(|value| value.eq_ignore_ascii_case(b"utf-8"))
                    }) => {}
            Xml::Eof if depth == 0 && !result.root.is_empty() => return Ok(result),
            _ => {
                return Err(bad(
                    "invalid XML structure or forbidden DTD, entity, or processing instruction",
                ))
            }
        }
        first = false;
    }
    Err(bad("XML event budget exceeded"))
}

pub fn html(text: &str) -> Result<String> {
    bounded(text.len(), INPUT)?;
    bounded(text.bytes().filter(|byte| *byte == b'<').count(), ITEMS)?;
    let doc = scraper::Html::parse_document(text);
    let mut output = Limited::default();
    for (i, node) in doc.tree.root().descendants().enumerate() {
        bounded(i, ITEMS)?;
        let mut suppressed = false;
        for (depth, parent) in node.ancestors().enumerate() {
            bounded(depth, DEPTH as usize)?;
            suppressed |= parent.value().as_element().is_some_and(|element| {
                matches!(element.name(), "script" | "style" | "template" | "noscript")
            });
        }
        if !suppressed {
            if let Some(text) = node.value().as_text() {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                if !output.0.is_empty() {
                    output.write_all(b" ")?;
                }
                output.write_all(text.as_bytes())?;
            }
        }
    }
    String::from_utf8(output.0).map_err(parse_error)
}

pub fn toml(text: &str) -> Result<String> {
    bounded(text.len(), INPUT)?;
    let value: toml::Value = toml::from_str(text).map_err(parse_error)?;
    let mut budget = ITEMS;
    fn check(value: &toml::Value, depth: u32, budget: &mut usize) -> Result<()> {
        check_node(depth, budget)?;
        match value {
            toml::Value::Array(items) => {
                for item in items {
                    check(item, depth + 1, budget)?;
                }
            }
            toml::Value::Table(items) => {
                for item in items.values() {
                    check(item, depth + 1, budget)?;
                }
            }
            toml::Value::Float(value) if !value.is_finite() => {
                return Err(bad("non-finite TOML float has no JSON representation"))
            }
            _ => {}
        }
        Ok(())
    }
    check(&value, 0, &mut budget)?;
    json_output(&value)
}

pub fn json(text: &str) -> Result<String> {
    bounded(text.len(), INPUT)?;
    let value: serde_json::Value = serde_json::from_str(text).map_err(parse_error)?;
    let mut budget = ITEMS;
    fn check(value: &serde_json::Value, depth: u32, budget: &mut usize) -> Result<()> {
        check_node(depth, budget)?;
        match value {
            serde_json::Value::Array(items) => {
                for item in items {
                    check(item, depth + 1, budget)?;
                }
            }
            serde_json::Value::Object(items) => {
                for item in items.values() {
                    check(item, depth + 1, budget)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    check(&value, 0, &mut budget)?;
    json_output(&value)
}

fn check_node(depth: u32, budget: &mut usize) -> Result<()> {
    if depth > DEPTH || *budget == 0 {
        return Err(bad("structured value depth or node budget exceeded"));
    }
    *budget -= 1;
    Ok(())
}

fn json_output(value: &impl prebind::serde::Serialize) -> Result<String> {
    let mut output = Limited::default();
    serde_json::to_writer(&mut output, value).map_err(parse_error)?;
    debug_assert!(output.0.len() <= OUTPUT);
    String::from_utf8(output.0).map_err(parse_error)
}
