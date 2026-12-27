//! MCP descriptors and the enums they advertise. Enum values mirror Apple's
//! App Store Connect OpenAPI 4.6.1 `CapabilityType` and `CertificateType`.
use serde_json::{Map, Value, json};

pub const CAPABILITY_TYPES: &[&str] = &[
    "ICLOUD",
    "IN_APP_PURCHASE",
    "GAME_CENTER",
    "PUSH_NOTIFICATIONS",
    "WALLET",
    "INTER_APP_AUDIO",
    "MAPS",
    "ASSOCIATED_DOMAINS",
    "PERSONAL_VPN",
    "APP_GROUPS",
    "HEALTHKIT",
    "HOMEKIT",
    "WIRELESS_ACCESSORY_CONFIGURATION",
    "APPLE_PAY",
    "DATA_PROTECTION",
    "SIRIKIT",
    "NETWORK_EXTENSIONS",
    "MULTIPATH",
    "HOT_SPOT",
    "NFC_TAG_READING",
    "CLASSKIT",
    "AUTOFILL_CREDENTIAL_PROVIDER",
    "ACCESS_WIFI_INFORMATION",
    "NETWORK_CUSTOM_PROTOCOL",
    "COREMEDIA_HLS_LOW_LATENCY",
    "SYSTEM_EXTENSION_INSTALL",
    "USER_MANAGEMENT",
    "APPLE_ID_AUTH",
];
pub const CERTIFICATE_TYPES: &[&str] = &[
    "APPLE_PAY",
    "APPLE_PAY_MERCHANT_IDENTITY",
    "APPLE_PAY_PSP_IDENTITY",
    "APPLE_PAY_RSA",
    "DEVELOPER_ID_KEXT",
    "DEVELOPER_ID_KEXT_G2",
    "DEVELOPER_ID_APPLICATION",
    "DEVELOPER_ID_APPLICATION_G2",
    "DEVELOPMENT",
    "DISTRIBUTION",
    "IDENTITY_ACCESS",
    "IOS_DEVELOPMENT",
    "IOS_DISTRIBUTION",
    "MAC_APP_DISTRIBUTION",
    "MAC_INSTALLER_DISTRIBUTION",
    "MAC_APP_DEVELOPMENT",
    "PASS_TYPE_ID",
    "PASS_TYPE_ID_WITH_NFC",
];
pub const SETTING_KEYS: &[&str] = &[
    "ICLOUD_VERSION",
    "DATA_PROTECTION_PERMISSION_LEVEL",
    "APPLE_ID_AUTH_APP_CONSENT",
];
pub const OPTION_KEYS: &[&str] = &[
    "XCODE_5",
    "XCODE_6",
    "COMPLETE_PROTECTION",
    "PROTECTED_UNLESS_OPEN",
    "PROTECTED_UNTIL_FIRST_USER_AUTH",
    "PRIMARY_APP_CONSENT",
];
pub const DEVICE_STATUSES: &[&str] = &["ENABLED", "DISABLED"];
pub const MAX_CSR: usize = 16 * 1024;
const MAX_CURSOR: usize = 4096;

#[derive(Clone, Copy)]
enum Effect {
    Read,
    Create,
    Replace,
}

fn id(description: &str) -> Value {
    json!({"type":"string","minLength":1,"maxLength":128,"description":description})
}
fn text(description: &str) -> Value {
    json!({"type":"string","minLength":1,"maxLength":255,"description":description})
}
fn flag(description: &str) -> Value {
    json!({"type":"boolean","default":false,"description":description})
}
fn limit() -> Value {
    json!({"type":"integer","minimum":1,"maximum":200,"default":50,"description":"Page size (1-200)."})
}
fn cursor() -> Value {
    json!({"type":"string","minLength":1,"maxLength":MAX_CURSOR,"description":"links.next URL from the previous response of this same tool. Do not combine with limit or filters."})
}
fn settings() -> Value {
    json!({
        "type":"array","maxItems":8,
        "description":"Optional capability settings, in Apple's CapabilitySetting shape.",
        "items":{"type":"object","additionalProperties":false,"required":["key"],"properties":{
            "key":{"type":"string","enum":SETTING_KEYS},
            "options":{"type":"array","maxItems":8,"items":{"type":"object","additionalProperties":false,"required":["key"],"properties":{
                "key":{"type":"string","enum":OPTION_KEYS},
                "enabled":{"type":"boolean"}
            }}}
        }}
    })
}

