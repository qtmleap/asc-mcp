//! Image and routing coverage uploads from base64 only, so no local file is
//! read. Reserve, upload every chunk once, then commit.
use super::common;
use crate::{api_error::ApiError, client::ApiClient};
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use std::{ops::Range, time::Duration};

const MAX_BYTES: usize = 8 * 1024 * 1024;

/// (tool, parent argument, path, type, relationship, parent type, checksum)
type Asset = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    bool,
);
const ASSETS: &[Asset] = &[
    (
        "upload_game_center_achievement_image",
        "localization_id",
        "/v2/gameCenterAchievementImages",
        "gameCenterAchievementImages",
        "localization",
        "gameCenterAchievementLocalizations",
        false,
    ),
    (
        "upload_game_center_leaderboard_image",
        "localization_id",
        "/v2/gameCenterLeaderboardImages",
        "gameCenterLeaderboardImages",
        "localization",
        "gameCenterLeaderboardLocalizations",
        false,
    ),
    (
        "upload_routing_app_coverage",
        "version_id",
        "/v1/routingAppCoverages",
        "routingAppCoverages",
        "appStoreVersion",
        "appStoreVersions",
        true,
    ),
];

pub fn tools() -> Vec<Value> {
    ASSETS
        .iter()
        .map(|asset| {
            let properties: Map<String, Value> = [
                (asset.1, json!({"type":"string"})),
                ("file_name", json!({"type":"string"})),
                (
                    "file_data_base64",
                    json!({"type":"string","description":"Standard base64, at most 8 MiB decoded."}),
                ),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
            common::descriptor(
                asset.0,
                "Reserve, upload and commit an asset from base64 data",
                properties,
                &[asset.1, "file_name", "file_data_base64"],
                false,
                false,
            )
        })
        .collect()
}

fn chunk_url(value: &str, offline: bool) -> Result<url::Url> {
    let url = url::Url::parse(value).map_err(|_| anyhow!("invalid upload URL"))?;
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "invalid upload URL"
    );
    let host = url.host_str().context("upload URL has no host")?;
    if offline && url.scheme() == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
        return Ok(url);
    }
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && ["apple.com", "icloud.com", "mzstatic.com"]
                .iter()
                .any(|s| host == *s || host.ends_with(&format!(".{s}"))),
        "upload URL is not an Apple HTTPS storage host"
    );
    Ok(url)
}

/// Each operation's byte range, only if together they cover `size` exactly once.
fn ranges(operations: &[Value], size: usize) -> Result<Vec<Range<usize>>> {
    let mut ranges = Vec::with_capacity(operations.len());
    for op in operations {
        let offset = op["offset"].as_u64().context("invalid upload offset")?;
        let length = op["length"].as_u64().context("invalid upload length")?;
        let end = offset.checked_add(length).context("invalid upload range")?;
        ensure!(
            length > 0 && end <= size as u64,
            "upload range is out of bounds"
        );
        ranges.push(offset as usize..end as usize);
    }
    let mut ordered: Vec<_> = ranges.iter().collect();
    ordered.sort_by_key(|r| r.start);
    let mut covered = 0;
    for range in ordered {
        ensure!(range.start >= covered, "upload ranges overlap");
        ensure!(range.start == covered, "upload ranges leave a gap");
        covered = range.end;
    }
    ensure!(covered == size, "upload ranges do not cover the whole file");
    Ok(ranges)
}

