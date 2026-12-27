//! Strict, bounded parser for the tiny S3 control-plane XML documents
//! (`InitiateMultipartUploadResult`, `CompleteMultipartUploadResult`, `Error`).
//! DTDs, comments, CDATA and processing instructions are rejected outright.
use anyhow::{Result, anyhow, bail};

pub const MAX_XML_BYTES: usize = 256 * 1024;
const MAX_DEPTH: usize = 16;

#[derive(Debug, PartialEq, Eq)]
pub struct S3Xml {
    /// Local (namespace-prefix-free) root element name.
    pub root_name: String,
    /// Local name and unescaped direct text of each direct child of the root.
    pub direct_children: Vec<(String, String)>,
}

impl S3Xml {
    pub fn child(&self, name: &str) -> Option<&str> {
        self.direct_children
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn skip_ws(s: &str) -> &str {
    s.trim_start_matches(is_ws)
}

fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, l)| l)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(':')
        && !name.ends_with(':')
        && name.chars().all(|c| {
            !is_ws(c) && !matches!(c, '<' | '>' | '"' | '\'' | '=' | '/' | '&' | '?' | '!')
        })
}

pub fn unescape(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        let end = tail
            .find(';')
            .filter(|&e| e <= 12)
            .ok_or_else(|| anyhow!("malformed XML entity"))?;
        let entity = &tail[..end];
        let ch = match entity {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = if let Some(hex) = entity.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = entity.strip_prefix('#') {
                    dec.parse::<u32>().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32)
                    .ok_or_else(|| anyhow!("malformed XML entity"))?
            }
        };
        out.push(ch);
        rest = &tail[end + 1..];
    }
    if rest.contains('<') {
        bail!("malformed XML text")
    }
    out.push_str(rest);
    Ok(out)
}

/// Parses `<name attr="v" ...>` / `<name/>` after the leading `<`.
/// Returns `(name, self_closing, rest_after_tag)`.
fn start_tag(s: &str) -> Result<(&str, bool, &str)> {
    let name_end = s
        .find(|c: char| is_ws(c) || c == '>' || c == '/')
        .ok_or_else(|| anyhow!("unterminated XML tag"))?;
    let name = &s[..name_end];
    if !valid_name(name) {
        bail!("invalid XML element name")
    }
    let mut rest = &s[name_end..];
    loop {
        rest = skip_ws(rest);
        if let Some(after) = rest.strip_prefix("/>") {
            return Ok((name, true, after));
        }
        if let Some(after) = rest.strip_prefix('>') {
            return Ok((name, false, after));
        }
        let eq = rest
            .find('=')
            .ok_or_else(|| anyhow!("malformed XML attribute"))?;
        if !valid_name(rest[..eq].trim_end_matches(is_ws)) {
            bail!("malformed XML attribute")
        }
        rest = skip_ws(&rest[eq + 1..]);
        let quote = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
            .ok_or_else(|| anyhow!("unquoted XML attribute"))?;
        let close = rest[1..]
            .find(quote)
            .ok_or_else(|| anyhow!("unterminated XML attribute"))?;
        let value = &rest[1..1 + close];
        if value.contains('<') {
            bail!("malformed XML attribute")
        }
        unescape(value)?;
        let after = &rest[close + 2..];
        if !after.starts_with(|c: char| is_ws(c) || c == '>' || c == '/') {
            bail!("malformed XML attribute")
        }
        rest = after;
    }
}

pub fn parse_s3_xml(input: &[u8]) -> Result<S3Xml> {
    if input.len() > MAX_XML_BYTES {
        bail!("S3 XML response exceeds size limit")
    }
    let text = std::str::from_utf8(input).map_err(|_| anyhow!("S3 XML is not UTF-8"))?;
    let mut s = skip_ws(text.strip_prefix('\u{feff}').unwrap_or(text));
    if let Some(decl) = s.strip_prefix("<?xml") {
        let end = decl
            .find("?>")
            .ok_or_else(|| anyhow!("malformed XML declaration"))?;
        s = skip_ws(&decl[end + 2..]);
    }
    let mut stack: Vec<&str> = Vec::new();
    let mut root: Option<String> = None;
    let mut children: Vec<(String, String)> = Vec::new();
    loop {
        let lt = s.find('<');
        let text_part = &s[..lt.unwrap_or(s.len())];
        match stack.len() {
            0 if !text_part.chars().all(is_ws) => bail!("unexpected text outside XML root"),
            0 => {}
            2 => {
                let value = unescape(text_part)?;
                if let Some(last) = children.last_mut() {
                    last.1.push_str(&value);
                }
            }
            _ => {
                unescape(text_part)?;
            }
        }
        let Some(lt) = lt else { break };
        let tag = &s[lt + 1..];
        if tag.starts_with('!') || tag.starts_with('?') {
            bail!("XML declarations, comments and CDATA are not supported")
        }
        if let Some(end) = tag.strip_prefix('/') {
            let close = end
                .find('>')
                .ok_or_else(|| anyhow!("unterminated XML tag"))?;
            let name = end[..close].trim_end_matches(is_ws);
            if stack.pop() != Some(name) {
                bail!("mismatched XML closing tag")
            }
            s = &end[close + 1..];
            if stack.is_empty() {
                if !s.chars().all(is_ws) {
                    bail!("trailing data after XML root element")
                }
                break;
            }
            continue;
        }
        if stack.is_empty() && root.is_some() {
            bail!("multiple XML root elements")
        }
        let (name, self_closing, rest) = start_tag(tag)?;
        match stack.len() {
            0 => root = Some(local(name).to_string()),
            1 => children.push((local(name).to_string(), String::new())),
            _ => {}
        }
        s = rest;
        if self_closing {
            if stack.is_empty() {
                if !s.chars().all(is_ws) {
                    bail!("trailing data after XML root element")
                }
                break;
            }
            continue;
        }
        stack.push(name);
        if stack.len() > MAX_DEPTH {
            bail!("S3 XML nesting is too deep")
        }
    }
    if !stack.is_empty() {
        bail!("unterminated XML document")
    }
    let root_name = root.ok_or_else(|| anyhow!("empty XML document"))?;
    Ok(S3Xml {
        root_name,
        direct_children: children,
    })
}

/// Escapes text for element content / attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "xml_tests.rs"]
mod tests;
