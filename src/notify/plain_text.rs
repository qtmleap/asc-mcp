//! Lossy conversion of untrusted HTML or plain text to a single line of text.

/// Longest entity body looked for after `&`, such as `#x10FFFF`.
const MAX_ENTITY: usize = 8;

/// Drop tags, comments, scripts and styles; decode basic entities once; remove
/// control and bidirectional formatting characters; collapse whitespace.
pub(super) fn from_html(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        push(&mut out, &rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix('&') {
            match entity(after) {
                Some((c, length)) => {
                    push(&mut out, c.encode_utf8(&mut [0; 4]));
                    rest = &after[length..];
                }
                None => {
                    out.push('&');
                    rest = after;
                }
            }
        } else if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
        } else if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)) {
            let name = tag_name(rest);
            // An unterminated tag hides the rest instead of showing markup.
            rest = tag_end(rest).map_or("", |end| &rest[end..]);
            if matches!(name.as_str(), "script" | "style") {
                rest = skip_element(rest, &name);
            }
            if !is_inline(&name) {
                push(&mut out, " ");
            }
        } else {
            out.push('<');
            rest = &rest[1..];
        }
    }
    push(&mut out, rest);
    out.truncate(out.trim_end().len());
    out
}

/// The same cleanup for text that is not markup, so `<` and `&` stay literal.
pub(super) fn from_plain(text: &str) -> String {
    let mut out = String::new();
    push(&mut out, text);
    out.truncate(out.trim_end().len());
    out
}

fn push(out: &mut String, text: &str) {
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else if !c.is_control() && !is_bidi_control(c) {
            out.push(c);
        }
    }
}

/// These can make a message display in a different order than it reads.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// The decoded character and the byte length of the entity after `&`.
fn entity(after: &str) -> Option<(char, usize)> {
    let end = after.bytes().take(MAX_ENTITY + 1).position(|b| b == b';')?;
    let decoded = match &after[..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        name => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)?
        }
    };
    Some((decoded, end + 1))
}

fn tag_name(tag: &str) -> String {
    tag[1..]
        .trim_start_matches('/')
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Offset just after the `>` that closes the tag; quoted values may hold `>`.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    let mut previous = b'<';
    for (index, byte) in tag.bytes().enumerate().skip(1) {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'>' => return Some(index + 1),
            None if matches!(byte, b'"' | b'\'') && previous == b'=' => quote = Some(byte),
            None => {}
        }
        if !byte.is_ascii_whitespace() {
            previous = byte;
        }
    }
    None
}

/// Text after the closing tag of a `script` or `style` element.
fn skip_element<'a>(text: &'a str, name: &str) -> &'a str {
    let mut rest = text;
    while let Some(at) = rest.find("</") {
        rest = &rest[at..];
        if tag_name(rest) == name {
            return tag_end(rest).map_or("", |end| &rest[end..]);
        }
        rest = &rest[2..];
    }
    ""
}

/// Tags inside a word, which must not split it.
fn is_inline(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr"
            | "b"
            | "code"
            | "em"
            | "font"
            | "i"
            | "mark"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "sub"
            | "sup"
            | "u"
    )
}
