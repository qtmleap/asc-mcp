//! S3 multipart upload with cancellation-safe cleanup. Once an `UploadId`
//! exists, every exit path (error, early return, or the caller's future being
//! dropped) issues a bounded `AbortMultipartUpload`.
pub use super::xml::{S3Xml, parse_s3_xml};
use super::{
    files::{OpenedArtifact, read_at_chunk, verify_unchanged_size},
    s3::{
        MAX_ATTEMPTS, Payload, S3Session, S3UploadConfig, SendError, UploadFailure, UploadReceipt,
        read_bounded, s3_status_error, transport_reason,
    },
    sigv4::EMPTY_SHA256,
    xml::escape,
};
use reqwest::Method;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tokio_util::bytes::Bytes;

pub const MAX_PARTS: u64 = 10_000;
pub(crate) const ABORT_TIMEOUT: Duration = Duration::from_secs(15);
const CREATE_TIMEOUT: Duration = Duration::from_secs(30);
const MODIFIED: &str = "artifact modified concurrently during upload";
const STALLED: &str = "S3 upload exceeded its time budget (artifact read stalled)";

/// Test seam: milliseconds each blocking artifact read sleeps first.
#[cfg(test)]
pub(crate) static READ_STALL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Runs blocking filesystem work but stops waiting at `deadline`, so a stalled
/// read can never outlive the upload budget (the abort guard still runs).
pub(crate) async fn blocking_until<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, PartError> {
    let task = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        std::thread::sleep(Duration::from_millis(
            READ_STALL_MS.load(std::sync::atomic::Ordering::Relaxed),
        ));
        work()
    });
    match tokio::time::timeout_at(deadline.into(), task).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(_)) => Err(PartError::Confirmed("unable to read artifact".into())),
        Err(_) => Err(PartError::Confirmed(STALLED.into())),
    }
}

pub(crate) enum PartError {
    Confirmed(String),
    Ambiguous(String),
}

/// Aborts the multipart upload unless disarmed. `abort_now` hands the abort to
/// a spawned task first, so it completes even if the awaiting caller is dropped.
pub(crate) struct MultipartAbortGuard {
    session: S3Session,
    upload_id: Option<String>,
}

impl MultipartAbortGuard {
    fn new(session: S3Session, upload_id: String) -> Self {
        Self {
            session,
            upload_id: Some(upload_id),
        }
    }

    /// Returns `true` when S3 confirmed the abort.
    pub async fn abort_now(&mut self) -> bool {
        let Some(id) = self.upload_id.take() else {
            return false;
        };
        let handle = tokio::spawn(abort_multipart_upload(self.session.clone(), id));
        handle.await.unwrap_or(false)
    }

    pub fn disarm(&mut self) {
        self.upload_id = None;
    }
}

impl Drop for MultipartAbortGuard {
    fn drop(&mut self) {
        if let Some(id) = self.upload_id.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(abort_multipart_upload(self.session.clone(), id));
        }
    }
}

async fn abort_multipart_upload(session: S3Session, upload_id: String) -> bool {
    let payload = Payload {
        body: reqwest::Body::from(Vec::new()),
        length: None,
        content_type: None,
        sha256_hex: EMPTY_SHA256,
    };
    let query = [("uploadId", Some(upload_id.as_str()))];
    matches!(
        session.send(Method::DELETE, &query, payload, ABORT_TIMEOUT).await,
        Ok(resp) if resp.status().is_success()
    )
}

fn empty_payload() -> Payload<'static> {
    Payload {
        body: reqwest::Body::from(Vec::new()),
        length: None,
        content_type: None,
        sha256_hex: EMPTY_SHA256,
    }
}

/// `POST ?uploads` — a single attempt so a lost response cannot leave several
/// orphaned uploads behind.
async fn create_multipart_upload(session: &S3Session, deadline: Instant) -> Result<String, String> {
    let timeout = CREATE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
    if timeout.is_zero() {
        return Err("S3 upload exceeded its time budget".into());
    }
    let resp = match session
        .send(Method::POST, &[("uploads", None)], empty_payload(), timeout)
        .await
    {
        Ok(resp) => resp,
        Err(SendError::Setup(e)) => return Err(e.to_string()),
        Err(SendError::Transport { timeout }) => {
            return Err(transport_reason("S3 CreateMultipartUpload", timeout));
        }
    };
    if !resp.status().is_success() {
        return Err(s3_status_error("S3 CreateMultipartUpload", resp).await);
    }
    let body = read_bounded(resp, 64 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let xml = parse_s3_xml(&body).map_err(|e| format!("S3 CreateMultipartUpload: {e}"))?;
    if !matches!(
        xml.root_name.as_str(),
        "InitiateMultipartUploadResult" | "CreateMultipartUploadResult"
    ) {
        return Err("S3 CreateMultipartUpload returned an unexpected document".into());
    }
    match xml.child("UploadId") {
        Some(id) if !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control) => {
            Ok(id.to_string())
        }
        _ => Err("S3 CreateMultipartUpload returned no UploadId".into()),
    }
}

