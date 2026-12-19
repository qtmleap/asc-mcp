//! Unauthenticated (SigV4-only) S3 transport for notary uploads. Small files
//! use a single streamed `PutObject`; larger files use multipart upload.
use super::{
    files::{OpenedArtifact, read_at_chunk, verify_unchanged_size},
    sigv4::{SigV4Request, StsCredentials, build_s3_url, sign_s3_request},
};
use anyhow::{Result, anyhow};
use reqwest::Method;
use sha2::{Digest, Sha256};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use tokio::{io::ReadBuf, sync::mpsc};
use tokio_util::{bytes::Bytes, io::ReaderStream};
use url::Url;

pub const DEFAULT_MULTIPART_THRESHOLD: u64 = 64 * 1024 * 1024;
pub const DEFAULT_PART_SIZE: usize = 16 * 1024 * 1024;
pub(crate) const MAX_ATTEMPTS: u32 = 3;
const CHUNK: usize = 64 * 1024;
const MODIFIED: &str = "artifact modified concurrently during upload";

#[derive(Clone, Debug)]
pub struct S3UploadConfig {
    /// Files strictly larger than this use multipart upload.
    pub multipart_threshold: u64,
    pub part_size: usize,
}

impl Default for S3UploadConfig {
    fn default() -> Self {
        Self {
            multipart_threshold: DEFAULT_MULTIPART_THRESHOLD,
            part_size: DEFAULT_PART_SIZE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct S3Target {
    pub bucket: String,
    pub object: String,
    /// Loopback test endpoint (path-style); `None` targets AWS `us-west-2`.
    pub endpoint: Option<Url>,
}

#[derive(Debug)]
pub enum UploadFailure {
    /// The object was definitely not stored.
    Confirmed {
        reason: String,
        multipart_aborted: bool,
    },
    /// S3 may or may not have stored the object.
    Ambiguous { reason: String },
}

#[derive(Debug)]
pub struct UploadReceipt {
    pub mode: &'static str,
    pub parts_uploaded: u32,
}

/// Everything needed to sign S3 requests; cheap to clone into spawned tasks.
#[derive(Clone)]
pub struct S3Session {
    pub(crate) client: reqwest::Client,
    pub(crate) creds: Arc<StsCredentials>,
    pub(crate) target: S3Target,
}

/// Request body plus the signed metadata describing it.
pub(crate) struct Payload<'a> {
    pub body: reqwest::Body,
    pub length: Option<u64>,
    pub content_type: Option<&'a str>,
    pub sha256_hex: &'a str,
}

pub(crate) enum SendError {
    Setup(anyhow::Error),
    Transport { timeout: bool },
}

impl S3Session {
    pub fn new(creds: StsCredentials, target: S3Target) -> Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| anyhow!("unable to build S3 client"))?;
        Ok(Self {
            client,
            creds: Arc::new(creds),
            target,
        })
    }

    /// Signs (with a fresh timestamp) and sends one request.
    pub(crate) async fn send(
        &self,
        method: Method,
        query: &[(&str, Option<&str>)],
        payload: Payload<'_>,
        timeout: Duration,
    ) -> Result<reqwest::Response, SendError> {
        let t = &self.target;
        let url = build_s3_url(t.endpoint.as_ref(), &t.bucket, &t.object, query)
            .map_err(SendError::Setup)?;
        let headers = sign_s3_request(&SigV4Request {
            creds: &self.creds,
            method: &method,
            target_url: &url,
            content_type: payload.content_type,
            content_length: payload.length,
            payload_sha256_hex: payload.sha256_hex,
            timestamp: chrono::Utc::now(),
        })
        .map_err(SendError::Setup)?;
        self.client
            .request(method, url.url)
            .headers(headers)
            .body(payload.body)
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| SendError::Transport {
                timeout: e.is_timeout(),
            })
    }
}

pub(crate) fn transport_reason(stage: &str, timeout: bool) -> String {
    if timeout {
        format!("{stage} timed out")
    } else {
        format!("{stage} transport failed")
    }
}

