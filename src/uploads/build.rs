//! One-shot `upload_build`: create the upload, reserve, deliver, commit.
use super::{
    Delivered, FILE_PATH_DESCRIPTION, MAX_UPLOAD_SIZE, files::load_source, identifier, required,
    string, transfer::deliver_inner,
};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, ensure};
use serde_json::{Value, json};

pub const UPLOAD_BUILD_NAME: &str = "upload_build";

pub fn upload_build_tool() -> Value {
    json!({
        "name": UPLOAD_BUILD_NAME,
        "title": "Upload Build to TestFlight",
        "description": "One-shot binary build upload (.ipa / .pkg) to App Store Connect / TestFlight. Creates a buildUploads record (unless build_upload_id is provided), reserves buildUploadFiles, uploads all chunks to Apple's signed storage URLs, and commits with an MD5 checksum. Provide exactly one of file_path or file_data_base64.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "app_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "App Store Connect App ID (required when build_upload_id is omitted)."
                },
                "version": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "CFBundleShortVersionString (e.g. 0.0.1). Required when build_upload_id is omitted."
                },
                "build_number": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "CFBundleVersion (e.g. 1). Required when build_upload_id is omitted."
                },
                "platform": {
                    "type": "string",
                    "enum": BUILD_PLATFORMS,
                    "default": "IOS",
                    "description": "Target platform: IOS, MAC_OS, TV_OS, or VISION_OS."
                },
                "build_upload_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Optional existing buildUploads resource ID. When set, skips creating a new buildUploads record."
                },
                "file_name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Artifact filename (e.g. Shiori.ipa)."
                },
                "file_path": {
                    "type": "string",
                    "minLength": 1,
                    "description": FILE_PATH_DESCRIPTION
                },
                "file_data_base64": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Base64-encoded binary contents of the .ipa or .pkg file. Provide exactly one of file_path or file_data_base64."
                },
                "uti": {
                    "type": "string",
                    "enum": BUILD_UTIS,
                    "default": "com.apple.ipa",
                    "description": "Uniform Type Identifier for the build file (default: com.apple.ipa)."
                },
                "asset_type": {
                    "type": "string",
                    "enum": BUILD_ASSET_TYPES,
                    "default": "ASSET",
                    "description": "Asset type: ASSET, ASSET_DESCRIPTION, or ASSET_SPI."
                }
            },
            "required": ["file_name"],
            "additionalProperties": false
        },
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": false,
            "openWorldHint": true
        }
    })
}

pub async fn call_upload_build(client: &ApiClient, args: &Value) -> Result<Value> {
    call_upload_build_inner(client, args, client.is_offline_test()).await
}

pub(crate) async fn call_upload_build_inner(
    client: &ApiClient,
    args: &Value,
    allow_local: bool,
) -> Result<Value> {
    let opt = |key: &str| -> Result<Option<String>> {
        let s = string(args, key)?;
        Ok((!s.trim().is_empty()).then(|| s.trim().to_owned()))
    };
    let req = BuildBinaryUploadRequest {
        build_upload_id: opt("build_upload_id")?,
        app_id: opt("app_id")?,
        version: opt("version")?,
        build_number: opt("build_number")?,
        platform: opt("platform")?,
        file_name: required(args, "file_name")?.to_owned(),
        uti: opt("uti")?,
        asset_type: opt("asset_type")?,
    };
    let body = load_source(client, args, MAX_UPLOAD_SIZE).await?;
    upload_build_binary_inner(client, &req, &body, allow_local).await
}
pub struct BuildBinaryUploadRequest {
    pub build_upload_id: Option<String>,
    pub app_id: Option<String>,
    pub version: Option<String>,
    pub build_number: Option<String>,
    pub platform: Option<String>,
    pub file_name: String,
    pub uti: Option<String>,
    pub asset_type: Option<String>,
}

const BUILD_PLATFORMS: &[&str] = &["IOS", "MAC_OS", "TV_OS", "VISION_OS"];
const BUILD_ASSET_TYPES: &[&str] = &["ASSET", "ASSET_DESCRIPTION", "ASSET_SPI"];
const BUILD_UTIS: &[&str] = &[
    "com.apple.ipa",
    "com.apple.pkg",
    "com.pkware.zip-archive",
    "com.apple.binary-property-list",
    "com.apple.xml-property-list",
];

fn validate_short_field(value: &str, key: &str, max_len: usize) -> Result<String> {
    let trimmed = value.trim();
    ensure!(!trimmed.is_empty(), "{key} is required");
    ensure!(trimmed.len() <= max_len, "{key} exceeds maximum length");
    ensure!(
        !trimmed.chars().any(char::is_control),
        "{key} must not contain control characters"
    );
    Ok(trimmed.to_owned())
}

pub enum BuildUploadTarget {
    Existing(String),
    Create {
        app_id: String,
        version: String,
        build_number: String,
        platform: String,
    },
}

pub struct ValidatedBuildBinaryUpload {
    pub target: BuildUploadTarget,
    pub file_name: String,
    pub asset_type: String,
    pub uti: String,
}