fn tool(
    name: &str,
    title: &str,
    description: &str,
    properties: Vec<(&str, Value)>,
    required: &[&str],
    effect: Effect,
) -> Value {
    let properties: Map<String, Value> = properties
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    json!({
        "name":name,"title":title,"description":description,
        "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{
            "readOnlyHint":matches!(effect, Effect::Read),
            "destructiveHint":matches!(effect, Effect::Replace),
            "idempotentHint":matches!(effect, Effect::Read),
            "openWorldHint":true
        }
    })
}

/// A two-step tool: `dry_run` (default) previews, then the token executes.
fn guarded(
    name: &str,
    title: &str,
    description: &str,
    mut properties: Vec<(&str, Value)>,
    required: &[&str],
) -> Value {
    properties.push(("dry_run", json!({"type":"boolean","default":true,"description":"true previews without writing and returns confirmation_token; false executes."})));
    properties.push(("confirmation_token", json!({"type":"string","minLength":64,"maxLength":64,"description":"Single-use token from the preview, valid 15 minutes. It proves a preview, not human approval."})));
    let description = format!(
        "{description} Two-step: preview with dry_run=true, then repeat the same arguments with dry_run=false and confirmation_token."
    );
    tool(
        name,
        title,
        &description,
        properties,
        required,
        Effect::Replace,
    )
}

fn container_tools(noun: &str, label: &str, prefix: &str, id_key: &str, out: &mut Vec<Value>) {
    let id_help = format!("{label} resource ID (from list_{noun}s).");
    let include = || {
        flag("Also include linked certificates (metadata only unless include_certificate_content).")
    };
    let content = || flag("Return base64 certificateContent of linked certificates.");
    out.push(tool(
        &format!("list_{noun}s"),
        &format!("List {label}s"),
        &format!("List {label}s."),
        vec![
            ("name", text("Filter by exact name.")),
            ("identifier", text("Filter by identifier.")),
            ("limit", limit()),
            ("cursor", cursor()),
        ],
        &[],
        Effect::Read,
    ));
    out.push(tool(
        &format!("get_{noun}"),
        &format!("Get {label}"),
        &format!("Get one {label}."),
        vec![
            (id_key, id(&id_help)),
            ("include_certificates", include()),
            ("include_certificate_content", content()),
        ],
        &[id_key],
        Effect::Read,
    ));
    out.push(tool(
        &format!("create_{noun}"),
        &format!("Create {label}"),
        &format!("Register a new {label}."),
        vec![
            ("name", text("Human-readable name.")),
            (
                "identifier",
                text(&format!(
                    "Reverse-DNS identifier; Apple expects it to start with \"{prefix}\"."
                )),
            ),
        ],
        &["name", "identifier"],
        Effect::Create,
    ));
    out.push(tool(
        &format!("update_{noun}"),
        &format!("Rename {label}"),
        &format!("Rename a {label}. The identifier cannot be changed."),
        vec![(id_key, id(&id_help)), ("name", text("New name."))],
        &[id_key, "name"],
        Effect::Replace,
    ));
    out.push(guarded(
        &format!("delete_{noun}"),
        &format!("Delete {label}"),
        &format!("Delete a {label}. Certificates and passes or payments that depend on it can stop working."),
        vec![(id_key, id(&id_help))],
        &[id_key],
    ));
    out.push(tool(
        &format!("list_{noun}_certificates"),
        &format!("List {label} certificates"),
        &format!("List certificates linked to a {label}."),
        vec![
            (id_key, id(&id_help)),
            ("limit", limit()),
            ("cursor", cursor()),
            ("include_certificate_content", content()),
        ],
        &[id_key],
        Effect::Read,
    ));
}