pub(crate) async fn upload_multipart(
    session: &S3Session,
    artifact: &OpenedArtifact,
    config: &S3UploadConfig,
    deadline: Instant,
) -> Result<UploadReceipt, UploadFailure> {
    let confirmed = |reason: String, aborted: bool| UploadFailure::Confirmed {
        reason,
        multipart_aborted: aborted,
    };
    let part_size = u64::try_from(config.part_size).unwrap_or(0);
    if part_size == 0 || artifact.expected_size.div_ceil(part_size) > MAX_PARTS {
        return Err(confirmed("invalid multipart part size".into(), false));
    }
    let upload_id = create_multipart_upload(session, deadline)
        .await
        .map_err(|reason| confirmed(reason, false))?;
    let mut guard = MultipartAbortGuard::new(session.clone(), upload_id.clone());
    match parts_and_complete(session, artifact, part_size, &upload_id, deadline).await {
        Ok(parts) => {
            guard.disarm();
            Ok(UploadReceipt {
                mode: "multipart",
                parts_uploaded: parts,
            })
        }
        Err(PartError::Confirmed(reason)) => {
            let aborted = guard.abort_now().await;
            Err(confirmed(reason, aborted))
        }
        Err(PartError::Ambiguous(reason)) => {
            guard.abort_now().await;
            Err(UploadFailure::Ambiguous { reason })
        }
    }
}

async fn read_part(
    artifact: &OpenedArtifact,
    offset: u64,
    len: usize,
    deadline: Instant,
) -> Result<Vec<u8>, PartError> {
    let art = artifact.clone();
    let read = blocking_until(deadline, move || {
        let mut buf = vec![0u8; len];
        read_at_chunk(&art.file, offset, &mut buf).map(|n| (n, buf))
    })
    .await?;
    match read {
        Ok((n, buf)) if n == len => Ok(buf),
        Ok(_) => Err(PartError::Confirmed(MODIFIED.into())),
        Err(_) => Err(PartError::Confirmed("unable to read artifact".into())),
    }
}

async fn parts_and_complete(
    session: &S3Session,
    artifact: &OpenedArtifact,
    part_size: u64,
    upload_id: &str,
    deadline: Instant,
) -> Result<u32, PartError> {
    let mut hasher = Sha256::new();
    let mut etags: Vec<String> = Vec::new();
    let mut offset = 0u64;
    let mut part_number: u32 = 0;
    while offset < artifact.expected_size {
        let remaining = artifact
            .expected_size
            .checked_sub(offset)
            .ok_or_else(|| PartError::Confirmed(MODIFIED.into()))?;
        let chunk_len = usize::try_from(remaining.min(part_size))
            .map_err(|_| PartError::Confirmed("multipart part too large".into()))?;
        part_number += 1;
        let buf = read_part(artifact, offset, chunk_len, deadline).await?;
        hasher.update(&buf);
        let part_sha = hex::encode(Sha256::digest(&buf));
        let etag = upload_part(
            session,
            Bytes::from(buf),
            &part_sha,
            part_number,
            upload_id,
            deadline,
        )
        .await?;
        etags.push(etag);
        offset += chunk_len as u64;
    }
    let art = artifact.clone();
    let unchanged = blocking_until(deadline, move || verify_unchanged_size(&art))
        .await?
        .unwrap_or(false);
    if !unchanged || hex::encode(hasher.finalize()) != artifact.sha256_hex {
        return Err(PartError::Confirmed(MODIFIED.into()));
    }
    complete(session, &etags, upload_id, deadline).await?;
    Ok(part_number)
}