pub fn validate_build_binary_request(
    req: &BuildBinaryUploadRequest,
    body_len: usize,
) -> Result<ValidatedBuildBinaryUpload> {
    ensure!(body_len > 0, "request body is empty");
    ensure!(
        body_len <= MAX_UPLOAD_SIZE,
        "request body exceeds maximum upload size"
    );
    let file_name = validate_short_field(&req.file_name, "file_name", 255)?;
    ensure!(
        !file_name.contains('/') && !file_name.contains('\\'),
        "file_name must not contain path separators"
    );
    let asset_type = req
        .asset_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ASSET");
    ensure!(
        BUILD_ASSET_TYPES.contains(&asset_type),
        "invalid asset_type"
    );
    let uti = req
        .uti
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("com.apple.ipa");
    ensure!(BUILD_UTIS.contains(&uti), "invalid uti");

    let existing_upload_id = req
        .build_upload_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target = if let Some(upload_id) = existing_upload_id {
        identifier(upload_id)?;
        BuildUploadTarget::Existing(upload_id.to_owned())
    } else {
        let app_id = req
            .app_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("provide either build_upload_id or app_id + version + build_number")
            })?;
        identifier(app_id)?;
        let version = validate_short_field(req.version.as_deref().unwrap_or(""), "version", 64)?;
        let build_number = validate_short_field(
            req.build_number.as_deref().unwrap_or(""),
            "build_number",
            64,
        )?;
        let platform = req
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("IOS");
        ensure!(BUILD_PLATFORMS.contains(&platform), "invalid platform");
        BuildUploadTarget::Create {
            app_id: app_id.to_owned(),
            version,
            build_number,
            platform: platform.to_owned(),
        }
    };

    Ok(ValidatedBuildBinaryUpload {
        target,
        file_name,
        asset_type: asset_type.to_owned(),
        uti: uti.to_owned(),
    })
}

/// Uploads a raw binary build artifact (.ipa / .pkg) directly to App Store Connect.
/// When `build_upload_id` is omitted, creates the `buildUploads` record first.
pub async fn upload_build_binary(
    client: &ApiClient,
    req: &BuildBinaryUploadRequest,
    body: &[u8],
) -> Result<Value> {
    upload_build_binary_inner(client, req, body, client.is_offline_test()).await
}

pub(crate) async fn upload_build_binary_inner(
    client: &ApiClient,
    req: &BuildBinaryUploadRequest,
    body: &[u8],
    allow_local: bool,
) -> Result<Value> {
    let ValidatedBuildBinaryUpload {
        target,
        file_name,
        asset_type,
        uti,
    } = validate_build_binary_request(req, body.len())?;

    let build_upload_id = match target {
        BuildUploadTarget::Existing(id) => id,
        BuildUploadTarget::Create {
            app_id,
            version,
            build_number,
            platform,
        } => {
            let created = client
                .request(
                    "POST",
                    "/v1/buildUploads",
                    Vec::new(),
                    Some(json!({
                        "data": {
                            "type": "buildUploads",
                            "attributes": {
                                "cfBundleShortVersionString": version,
                                "cfBundleVersion": build_number,
                                "platform": platform
                            },
                            "relationships": {
                                "app": {
                                    "data": {
                                        "type": "apps",
                                        "id": app_id
                                    }
                                }
                            }
                        }
                    })),
                )
                .await?;
            let id = created["data"]["id"]
                .as_str()
                .ok_or_else(|| anyhow!("buildUploads response has no resource identifier"))?;
            identifier(id)?;
            id.to_owned()
        }
    };

    let reservation = client
        .request(
            "POST",
            "/v1/buildUploadFiles",
            Vec::new(),
            Some(json!({
                "data": {
                    "type": "buildUploadFiles",
                    "attributes": {
                        "fileName": file_name,
                        "fileSize": body.len(),
                        "assetType": asset_type,
                        "uti": uti
                    },
                    "relationships": {
                        "buildUpload": {
                            "data": {
                                "type": "buildUploads",
                                "id": build_upload_id
                            }
                        }
                    }
                }
            })),
        )
        .await?;
    let Delivered {
        id: file_id,
        md5: hash,
    } = deliver_inner(client, &reservation, body, allow_local).await?;
    let response = client
        .request(
            "PATCH",
            &format!("/v1/buildUploadFiles/{file_id}"),
            Vec::new(),
            Some(json!({
                "data": {
                    "type": "buildUploadFiles",
                    "id": file_id,
                    "attributes": {
                        "uploaded": true,
                        "sourceFileChecksums": {
                            "file": {
                                "hash": hash,
                                "algorithm": "MD5"
                            }
                        }
                    }
                }
            })),
        )
        .await?;
    Ok(json!({
        "build_upload_id": build_upload_id,
        "build_upload_file_id": file_id,
        "file_name": file_name,
        "bytes": body.len(),
        "md5": hash,
        "data": response["data"]
    }))
}