/// Validate the whole plan before sending the first chunk.
fn plan(client: &ApiClient, operations: &Value, body: &[u8]) -> Result<Vec<reqwest::Request>> {
    let operations = operations
        .as_array()
        .filter(|o| !o.is_empty())
        .context("reservation has no upload operations")?;
    let ranges = ranges(operations, body.len())?;
    let mut requests = Vec::new();
    for (op, range) in operations.iter().zip(ranges) {
        let length = range.len() as u64;
        let url = chunk_url(
            op["url"].as_str().context("missing upload URL")?,
            client.is_offline_test(),
        )?;
        let method = match op["method"].as_str() {
            Some("PUT") | None => reqwest::Method::PUT,
            Some("POST") => reqwest::Method::POST,
            _ => bail!("unsupported upload method"),
        };
        let mut request = client.http.request(method, url);
        for header in op["requestHeaders"].as_array().into_iter().flatten() {
            let name = header["name"].as_str().context("invalid upload header")?;
            let blocked = [
                "authorization",
                "cookie",
                "proxy-authorization",
                "host",
                "connection",
                "transfer-encoding",
            ]
            .iter()
            .any(|h| name.eq_ignore_ascii_case(h));
            let wrong_length = name.eq_ignore_ascii_case("content-length")
                && header["value"].as_str().and_then(|v| v.parse().ok()) != Some(length);
            ensure!(!blocked && !wrong_length, "forbidden upload header");
            request = request.header(
                name,
                header["value"].as_str().context("invalid upload header")?,
            );
        }
        requests.push(
            request
                .timeout(Duration::from_secs(120))
                .body(body[range].to_vec())
                .build()
                .map_err(|_| anyhow!("invalid upload operation"))?,
        );
    }
    Ok(requests)
}

async fn upload(client: &ApiClient, asset: &Asset, args: &Value) -> Result<Value> {
    let &(_, parent_arg, path, resource, relation, parent_type, checksum) = asset;
    common::object(args, &[parent_arg, "file_name", "file_data_base64"])?;
    let parent = common::id(args, parent_arg)?;
    let file_name = common::optional_str(args, "file_name")?.context("file_name is required")?;
    ensure!(
        file_name.len() <= 255 && !file_name.contains(['/', '\\']),
        "file_name must be a plain file name"
    );
    let data =
        common::optional_str(args, "file_data_base64")?.context("file_data_base64 is required")?;
    ensure!(data.len() <= MAX_BYTES / 3 * 4 + 4, "file is too large");
    let body = STANDARD
        .decode(data)
        .map_err(|_| anyhow!("file_data_base64 is not valid base64"))?;
    ensure!(
        !body.is_empty() && body.len() <= MAX_BYTES,
        "file is empty or too large"
    );
    let reservation = common::write(
        client,
        "POST",
        path,
        Some(json!({"data":{
            "type":resource,
            "attributes":{"fileName":file_name,"fileSize":body.len()},
            "relationships":{relation:{"data":{"type":parent_type,"id":parent}}}
        }})),
    )
    .await?;
    let id = reservation["data"]["id"]
        .as_str()
        .context("reservation has no ID; inspect the parent before retrying")?;
    let segment = crate::api_tools::resource_segment(id)?;
    let partial = || {
        format!(
            "upload of reserved asset {id} did not finish; delete that reservation before retrying"
        )
    };
    let requests = plan(
        client,
        &reservation["data"]["attributes"]["uploadOperations"],
        &body,
    )
    .with_context(partial)?;
    for request in requests {
        let response = client
            .http
            .execute(request)
            .await
            .map_err(|_| anyhow!("upload transport failed"))
            .with_context(partial)?;
        ensure!(response.status().is_success(), "{}", partial());
    }
    let mut attributes = json!({"uploaded":true});
    if checksum {
        attributes["sourceFileChecksum"] = json!(format!("{:x}", md5::compute(&body)));
    }
    let mut response = common::write(
        client,
        "PATCH",
        &format!("{path}/{segment}"),
        Some(json!({"data":{"type":resource,"id":id,"attributes":attributes}})),
    )
    .await
    .map_err(|e| {
        // Only a definite rejection proves the asset was not committed.
        let rejected = e
            .downcast_ref::<ApiError>()
            .is_some_and(|a| a.status < 500 && a.status != 408);
        if rejected {
            e.context(partial())
        } else {
            e.context(format!(
                "commit outcome of asset {id} is unknown; check the state of that asset before deleting it or retrying (not retried)"
            ))
        }
    })?;
    common::redact(&mut response);
    Ok(response)
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    match ASSETS.iter().find(|a| a.0 == name) {
        Some(asset) => upload(client, asset, args).await.map(Some),
        None => Ok(None),
    }
}