async fn upload_part(
    session: &S3Session,
    bytes: Bytes,
    part_sha: &str,
    part_number: u32,
    upload_id: &str,
    deadline: Instant,
) -> Result<String, PartError> {
    let number = part_number.to_string();
    let query = [
        ("partNumber", Some(number.as_str())),
        ("uploadId", Some(upload_id)),
    ];
    let mut last = format!("S3 UploadPart {part_number} failed");
    for attempt in 0..MAX_ATTEMPTS {
        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(PartError::Confirmed(
                "S3 upload exceeded its time budget".into(),
            ));
        }
        let payload = Payload {
            body: reqwest::Body::from(bytes.clone()),
            length: Some(bytes.len() as u64),
            content_type: None,
            sha256_hex: part_sha,
        };
        match session.send(Method::PUT, &query, payload, timeout).await {
            Err(SendError::Setup(e)) => return Err(PartError::Confirmed(e.to_string())),
            Err(SendError::Transport { timeout }) => {
                last = transport_reason(&format!("S3 UploadPart {part_number}"), timeout);
            }
            Ok(resp) if resp.status().is_success() => {
                let etag = resp
                    .headers()
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| !v.is_empty() && v.len() <= 256)
                    .map(str::to_string);
                return etag.ok_or_else(|| {
                    PartError::Confirmed(format!("S3 UploadPart {part_number} returned no ETag"))
                });
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                last = s3_status_error(&format!("S3 UploadPart {part_number}"), resp).await;
                if status != 429 && status < 500 {
                    return Err(PartError::Confirmed(last));
                }
            }
        }
        let wait = Duration::from_millis(200 * u64::from(attempt + 1));
        if attempt + 1 >= MAX_ATTEMPTS || deadline.saturating_duration_since(Instant::now()) <= wait
        {
            break;
        }
        tokio::time::sleep(wait).await;
    }
    Err(PartError::Confirmed(last))
}

fn complete_body(etags: &[String]) -> String {
    let parts: String = etags
        .iter()
        .enumerate()
        .map(|(i, etag)| {
            format!(
                "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
                i + 1,
                escape(etag)
            )
        })
        .collect();
    format!(
        "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{parts}</CompleteMultipartUpload>"
    )
}

/// `POST ?uploadId=` — one attempt. S3 may answer HTTP 200 with an `<Error>`
/// document, so the body root is verified before success is reported.
async fn complete(
    session: &S3Session,
    etags: &[String],
    upload_id: &str,
    deadline: Instant,
) -> Result<(), PartError> {
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err(PartError::Confirmed(
            "S3 upload exceeded its time budget".into(),
        ));
    }
    let body = complete_body(etags);
    let sha = hex::encode(Sha256::digest(body.as_bytes()));
    let payload = Payload {
        length: Some(body.len() as u64),
        body: reqwest::Body::from(body),
        content_type: Some("application/xml"),
        sha256_hex: &sha,
    };
    let query = [("uploadId", Some(upload_id))];
    let resp = match session.send(Method::POST, &query, payload, timeout).await {
        Ok(resp) => resp,
        Err(SendError::Setup(e)) => return Err(PartError::Confirmed(e.to_string())),
        Err(SendError::Transport { timeout }) => {
            return Err(PartError::Ambiguous(transport_reason(
                "S3 CompleteMultipartUpload",
                timeout,
            )));
        }
    };
    if !resp.status().is_success() {
        return Err(PartError::Confirmed(
            s3_status_error("S3 CompleteMultipartUpload", resp).await,
        ));
    }
    let body = read_bounded(resp, super::xml::MAX_XML_BYTES)
        .await
        .map_err(|_| {
            PartError::Ambiguous("S3 CompleteMultipartUpload response was interrupted".into())
        })?;
    let xml = parse_s3_xml(&body)
        .map_err(|e| PartError::Ambiguous(format!("S3 CompleteMultipartUpload: {e}")))?;
    match xml.root_name.as_str() {
        "CompleteMultipartUploadResult" => Ok(()),
        "Error" => {
            let code = super::redact::redact(xml.child("Code").unwrap_or("unknown"), 64);
            Err(PartError::Confirmed(format!(
                "S3 CompleteMultipartUpload returned error {code}"
            )))
        }
        _ => Err(PartError::Ambiguous(
            "S3 CompleteMultipartUpload returned an unexpected document".into(),
        )),
    }
}

#[cfg(test)]
#[path = "multipart_tests.rs"]
mod tests;