pub fn tools() -> Vec<Value> {
    let bundle = || {
        id(
            "Bundle ID resource ID (from list_bundle_ids or create_bundle_id), not the reverse-DNS identifier.",
        )
    };
    let capability = || id("Capability resource ID (from list_bundle_id_capabilities).");
    let certificate = || id("Certificate resource ID (from list_certificates).");
    let device = || id("Device resource ID (from list_devices), not the UDID.");
    let content =
        || flag("Return base64 certificateContent (public certificate, never a private key).");
    let mut out = vec![
        tool(
            "list_bundle_id_capabilities",
            "List Bundle ID capabilities",
            "List the capabilities enabled on a Bundle ID.",
            vec![
                ("bundle_id", bundle()),
                ("limit", limit()),
                ("cursor", cursor()),
            ],
            &["bundle_id"],
            Effect::Read,
        ),
        tool(
            "enable_bundle_id_capability",
            "Enable Bundle ID capability",
            "Enable a capability on a Bundle ID through the official API. Existing provisioning profiles may become invalid. App Group and iCloud container assignment are not part of this call; increased memory limit is not offered by the official API.",
            vec![
                ("bundle_id", bundle()),
                (
                    "capability_type",
                    json!({"type":"string","enum":CAPABILITY_TYPES}),
                ),
                ("settings", settings()),
            ],
            &["bundle_id", "capability_type"],
            Effect::Create,
        ),
        tool(
            "update_bundle_id_capability",
            "Update Bundle ID capability settings",
            "Replace the settings of an enabled capability. Existing provisioning profiles may become invalid.",
            vec![("capability_id", capability()), ("settings", settings())],
            &["capability_id", "settings"],
            Effect::Replace,
        ),
        guarded(
            "disable_bundle_id_capability",
            "Disable Bundle ID capability",
            "Disable a capability on a Bundle ID. Existing provisioning profiles may become invalid and app features can stop working.",
            vec![("bundle_id", bundle()), ("capability_id", capability())],
            &["bundle_id", "capability_id"],
        ),
        tool(
            "create_certificate",
            "Create certificate from CSR",
            "Request a signing certificate from a CSR generated outside MCP (for example with Keychain Access or openssl). Never send a private key. Certificate quotas apply.",
            vec![
                (
                    "csr_content",
                    json!({"type":"string","minLength":1,"maxLength":MAX_CSR,"description":"PEM certificate signing request, including the BEGIN/END lines."}),
                ),
                (
                    "certificate_type",
                    json!({"type":"string","enum":CERTIFICATE_TYPES}),
                ),
                (
                    "merchant_id",
                    id("Merchant ID resource ID; only for APPLE_PAY* types."),
                ),
                (
                    "pass_type_id",
                    id("Pass Type ID resource ID; only for PASS_TYPE_ID* types."),
                ),
                ("include_content", content()),
            ],
            &["csr_content", "certificate_type"],
            Effect::Create,
        ),
        tool(
            "get_certificate",
            "Get certificate",
            "Get one signing certificate.",
            vec![
                ("certificate_id", certificate()),
                ("include_content", content()),
            ],
            &["certificate_id"],
            Effect::Read,
        ),
        guarded(
            "update_certificate",
            "Activate or deactivate certificate",
            "Set a certificate's activated attribute. Deactivation can stop services that use it.",
            vec![
                ("certificate_id", certificate()),
                ("activated", json!({"type":"boolean"})),
            ],
            &["certificate_id", "activated"],
        ),
        guarded(
            "revoke_certificate",
            "Revoke certificate",
            "Permanently revoke a certificate. Profiles and signing that use it stop working; this cannot be undone.",
            vec![("certificate_id", certificate())],
            &["certificate_id"],
        ),
        tool(
            "update_bundle_id",
            "Rename Bundle ID",
            "Rename a Bundle ID. The identifier and platform cannot be changed.",
            vec![("bundle_id", bundle()), ("name", text("New name."))],
            &["bundle_id", "name"],
            Effect::Replace,
        ),
        guarded(
            "delete_bundle_id",
            "Delete Bundle ID",
            "Delete a Bundle ID. Its capabilities and profiles are affected; Apple refuses some deletions, such as IDs used by an app.",
            vec![("bundle_id", bundle())],
            &["bundle_id"],
        ),
        tool(
            "get_device",
            "Get device",
            "Get one registered device.",
            vec![("device_id", device())],
            &["device_id"],
            Effect::Read,
        ),
        tool(
            "update_device",
            "Update device",
            "Rename, enable or disable a registered device. Disabling affects provisioning profiles that contain it. Apple has no device deletion.",
            vec![
                ("device_id", device()),
                ("name", text("New name.")),
                ("status", json!({"type":"string","enum":DEVICE_STATUSES})),
            ],
            &["device_id"],
            Effect::Replace,
        ),
    ];
    container_tools(
        "merchant_id",
        "Merchant ID",
        "merchant.",
        "merchant_id",
        &mut out,
    );
    container_tools(
        "pass_type_id",
        "Pass Type ID",
        "pass.",
        "pass_type_id",
        &mut out,
    );
    out
}
