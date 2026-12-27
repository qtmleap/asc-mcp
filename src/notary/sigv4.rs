//! AWS Signature Version 4 signing for the Apple-issued, STS-scoped S3 upload
//! credentials. Only the `us-west-2` / `s3` scope used by Apple's notary bucket
//! is supported. Secrets stay in `Zeroizing` buffers and signed header values are
//! marked sensitive so they never appear in `Debug` output.
use anyhow::{Result, anyhow, bail, ensure};
use hmac::{Hmac, Mac};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
use std::fmt;
use url::Url;
use zeroize::Zeroizing;

pub const REGION: &str = "us-west-2";
pub const SERVICE: &str = "s3";
/// SHA-256 of the empty payload.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub struct StsCredentials {
    pub access_key_id: String,
    pub secret_access_key: Zeroizing<String>,
    pub session_token: Zeroizing<String>,
}

impl fmt::Debug for StsCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StsCredentials")
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[REDACTED]")
            .field("session_token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct S3SignedUrl {
    pub url: Url,
    pub host_header: String,
    pub canonical_uri: String,
    pub canonical_query: String,
}

pub struct SigV4Request<'a> {
    pub creds: &'a StsCredentials,
    pub method: &'a reqwest::Method,
    pub target_url: &'a S3SignedUrl,
    pub content_type: Option<&'a str>,
    pub content_length: Option<u64>,
    pub payload_sha256_hex: &'a str,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

/// RFC 3986 encoding as required by SigV4: every byte except the unreserved
/// set (`A-Za-z0-9-_.~`) is percent-encoded; `/` is kept when `keep_slash`.
pub fn aws_uri_encode(input: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved || (keep_slash && byte == b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn validate_s3_bucket(bucket: &str) -> Result<()> {
    let bytes = bucket.as_bytes();
    let edge = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    ensure!(
        (3..=63).contains(&bytes.len())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            && bytes.first().is_some_and(edge)
            && bytes.last().is_some_and(edge),
        "Apple Notary API returned an invalid S3 bucket name"
    );
    Ok(())
}

pub fn validate_s3_object_key(object: &str) -> Result<()> {
    ensure!(
        (1..=1024).contains(&object.len())
            && !object.starts_with('/')
            && !object.chars().any(char::is_control)
            && !object.split('/').any(|seg| seg == "." || seg == ".."),
        "Apple Notary API returned an invalid S3 object key"
    );
    Ok(())
}

/// `Host` header value as hyper sends it: default ports are omitted.
pub fn host_header_value(url: &Url) -> Result<String> {
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("S3 endpoint has no host"))?;
    Ok(match url.port() {
        Some(port) if Some(port) != default_port(url.scheme()) => format!("{host}:{port}"),
        _ => host.to_string(),
    })
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// Builds the request URL plus its canonical URI/query. Production uses the
/// virtual-hosted `us-west-2` endpoint; a loopback test endpoint uses path style.
pub fn build_s3_url(
    s3_endpoint: Option<&Url>,
    bucket: &str,
    object: &str,
    query: &[(&str, Option<&str>)],
) -> Result<S3SignedUrl> {
    validate_s3_bucket(bucket)?;
    validate_s3_object_key(object)?;
    let encoded_key = aws_uri_encode(object, true);
    let (mut url, host_header, canonical_uri) = match s3_endpoint {
        None => {
            let host = format!("{bucket}.s3.{REGION}.amazonaws.com");
            let url = Url::parse(&format!("https://{host}/{encoded_key}"))?;
            (url, host, format!("/{encoded_key}"))
        }
        Some(base) => {
            let host = host_header_value(base)?;
            let url = Url::parse(&format!(
                "{}://{host}/{bucket}/{encoded_key}",
                base.scheme()
            ))?;
            (url, host, format!("/{bucket}/{encoded_key}"))
        }
    };
    ensure!(
        url.path() == canonical_uri,
        "S3 object key does not round-trip"
    );
    let mut encoded: Vec<(String, Option<String>)> = query
        .iter()
        .map(|(k, v)| {
            (
                aws_uri_encode(k, false),
                v.map(|v| aws_uri_encode(v, false)),
            )
        })
        .collect();
    encoded.sort_by(|a, b| {
        (a.0.as_str(), a.1.as_deref().unwrap_or(""))
            .cmp(&(b.0.as_str(), b.1.as_deref().unwrap_or("")))
    });
    let canonical_query = encoded
        .iter()
        .map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("")))
        .collect::<Vec<_>>()
        .join("&");
    let wire_query = encoded
        .iter()
        .map(|(k, v)| match v {
            Some(v) => format!("{k}={v}"),
            None => k.clone(),
        })
        .collect::<Vec<_>>()
        .join("&");
    if !wire_query.is_empty() {
        url.set_query(Some(&wire_query));
    }
    Ok(S3SignedUrl {
        url,
        host_header,
        canonical_uri,
        canonical_query,
    })
}

