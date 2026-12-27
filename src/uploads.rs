//! Compound binary asset delivery and opaque sales/finance report responses.
use crate::client::ApiClient;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

mod build;
pub mod files;
mod transfer;
pub use build::*;
use transfer::deliver_inner;
pub use transfer::{Delivered, deliver};

pub const MAX_UPLOAD_SIZE: usize = 600 * 1024 * 1024;
const FILE_PATH_DESCRIPTION: &str = "Path to a regular file on the server. Provide exactly one of file_path or file_data_base64. Over HTTP this is disabled unless ASC_NOTARY_ALLOWED_DIRS / --notary-allowed-dirs is configured; when configured, on any transport, the file must be inside one of those directories. Symlinks and asc-mcp credential files are refused.";

/// Tools that read a caller-supplied `file_path`, besides `upload_build`.
const FILE_TOOLS: &[&str] = &[
    "upload_app_screenshot",
    "upload_app_preview",
    "upload_review_attachment",
    "upload_build_file",
    "upload_background_asset_file",
    "upload_game_center_leaderboard_set_image",
    "upload_game_center_activity_image",
    "upload_game_center_challenge_image",
];

/// Describes the file policy on the catalogue's `file_path` arguments.
pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        if tool["name"]
            .as_str()
            .is_some_and(|n| FILE_TOOLS.contains(&n))
            && let Some(spec) = tool.pointer_mut("/inputSchema/properties/file_path")
        {
            spec["description"] = json!(FILE_PATH_DESCRIPTION);
        }
    }
}
fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(""),
        Some(Value::String(s)) => Ok(s),
        _ => bail!("{key} must be a string"),
    }
}
fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let s = string(args, key)?;
    ensure!(!s.is_empty(), "{key} is required");
    Ok(s)
}
fn identifier(s: &str) -> Result<&str> {
    ensure!(
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')),
        "invalid resource identifier"
    );
    Ok(s)
}
fn result(text: String, data: Option<Value>) -> Value {
    let mut value = json!({"content":[{"type":"text","text":text}]});
    if let Some(data) = data {
        value["structuredContent"] = data;
    }
    value
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    handle_inner(client, name, args, client.is_offline_test()).await
}

