//! Secret redaction for text echoed from Apple (error details, developer log
//! fields): presigned URLs, bearer/JWT tokens, AWS SigV4/STS parameters and
//! long opaque tokens are replaced before anything reaches an MCP client.
use serde_json::Value;

pub const URL_MARK: &str = "[REDACTED_URL]";
pub const MARK: &str = "[REDACTED]";

/// Query/header/JSON keys whose values are always secret (matched
/// case-insensitively, followed by `=` or `:`).
const SECRET_KEYS: &[&str] = &[
    "x-amz-security-token",
    "x-amz-signature",
    "x-amz-credential",
    "awssecretaccesskey",
    "awssessiontoken",
    "awsaccesskeyid",
    "aws_secret_access_key",
    "aws_session_token",
    "developerlogurl",
    "authorization",
];
/// Opaque base64/base64url runs at least this long are treated as tokens.
const LONG_TOKEN: usize = 160;

fn url_end(b: u8) -> bool {
    b.is_ascii_whitespace() || b"\"'<>()[]{}\\`,|^".contains(&b)
}

fn value_end(b: u8) -> bool {
    b.is_ascii_whitespace() || b"\"'&,;<>(){}[]\\".contains(&b)
}

fn redact_urls(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &lower[i..];
        let next = [rest.find("https://"), rest.find("http://")]
            .into_iter()
            .flatten()
            .min();
        let Some(off) = next else {
            out.push_str(&text[i..]);
            break;
        };
        let start = i + off;
        let mut end = start;
        while end < bytes.len() && !url_end(bytes[end]) {
            end += 1;
        }
        out.push_str(&text[i..start]);
        let url = &text[start..end];
        if url.contains('?') || url.contains('@') {
            out.push_str(URL_MARK);
        } else {
            out.push_str(url);
        }
        i = end;
    }
    out
}

/// Replaces the value after `key` (`key=v`, `key: v`, `"key":"v"`).
fn redact_key(text: &str, key: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(off) = lower[i..].find(key) {
        let after_key = i + off + key.len();
        let mut j = after_key;
        let skip = |j: &mut usize, set: &[u8]| {
            while *j < bytes.len() && set.contains(&bytes[*j]) {
                *j += 1;
            }
        };
        skip(&mut j, b"\"' \t");
        if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
            j += 1;
            skip(&mut j, b"\"' \t");
            if lower[j..].starts_with("bearer ") {
                j += "bearer ".len();
            }
            let mut end = j;
            while end < bytes.len() && !value_end(bytes[end]) {
                end += 1;
            }
            if end > j {
                out.push_str(&text[i..j]);
                out.push_str(MARK);
                i = end;
                continue;
            }
        }
        out.push_str(&text[i..after_key]);
        i = after_key;
    }
    out.push_str(&text[i..]);
    out
}

fn redact_bearer(text: &str) -> String {
    redact_prefix(text, "bearer ")
}

fn redact_prefix(text: &str, prefix: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(off) = lower[i..].find(prefix) {
        let start = i + off + prefix.len();
        let mut end = start;
        while end < bytes.len() && !value_end(bytes[end]) {
            end += 1;
        }
        out.push_str(&text[i..start]);
        if end > start && !text[start..end].starts_with(MARK) {
            out.push_str(MARK);
        } else {
            out.push_str(&text[start..end]);
        }
        i = end;
    }
    out.push_str(&text[i..]);
    out
}

fn token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-_.+/=%".contains(&b)
}

fn is_jwt(run: &str) -> bool {
    let parts: Vec<&str> = run.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            p.len() >= 8
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// Long base64 run (STS session tokens) — not a file path, which has dots and
/// short `/`-separated segments.
fn is_opaque(run: &str) -> bool {
    run.len() >= LONG_TOKEN
        && !run.contains('.')
        && run.split('/').any(|segment| segment.len() >= 64)
}

/// JWT-like (`a.b.c` base64url) and long opaque token runs.
fn redact_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if !token_byte(bytes[i]) {
            let start = i;
            while i < bytes.len() && !token_byte(bytes[i]) {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        let start = i;
        while i < bytes.len() && token_byte(bytes[i]) {
            i += 1;
        }
        let run = &text[start..i];
        let trimmed = run.trim_matches('.');
        if is_jwt(trimmed) || is_opaque(trimmed) {
            out.push_str(MARK);
        } else {
            out.push_str(run);
        }
    }
    out
}

/// Redacts secrets (no length cap, control characters kept).
pub fn redact_secrets(text: &str) -> String {
    let mut out = redact_urls(text);
    for key in SECRET_KEYS {
        out = redact_key(&out, key);
    }
    out = redact_bearer(&out);
    redact_tokens(&out)
}

/// Removes control characters, redacts secrets, then caps to `max` chars.
pub fn redact(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    super::api::sanitize(&redact_secrets(&cleaned), max)
}

/// Recursively redacts every string (and object key) in a JSON value.
pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact_secrets(s)),
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let secret = SECRET_KEYS.contains(&k.to_ascii_lowercase().as_str());
                    let v = if secret && !v.is_null() {
                        Value::String(MARK.into())
                    } else {
                        redact_value(v)
                    };
                    (redact_secrets(k), v)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SECRETS: &[&str] = &[
        "SENTINELSIG",
        "SENTINELCRED",
        "SENTINELSTS",
        "SENTINELBEARER",
        "SENTINELSECRET",
        "eyJhbGciOiJFUzI1NiJ9",
    ];

    fn assert_clean(text: &str) {
        for s in SECRETS {
            assert!(!text.contains(s), "{s} leaked in {text}");
        }
    }

    #[test]
    fn strips_presigned_urls_tokens_and_sigv4_params() {
        let raw = "Upload failed for https://bucket.s3.amazonaws.com/o/App.dmg?X-Amz-Signature=SENTINELSIG&X-Amz-Credential=SENTINELCRED (retry) \
            X-Amz-Security-Token: SENTINELSTS; Authorization: Bearer SENTINELBEARER \
            {\"awsSecretAccessKey\":\"SENTINELSECRET\"} jwt eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJ0ZWFtLWlkIn0.c2lnbmF0dXJlLWJ5dGVz";
        let out = redact(raw, 4096);
        assert_clean(&out);
        assert!(out.contains(URL_MARK) && out.contains("(retry)"), "{out}");
        assert!(out.contains("Upload failed for"), "{out}");
        let plain = "see https://developer.apple.com/documentation/notary for help";
        assert_eq!(redact(plain, 4096), plain);
        assert_eq!(redact("Bearer", 64), "Bearer");
    }

    #[test]
    fn long_opaque_tokens_are_redacted_but_hashes_survive() {
        let sha = "a".repeat(64);
        let sts = format!("IQoJ{}", "b".repeat(300));
        let out = redact(&format!("sha256 {sha} token {sts}"), 4096);
        assert!(out.contains(&sha) && !out.contains(&sts), "{out}");
        let path = format!(
            "App.app/{}/MacOS/App",
            ["Contents/Frameworks/Foo.framework"; 8].join("/")
        );
        assert_eq!(redact(&path, 4096), path);
    }

    #[test]
    fn redacts_nested_json_values_and_keys() {
        let value = json!({"issues":[{"message":"fetch https://x.apple.com/l?sig=SENTINELSIG failed",
            "nested":{"awsSessionToken":"SENTINELSTS"}}],
            "https://k.test/?X-Amz-Signature=SENTINELSIG":1});
        let out = redact_value(&value).to_string();
        assert_clean(&out);
        assert!(out.contains(URL_MARK));
    }
}