/// Reads at most `max` bytes of a response body.
pub(crate) async fn read_bounded(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err(anyhow!("S3 response exceeds size limit"));
    }
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("unable to read S3 response"))?
    {
        if chunk.len() > max - out.len() {
            return Err(anyhow!("S3 response exceeds size limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// `HTTP <status>` plus the sanitized S3 `<Code>` when present.
pub(crate) async fn s3_status_error(stage: &str, response: reqwest::Response) -> String {
    let status = response.status().as_u16();
    let code = read_bounded(response, 64 * 1024)
        .await
        .ok()
        .and_then(|body| super::multipart::parse_s3_xml(&body).ok())
        .and_then(|xml| xml.child("Code").map(|c| super::redact::redact(c, 64)));
    match code {
        Some(code) if !code.is_empty() => format!("{stage} returned HTTP {status} ({code})"),
        _ => format!("{stage} returned HTTP {status}"),
    }
}

/// Uploads the artifact (single `PutObject` or multipart) before `deadline`.
pub async fn upload_artifact(
    session: &S3Session,
    artifact: &OpenedArtifact,
    config: &S3UploadConfig,
    deadline: Instant,
) -> Result<UploadReceipt, UploadFailure> {
    if artifact.expected_size > config.multipart_threshold {
        return super::multipart::upload_multipart(session, artifact, config, deadline).await;
    }
    put_object(session, artifact, deadline).await?;
    Ok(UploadReceipt {
        mode: "single",
        parts_uploaded: 1,
    })
}

async fn put_object(
    session: &S3Session,
    artifact: &OpenedArtifact,
    deadline: Instant,
) -> Result<(), UploadFailure> {
    let mut fully_sent_once = false;
    // Once any attempt streamed the whole body, S3 may have stored it, so
    // every later failure is ambiguous rather than confirmed.
    let failure = |reason: String, fully_sent_once: bool| {
        if fully_sent_once {
            UploadFailure::Ambiguous { reason }
        } else {
            UploadFailure::Confirmed {
                reason,
                multipart_aborted: false,
            }
        }
    };
    let mut last = String::from("S3 PutObject failed");
    for attempt in 0..MAX_ATTEMPTS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            last = "S3 PutObject exceeded the upload time budget".into();
            break;
        }
        let state = BodyState::default();
        let body = build_pread_body(artifact.clone(), state.clone());
        let sent = session
            .send(
                Method::PUT,
                &[],
                Payload {
                    body,
                    length: Some(artifact.expected_size),
                    content_type: Some("application/octet-stream"),
                    sha256_hex: &artifact.sha256_hex,
                },
                remaining,
            )
            .await;
        if state.modified.load(Ordering::Acquire) {
            return Err(failure(MODIFIED.into(), fully_sent_once));
        }
        let retry_wait = Duration::from_millis(200 * u64::from(attempt + 1));
        match sent {
            Err(SendError::Setup(e)) => return Err(failure(e.to_string(), fully_sent_once)),
            Err(SendError::Transport { timeout }) => {
                fully_sent_once |= state.complete.load(Ordering::Acquire);
                last = transport_reason("S3 PutObject", timeout);
            }
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => {
                let status = resp.status().as_u16();
                last = s3_status_error("S3 PutObject", resp).await;
                if status != 429 && status < 500 {
                    break;
                }
            }
        }
        if attempt + 1 < MAX_ATTEMPTS
            && deadline.saturating_duration_since(Instant::now()) > retry_wait
        {
            tokio::time::sleep(retry_wait).await;
        } else {
            break;
        }
    }
    Err(failure(last, fully_sent_once))
}

#[derive(Clone, Default)]
pub(crate) struct BodyState {
    /// The final chunk was handed to the HTTP stack.
    pub complete: Arc<AtomicBool>,
    /// The file changed while streaming; the body was aborted.
    pub modified: Arc<AtomicBool>,
}

/// `AsyncRead` over a bounded channel of chunks produced by positional reads.
struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Bytes>>,
    current: Bytes,
}

impl tokio::io::AsyncRead for ChannelReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            if !self.current.is_empty() {
                let n = self.current.len().min(buf.remaining());
                let chunk = self.current.split_to(n);
                buf.put_slice(&chunk);
                return Poll::Ready(Ok(()));
            }
            match ready!(self.rx.poll_recv(cx)) {
                Some(Ok(bytes)) => self.current = bytes,
                Some(Err(e)) => return Poll::Ready(Err(e)),
                None => return Poll::Ready(Ok(())),
            }
        }
    }
}

/// Streams the artifact from offset 0 with `pread` (independent of any other
/// attempt). Before the final chunk it re-verifies size, EOF and SHA-256 and
/// yields an error instead, so a modified file never completes the body.
pub(crate) fn build_pread_body(artifact: OpenedArtifact, state: BodyState) -> reqwest::Body {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(2);
    tokio::task::spawn_blocking(move || {
        let mut hasher = Sha256::new();
        let mut offset = 0u64;
        while offset < artifact.expected_size {
            let want = (artifact.expected_size - offset).min(CHUNK as u64) as usize;
            let mut buf = vec![0u8; want];
            let read = read_at_chunk(&artifact.file, offset, &mut buf);
            let n = match read {
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    return;
                }
            };
            if n != want {
                state.modified.store(true, Ordering::Release);
                let _ = tx.blocking_send(Err(io::Error::other(MODIFIED)));
                return;
            }
            hasher.update(&buf);
            offset += n as u64;
            let last = offset == artifact.expected_size;
            if last {
                let digest = hex::encode(std::mem::take(&mut hasher).finalize());
                let unchanged = verify_unchanged_size(&artifact).unwrap_or(false);
                if !unchanged || digest != artifact.sha256_hex {
                    state.modified.store(true, Ordering::Release);
                    let _ = tx.blocking_send(Err(io::Error::other(MODIFIED)));
                    return;
                }
            }
            if tx.blocking_send(Ok(Bytes::from(buf))).is_err() {
                return;
            }
            if last {
                state.complete.store(true, Ordering::Release);
            }
        }
    });
    let reader = ChannelReader {
        rx,
        current: Bytes::new(),
    };
    reqwest::Body::wrap_stream(ReaderStream::with_capacity(reader, CHUNK))
}

#[cfg(all(test, unix))]
#[path = "s3_tests.rs"]
mod tests;