fn hmac(key: &[u8], data: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|_| anyhow!("invalid HMAC key length"))?;
    mac.update(data);
    Ok(Zeroizing::new(mac.finalize().into_bytes().into()))
}

/// Sorted `(lowercase-name, value)` pairs that are signed and sent.
fn signed_header_pairs(req: &SigV4Request<'_>, amz_date: &str) -> Vec<(&'static str, String)> {
    let mut headers = vec![("host", req.target_url.host_header.clone())];
    if let Some(length) = req.content_length {
        headers.push(("content-length", length.to_string()));
    }
    if let Some(content_type) = req.content_type {
        headers.push(("content-type", content_type.to_string()));
    }
    headers.push(("x-amz-content-sha256", req.payload_sha256_hex.to_string()));
    headers.push(("x-amz-date", amz_date.to_string()));
    headers.push(("x-amz-security-token", req.creds.session_token.to_string()));
    headers.sort_by(|a, b| a.0.cmp(b.0));
    headers
}

/// Returns `(canonical_request, signed_headers)`.
pub(crate) fn canonical_request(req: &SigV4Request<'_>, amz_date: &str) -> (String, String) {
    let headers = signed_header_pairs(req, amz_date);
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let signed = headers
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        req.method.as_str(),
        req.target_url.canonical_uri,
        req.target_url.canonical_query,
        canonical_headers,
        signed,
        req.payload_sha256_hex
    );
    (canonical, signed)
}

/// Returns `(signature_hex, signed_headers, amz_date)`.
pub(crate) fn signature(req: &SigV4Request<'_>) -> Result<(String, String, String)> {
    let amz_date = req.timestamp.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = req.timestamp.format("%Y%m%d").to_string();
    let (canonical, signed) = canonical_request(req, &amz_date);
    let scope = format!("{date_stamp}/{REGION}/{SERVICE}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    );
    let k_secret =
        Zeroizing::new(format!("AWS4{}", req.creds.secret_access_key.as_str()).into_bytes());
    let k_date = hmac(&k_secret, date_stamp.as_bytes())?;
    let k_region = hmac(&*k_date, REGION.as_bytes())?;
    let k_service = hmac(&*k_region, SERVICE.as_bytes())?;
    let k_signing = hmac(&*k_service, b"aws4_request")?;
    let sig = hmac(&*k_signing, string_to_sign.as_bytes())?;
    Ok((hex::encode(*sig), signed, amz_date))
}

/// Produces every header the request must carry (including `host`).
pub fn sign_s3_request(req: &SigV4Request<'_>) -> Result<HeaderMap> {
    validate_access_key(&req.creds.access_key_id)?;
    let (sig, signed, amz_date) = signature(req)?;
    let date_stamp = req.timestamp.format("%Y%m%d").to_string();
    let mut map = HeaderMap::new();
    for (name, value) in signed_header_pairs(req, &amz_date) {
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| anyhow!("S3 request header contains invalid characters"))?;
        if name == "x-amz-security-token" {
            value.set_sensitive(true);
        }
        map.insert(HeaderName::from_static(name), value);
    }
    let mut auth = HeaderValue::from_str(&format!(
        "AWS4-HMAC-SHA256 Credential={}/{date_stamp}/{REGION}/{SERVICE}/aws4_request, SignedHeaders={signed}, Signature={sig}",
        req.creds.access_key_id
    ))
    .map_err(|_| anyhow!("S3 authorization header is invalid"))?;
    auth.set_sensitive(true);
    map.insert(reqwest::header::AUTHORIZATION, auth);
    Ok(map)
}

fn validate_access_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
        bail!("Apple Notary API returned an invalid S3 access key id")
    }
    Ok(())
}

#[cfg(test)]
#[path = "sigv4_tests.rs"]
mod tests;
