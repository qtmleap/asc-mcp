//! Key, resource-type and URL based redaction.
use serde_json::Value;
use std::sync::Mutex;
use url::Url;

/// Prefixes that identify our placeholders, so they are never written back.
const MARKERS: [&str; 2] = ["[REDACTED by asc-mcp", "[OMITTED by asc-mcp"];
pub const SECRET: &str = "[REDACTED by asc-mcp]";
pub const SIGNED_URL: &str = "[REDACTED by asc-mcp: signed URL]";
pub const PERSONAL: &str = "[REDACTED by asc-mcp: personal data]";

#[derive(Debug, Default)]
pub struct Policy {
    pub include_content: bool,
    pub include_signed_urls: bool,
    pub personal: bool,
}

/// Secret values resolved on this server; scrubbed wherever they reappear.
static KNOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn remember(secret: &str) {
    if secret.len() < 4 {
        return;
    }
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if !known.iter().any(|k| k == secret) {
        known.push(secret.to_owned());
    }
}

pub fn contains_marker(value: &Value) -> bool {
    match value {
        Value::String(s) => MARKERS.iter().any(|marker| s.contains(marker)),
        Value::Array(items) => items.iter().any(contains_marker),
        Value::Object(map) => map.values().any(contains_marker),
        _ => false,
    }
}

/// Where a value sits, as far as redaction cares.
#[derive(Clone, Copy, Default)]
struct Context {
    /// Inside a resource whose `url` fields are download links.
    download_resource: bool,
    upload_operations: bool,
    request_headers: bool,
}

pub fn redact(value: &mut Value, policy: &Policy) {
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    walk(value, policy, Context::default(), &known);
}

fn normalize(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_secret_key(key: &str) -> bool {
    let secret = ["password", "passwd", "secret", "privatekey"]
        .iter()
        .any(|part| key.contains(part));
    // References and descriptions of a secret are not the secret.
    secret
        && !["ref", "path", "required", "name", "env", "id"]
            .iter()
            .any(|suffix| key.ends_with(suffix))
}

fn is_personal_key(key: &str) -> bool {
    matches!(
        key,
        "email"
            | "firstname"
            | "lastname"
            | "username"
            | "udid"
            | "phonenumber"
            | "acaccountname"
            | "demoaccountname"
            | "contactemail"
            | "contactphone"
            | "contactfirstname"
            | "contactlastname"
            | "feedbackemail"
            | "useremail"
            | "userfirstname"
            | "userlastname"
    )
}

fn is_download_resource(kind: &str) -> bool {
    kind.starts_with("alternativeDistributionPackage")
        || matches!(
            kind,
            "analyticsReportSegments"
                | "betaFeedbackScreenshotSubmissions"
                | "inAppPurchaseContents"
                | "ciArtifacts"
                | "appEncryptionDeclarationDocuments"
        )
}

/// Replace a whole value under a sensitive key (strings and string lists).
fn replace(value: &mut Value, marker: &str) -> bool {
    match value {
        Value::String(s) if !s.is_empty() => *s = marker.to_owned(),
        Value::Array(items) if items.iter().all(Value::is_string) && !items.is_empty() => {
            items.iter_mut().for_each(|item| *item = marker.into());
        }
        _ => return false,
    }
    true
}

fn walk(value: &mut Value, policy: &Policy, context: Context, known: &[String]) {
    match value {
        Value::String(s) => {
            for secret in known {
                if s.contains(secret.as_str()) {
                    *s = s.replace(secret.as_str(), SECRET);
                }
            }
            if let Some(clean) = scrub_urls(s, policy.include_signed_urls) {
                *s = clean;
            }
        }
        Value::Array(items) => {
            for item in items {
                walk(item, policy, context, known);
            }
        }
        Value::Object(map) => {
            let mut context = context;
            if let Some(kind) = map.get("type").and_then(Value::as_str)
                && (map.contains_key("attributes") || map.contains_key("id"))
            {
                context.download_resource = is_download_resource(kind);
            }
            for (key, child) in map.iter_mut() {
                let name = normalize(key);
                if is_secret_key(&name) && replace(child, SECRET) {
                    continue;
                }
                if matches!(name.as_str(), "profilecontent" | "certificatecontent") {
                    if !policy.include_content
                        && let Some(length) = child.as_str().map(str::len)
                        && length > 0
                    {
                        *child = format!(
                            "[OMITTED by asc-mcp: {length} characters; pass include_content=true]"
                        )
                        .into();
                    }
                    continue;
                }
                if policy.personal && is_personal_key(&name) && replace(child, PERSONAL) {
                    continue;
                }
                let link = matches!(
                    name.as_str(),
                    "downloadurl" | "uploadurl" | "dsymurl" | "signedurl" | "presignedurl"
                ) || (name == "url"
                    && (context.download_resource || context.upload_operations))
                    || (name == "value" && context.request_headers);
                if link && !policy.include_signed_urls && replace(child, SIGNED_URL) {
                    continue;
                }
                let mut inner = context;
                inner.upload_operations |= name == "uploadoperations";
                inner.request_headers |= name == "requestheaders";
                walk(child, policy, inner, known);
            }
        }
        _ => {}
    }
}

const SIGNATURE_PARAMETERS: [&str; 15] = [
    "x-amz-signature",
    "x-amz-credential",
    "x-amz-security-token",
    "x-goog-signature",
    "x-goog-credential",
    "signature",
    "sig",
    "awsaccesskeyid",
    "accesskey",
    "access_token",
    "token",
    "hmac",
    "hdnea",
    "hdnts",
    "__token__",
];

fn is_signed(candidate: &str) -> bool {
    Url::parse(candidate).is_ok_and(|url| {
        !url.username().is_empty()
            || url.password().is_some()
            || url
                .query_pairs()
                .any(|(key, _)| SIGNATURE_PARAMETERS.contains(&key.to_ascii_lowercase().as_str()))
    })
}

/// Replace signed or credential-bearing URLs anywhere in a text.
fn scrub_urls(text: &str, keep: bool) -> Option<String> {
    if keep || !text.contains("://") {
        return None;
    }
    let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '\\');
    let mut out = text.to_owned();
    let mut changed = false;
    for word in text.split(ends) {
        let Some(start) = word.find("https://").or_else(|| word.find("http://")) else {
            continue;
        };
        let candidate = word[start..].trim_end_matches([')', ']', ',', '.', ';']);
        if is_signed(candidate) {
            out = out.replace(candidate, SIGNED_URL);
            changed = true;
        }
    }
    changed.then_some(out)
}
