//! App Review screenshots: reserve, upload to Apple storage, commit. Bytes
//! arrive inline only: `handle` receives no transport file policy, so accepting
//! `file_path` here would reopen gap S1.
use super::spec::{annotations, id, id_schema, known_keys, rejected, relation};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Method,
    header::{CONTENT_LENGTH, HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_IMAGE: usize = 32 * 1024 * 1024;
/// Whole-call limit, below the 180-second dispatch timeout, so an unfinished
/// upload still reports the screenshot ID it reserved.
const BUDGET: Duration = Duration::from_secs(160);

struct Target {
    name: &'static str,
    title: &'static str,
    product: &'static str,
    id_arg: &'static str,
    resource: &'static str,
    /// (relationship name, resource type)
    parent: (&'static str, &'static str),
    delete_tool: &'static str,
}
const TARGETS: &[Target] = &[
    Target {
        name: "upload_subscription_review_screenshot",
        title: "Upload Subscription Review Screenshot",
        product: "subscription",
        id_arg: "subscription_id",
        resource: "subscriptionAppStoreReviewScreenshots",
        parent: ("subscription", "subscriptions"),
        delete_tool: "delete_subscription_review_screenshot",
    },
    Target {
        name: "upload_in_app_purchase_review_screenshot",
        title: "Upload In App Purchase Review Screenshot",
        product: "in-app purchase",
        id_arg: "iap_id",
        resource: "inAppPurchaseAppStoreReviewScreenshots",
        parent: ("inAppPurchaseV2", "inAppPurchases"),
        delete_tool: "delete_in_app_purchase_review_screenshot",
    },
];

pub fn handles(name: &str) -> bool {
    TARGETS.iter().any(|t| t.name == name)
}
pub fn tools() -> Vec<Value> {
    TARGETS.iter().map(|t| {
        let mut properties = json!({
            "file_name":{"type":"string","minLength":1,"maxLength":255,"description":"File name including .png, .jpg or .jpeg."},
            "file_data_base64":{"type":"string","minLength":1,"description":"PNG or JPEG bytes in standard base64, at most 32 MiB decoded. Local paths are not accepted."}});
        properties[t.id_arg] = id_schema(&format!("The {} ID.", t.product));
        json!({"name":t.name,"title":t.title,
            "description":format!("Upload the App Review screenshot of a {}. It is shown to App Review only, not on the App Store. If one already exists, delete it first with {}.", t.product, t.delete_tool),
            "inputSchema":{"type":"object","additionalProperties":false,"properties":properties,"required":[t.id_arg,"file_name","file_data_base64"]},
            "annotations":annotations(t.title, false, false, false)})
    }).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Operation {
    #[serde(default)]
    method: Option<String>,
    url: String,
    offset: u64,
    length: u64,
    #[serde(default)]
    request_headers: Vec<Header>,
}
#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}
struct Chunk {
    method: Method,
    url: url::Url,
    headers: HeaderMap,
    range: std::ops::Range<usize>,
}

fn image(args: &Value) -> Result<(&str, Vec<u8>)> {
    let name = args["file_name"]
        .as_str()
        .filter(|s| {
            let lower = s.to_ascii_lowercase();
            s.len() <= 255
                && !s.contains(['/', '\\'])
                && !s.chars().any(char::is_control)
                && [".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e))
        })
        .context("file_name must be a plain .png, .jpg or .jpeg file name")?;
    let data = args["file_data_base64"]
        .as_str()
        .context("file_data_base64 is required")?;
    ensure!(
        data.len() <= MAX_IMAGE.div_ceil(3) * 4,
        "screenshot exceeds 32 MiB"
    );
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| anyhow!("file_data_base64 is not valid base64"))?;
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(b"\xff\xd8\xff"),
        "file_data_base64 must contain a PNG or JPEG image"
    );
    Ok((name, bytes))
}
fn storage_url(raw: &str, allow_local: bool) -> Result<url::Url> {
    let url = url::Url::parse(raw).map_err(|_| anyhow!("invalid upload URL"))?;
    let host = url.host_str().context("upload URL has no host")?;
    if allow_local && url.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost") {
        return Ok(url);
    }
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && ["apple.com", "icloud.com", "mzstatic.com"]
                .iter()
                .any(|s| host == *s || host.ends_with(&format!(".{s}"))),
        "upload URL is not an Apple HTTPS storage address"
    );
    Ok(url)
}
/// Validates the whole plan before the first byte leaves the process.
fn plan(operations: Vec<Operation>, size: usize, allow_local: bool) -> Result<Vec<Chunk>> {
    ensure!(
        !operations.is_empty(),
        "reservation has no upload operations"
    );
    let mut chunks = Vec::new();
    for op in operations {
        let end = op
            .offset
            .checked_add(op.length)
            .filter(|end| op.length > 0 && *end <= size as u64)
            .context("upload operation is out of bounds")?;
        let method = match op.method.as_deref() {
            None | Some("" | "PUT") => Method::PUT,
            Some("POST") => Method::POST,
            _ => anyhow::bail!("unsupported upload method"),
        };
        let mut headers = HeaderMap::new();
        for header in &op.request_headers {
            let name = HeaderName::from_bytes(header.name.as_bytes())
                .map_err(|_| anyhow!("invalid upload header"))?;
            let value = HeaderValue::from_str(&header.value)
                .map_err(|_| anyhow!("invalid upload header"))?;
            ensure!(
                !matches!(
                    name.as_str(),
                    "authorization"
                        | "cookie"
                        | "proxy-authorization"
                        | "host"
                        | "connection"
                        | "transfer-encoding"
                ),
                "forbidden upload header"
            );
            ensure!(
                name != CONTENT_LENGTH || header.value.parse() == Ok(op.length),
                "upload Content-Length does not match the chunk"
            );
            headers.insert(name, value);
        }
        chunks.push(Chunk {
            method,
            url: storage_url(&op.url, allow_local)?,
            headers,
            range: op.offset as usize..end as usize,
        });
    }
    Ok(chunks)
}
async fn transfer(
    client: &ApiClient,
    target: &Target,
    screenshot: &str,
    operations: Value,
    bytes: &[u8],
) -> Result<Value> {
    let operations: Vec<Operation> = serde_json::from_value(operations)
        .map_err(|_| anyhow!("reservation has invalid upload operations"))?;
    for chunk in plan(operations, bytes.len(), client.is_offline_test())? {
        // Errors never include the presigned URL.
        let response = client
            .http
            .request(chunk.method, chunk.url)
            .headers(chunk.headers)
            .timeout(Duration::from_secs(100))
            .body(bytes[chunk.range].to_vec())
            .send()
            .await
            .map_err(|_| anyhow!("upload to Apple storage failed"))?;
        ensure!(
            response.status().is_success(),
            "Apple storage returned HTTP {}",
            response.status().as_u16()
        );
    }
    let path = format!("/v1/{}/{}", target.resource, resource_segment(screenshot)?);
    let attributes =
        json!({"uploaded":true,"sourceFileChecksum":format!("{:x}", md5::compute(bytes))});
    let body = json!({"data":{"type":target.resource,"id":screenshot,"attributes":attributes}});
    client.request("PATCH", &path, Vec::new(), Some(body)).await
}
pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    let target = TARGETS
        .iter()
        .find(|t| t.name == name)
        .context("unknown upload tool")?;
    let deadline = tokio::time::Instant::now() + BUDGET;
    known_keys(args, &[target.id_arg, "file_name", "file_data_base64"])?;
    let parent = id(args, target.id_arg)?;
    let (file_name, bytes) = image(args)?;
    let body = json!({"data":{"type":target.resource,
        "attributes":{"fileName":file_name,"fileSize":bytes.len()},
        "relationships":{target.parent.0:relation(target.parent.1, parent)}}});
    let path = format!("/v1/{}", target.resource);
    let reservation = client
        .request("POST", &path, Vec::new(), Some(body))
        .await
        .map_err(|e| {
            if rejected(&e) {
                return e;
            }
            e.context(format!(
                "outcome uncertain: a screenshot may have been reserved; check the {} before retrying",
                target.product
            ))
        })?;
    let screenshot = id(&reservation["data"], "id")
        .context("screenshot reservation has no valid ID")?
        .to_owned();
    let operations = reservation["data"]["attributes"]["uploadOperations"].clone();
    let upload = transfer(client, target, &screenshot, operations, &bytes);
    let committed = tokio::time::timeout_at(deadline, upload)
        .await
        .unwrap_or_else(|_| Err(anyhow!("the time limit was reached")))
        .map_err(|e| {
            let step = format!("screenshot {screenshot} was reserved but its upload did not finish; delete it with {} before retrying", target.delete_tool);
            // Keep an Apple error as the source; other causes are plain text.
            if e.downcast_ref::<crate::api_error::ApiError>().is_some() {
                e.context(step)
            } else {
                anyhow!("{step}: {e}")
            }
        })?;
    Ok(
        json!({"status":"uploaded","screenshot_id":screenshot,"file_name":file_name,"file_size":bytes.len(),
        "asset_delivery_state":committed["data"]["attributes"]["assetDeliveryState"]}),
    )
}