async fn handle_inner(
    client: &ApiClient,
    name: &str,
    args: &Value,
    allow_local: bool,
) -> Result<Option<Value>> {
    if matches!(name, "get_sales_report" | "get_finance_report") {
        let sales = name == "get_sales_report";
        let pairs: &[(&str, &str)] = if sales {
            &[
                ("vendor_number", "vendorNumber"),
                ("report_type", "reportType"),
                ("report_sub_type", "reportSubType"),
                ("frequency", "frequency"),
                ("report_date", "reportDate"),
            ]
        } else {
            &[
                ("vendor_number", "vendorNumber"),
                ("region_code", "regionCode"),
                ("report_type", "reportType"),
                ("report_date", "reportDate"),
            ]
        };
        let mut query = Vec::new();
        for (arg, key) in pairs {
            query.push((format!("filter[{key}]"), required(args, arg)?.to_owned()));
        }
        let response = client
            .raw_request(
                "GET",
                if sales {
                    "/v1/salesReports"
                } else {
                    "/v1/financeReports"
                },
                query,
                None,
            )
            .await?;
        let preview = String::from_utf8_lossy(&response.body[..response.body.len().min(1000)]);
        let suffix = if response.body.len() > 1000 {
            "..."
        } else {
            ""
        };
        return Ok(Some(result(
            format!(
                "{} report downloaded ({} bytes). Data is gzip-compressed TSV format.\n\nFirst 1000 bytes:\n{preview}{suffix}",
                if sales { "Sales" } else { "Finance" },
                response.body.len()
            ),
            None,
        )));
    }
    let (resource, version, rel, parent_type, parent_arg, label, checksum) = match name {
        "upload_app_screenshot" => (
            "appScreenshots",
            "v1",
            "appScreenshotSet",
            "appScreenshotSets",
            "screenshot_set_id",
            "screenshot",
            0,
        ),
        "upload_app_preview" => (
            "appPreviews",
            "v1",
            "appPreviewSet",
            "appPreviewSets",
            "preview_set_id",
            "preview",
            0,
        ),
        "upload_review_attachment" => (
            "appStoreReviewAttachments",
            "v1",
            "appStoreReviewDetail",
            "appStoreReviewDetails",
            "review_detail_id",
            "review attachment",
            0,
        ),
        "upload_build_file" => (
            "buildUploadFiles",
            "v1",
            "buildUpload",
            "buildUploads",
            "build_upload_id",
            "build file",
            1,
        ),
        "upload_background_asset_file" => (
            "backgroundAssetUploadFiles",
            "v1",
            "backgroundAssetVersion",
            "backgroundAssetVersions",
            "version_id",
            "background asset file",
            1,
        ),
        "upload_game_center_leaderboard_set_image" => (
            "gameCenterLeaderboardSetImages",
            "v2",
            "localization",
            "gameCenterLeaderboardSetLocalizations",
            "localization_id",
            "leaderboard set image",
            2,
        ),
        "upload_game_center_activity_image" => (
            "gameCenterActivityImages",
            "v1",
            "localization",
            "gameCenterActivityLocalizations",
            "localization_id",
            "activity image",
            2,
        ),
        "upload_game_center_challenge_image" => (
            "gameCenterChallengeImages",
            "v1",
            "localization",
            "gameCenterChallengeLocalizations",
            "localization_id",
            "challenge image",
            2,
        ),
        _ => return Ok(None),
    };
    let file_name = required(args, "file_name")?;
    let mut rel = rel;
    let mut parent_type = parent_type.to_owned();
    let parent = if matches!(
        name,
        "upload_game_center_activity_image" | "upload_game_center_challenge_image"
    ) {
        let localization = string(args, "localization_id")?;
        let version = string(args, "version_id")?;
        ensure!(
            localization.is_empty() != version.is_empty(),
            "provide exactly one of localization_id or version_id"
        );
        if !version.is_empty() {
            rel = "version";
            parent_type = parent_type.replace("Localizations", "Versions");
            version
        } else {
            localization
        }
    } else {
        required(args, parent_arg)?
    };
    identifier(parent)?;
    let body = files::load_source(client, args, MAX_UPLOAD_SIZE).await?;
    let mut attributes = json!({"fileName":file_name,"fileSize":body.len()});
    if name == "upload_app_preview" {
        let mime = string(args, "mime_type")?;
        attributes["mimeType"] = json!(if mime.is_empty() { "video/mp4" } else { mime });
    }
    if checksum == 1 {
        let asset = string(args, "asset_type")?;
        let asset = if asset.is_empty() { "ASSET" } else { asset };
        let allowed = if name == "upload_build_file" {
            &["ASSET", "ASSET_DESCRIPTION", "ASSET_SPI"][..]
        } else {
            &["ASSET", "MANIFEST"][..]
        };
        ensure!(allowed.contains(&asset), "invalid asset_type");
        attributes["assetType"] = json!(asset);
        if name == "upload_build_file" {
            let uti = string(args, "uti")?;
            let uti = if uti.is_empty() { "com.apple.ipa" } else { uti };
            ensure!(
                [
                    "com.apple.ipa",
                    "com.apple.pkg",
                    "com.pkware.zip-archive",
                    "com.apple.binary-property-list",
                    "com.apple.xml-property-list"
                ]
                .contains(&uti),
                "invalid uti"
            );
            attributes["uti"] = json!(uti);
        }
    }
    let path = format!("/{version}/{resource}");
    let reservation = client.request("POST",&path,Vec::new(),Some(json!({"data":{"type":resource,"attributes":attributes,"relationships":{rel:{"data":{"type":parent_type,"id":parent}}}}}))).await?;
    // Apple asset finalization accepts the MD5 checksum of the complete file.
    let Delivered { id, md5: hash } =
        deliver_inner(client, &reservation, &body, allow_local).await?;
    let mut commit_attributes = json!({"uploaded":true});
    if checksum == 0 {
        commit_attributes["sourceFileChecksum"] = json!(hash);
    }
    if checksum == 1 {
        commit_attributes["sourceFileChecksums"] = json!({"file":{"hash":hash,"algorithm":"MD5"}});
    }
    let response = client
        .request(
            "PATCH",
            &format!("{path}/{id}"),
            Vec::new(),
            Some(json!({"data":{"type":resource,"id":id,"attributes":commit_attributes}})),
        )
        .await?;
    let mut text = format!("Uploaded {label} {id} ({file_name}, {} bytes).", body.len());
    if name == "upload_build_file" {
        text.push_str(" Poll get_build_upload for processing status.");
    }
    if name == "upload_background_asset_file" {
        text.push_str(" Poll get_background_asset_version for processing status.");
    }
    Ok(Some(result(text, Some(response["data"].clone()))))
}

#[cfg(test)]
mod tests;
