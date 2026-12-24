//! In-app event media and App Clip images: reserve, transfer, commit. Files
//! are loaded and delivered by the shared, policy-checked upload code.
use super::engine::{self, Op, descriptor, refused};
use super::schema::{id, object, one_of, text, text_max};
use crate::{
    api_tools::resource_segment,
    client::ApiClient,
    uploads::{MAX_UPLOAD_SIZE, deliver, files::load_source},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const EVENT: &str = "upload_app_event_media";
const CARD: &str = "upload_app_clip_header_image";
const ADVANCED: &str = "upload_app_clip_advanced_experience_image";
const PATH: &str = "Path to a regular file on the server. Provide exactly one of file_path or file_data_base64. Over HTTP this is disabled unless ASC_NOTARY_ALLOWED_DIRS / --notary-allowed-dirs is configured; when configured, on any transport, the file must be inside one of those directories. Symlinks and asc-mcp credential files are refused.";

pub fn tools() -> Vec<Value> {
    let file = json!({
        "file_name":text_max(255, "File name with extension"),
        "file_path":text(PATH),
        "file_data_base64":text("File content as base64. Alternative to file_path")
    });
    let with = |extra: Value| {
        let mut all = file.clone();
        if let (Some(all), Some(extra)) = (all.as_object_mut(), extra.as_object()) {
            all.extend(extra.clone());
        }
        all
    };
    vec![
        descriptor(
            EVENT,
            "Upload an image or video clip for an in-app event localization. Processing continues after the upload; check it with list_app_event_localizations.",
            object(
                with(json!({
                    "localization_id":id("Event localization ID"),
                    "media_kind":one_of(&["screenshot", "video_clip"], "Image or video"),
                    "asset_type":one_of(&["EVENT_CARD", "EVENT_DETAILS_PAGE"], "Where it is shown"),
                    "preview_frame_time_code":text("Poster frame of a video clip, e.g. 00:00:05:00")
                })),
                &["localization_id", "media_kind", "asset_type", "file_name"],
            ),
            Op::Create,
        ),
        descriptor(
            CARD,
            "Upload the header image of an App Clip card localization. Delete an existing image first with delete_app_clip_header_image.",
            object(
                with(json!({"localization_id":id("Card localization ID")})),
                &["localization_id", "file_name"],
            ),
            Op::Create,
        ),
        descriptor(
            ADVANCED,
            "Upload a header image for an advanced App Clip experience. Returns the image ID needed to create the experience.",
            object(file, &["file_name"]),
            Op::Create,
        ),
    ]
}
pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    let mut attributes = json!({"fileName":args["file_name"]});
    let (resource, owner) = match name {
        EVENT => {
            let video = args["media_kind"] == "video_clip";
            attributes["appEventAssetType"] = args["asset_type"].clone();
            if let Some(code) = args.get("preview_frame_time_code") {
                ensure!(video, "preview_frame_time_code applies to video clips only");
                attributes["previewFrameTimeCode"] = code.clone();
            }
            let resource = if video {
                "appEventVideoClips"
            } else {
                "appEventScreenshots"
            };
            (
                resource,
                Some(("appEventLocalization", "appEventLocalizations")),
            )
        }
        CARD => (
            "appClipHeaderImages",
            Some((
                "appClipDefaultExperienceLocalization",
                "appClipDefaultExperienceLocalizations",
            )),
        ),
        ADVANCED => ("appClipAdvancedExperienceImages", None),
        _ => bail!("not a media upload tool"),
    };
    let bytes = load_source(client, args, MAX_UPLOAD_SIZE).await?;
    attributes["fileSize"] = json!(bytes.len());
    let mut data = json!({"type":resource,"attributes":attributes});
    if let Some((relation, kind)) = owner {
        let target = engine::reference(kind, &args["localization_id"]);
        data["relationships"] = json!({relation:{"data":target}});
    }
    let path = format!("/v1/{resource}");
    // Reserved directly: `engine::write` would drop the upload operations.
    let reserved = client
        .request("POST", &path, Vec::new(), Some(json!({"data":data})))
        .await
        .map_err(|error| {
            if refused(&error) {
                error
            } else {
                error.context(
                    "outcome uncertain: a media reservation may exist; list the media before trying again",
                )
            }
        })?;
    let asset = reserved["data"]["id"]
        .as_str()
        .context("Apple returned no ID for the reserved media; list the media before retrying")?;
    let target = format!("{path}/{}", resource_segment(asset)?);
    let unfinished = || {
        format!(
            "{resource} {asset} was reserved but its upload did not finish; delete it if a delete tool exists, then upload again"
        )
    };
    let delivered = deliver(client, &reserved, &bytes)
        .await
        .with_context(unfinished)?;
    let mut commit = json!({"uploaded":true});
    // Apple's event media update has no checksum attribute.
    if name != EVENT {
        commit["sourceFileChecksum"] = json!(delivered.md5);
    }
    let body = json!({"data":{"type":resource,"id":asset,"attributes":commit}});
    client
        .request("PATCH", &target, Vec::new(), Some(body))
        .await
        .map(engine::clean)
        .with_context(|| {
            format!("{resource} {asset} was transferred but the final commit was not confirmed; check its delivery state before retrying")
        })
}
