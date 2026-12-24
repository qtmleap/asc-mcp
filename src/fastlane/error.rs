//! Closed error codes. Nothing from a subprocess, path or I/O error is ever
//! interpolated, so a message can always be shown to a client.
use serde_json::{Value, json};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    MacosOnly,
    StdioOnly,
    TypeNotAllowed,
    PlatformNotAllowed,
    MatchBusy,
    ConfigDrift,
    FastlaneBinaryChanged,
    FastlaneVersionUnsupported,
    FastlaneLaunchFailed,
    MatchPasswordInvalid,
    GitAccessFailed,
    KeychainImportFailed,
    KeychainError,
    ReadonlyMissingAssets,
    MatchConfigurationError,
    Cancelled,
    Timeout,
    FastlaneFailed,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        self.parts().0
    }

    pub fn to_json(self) -> Value {
        json!({"error_code": self.as_str()})
    }

    fn parts(self) -> (&'static str, &'static str) {
        match self {
            Self::MacosOnly => ("macos_only", "Fastlane match runs only on macOS"),
            Self::StdioOnly => (
                "stdio_only",
                "Fastlane match is available only on the stdio transport",
            ),
            Self::TypeNotAllowed => (
                "type_not_allowed",
                "type is not in ASC_FASTLANE_MATCH_ALLOWED_TYPES",
            ),
            Self::PlatformNotAllowed => (
                "platform_not_allowed",
                "platform is not in ASC_FASTLANE_MATCH_ALLOWED_PLATFORMS",
            ),
            Self::MatchBusy => ("match_busy", "another Fastlane match run is in progress"),
            Self::ConfigDrift => (
                "config_drift",
                "the Matchfile or Appfile changed after startup; review it and restart the server",
            ),
            Self::FastlaneBinaryChanged => (
                "fastlane_binary_changed",
                "the fastlane executable changed after startup; restart the server",
            ),
            Self::FastlaneVersionUnsupported => (
                "fastlane_version_unsupported",
                "Fastlane 2.237.0 or later is required",
            ),
            Self::FastlaneLaunchFailed => (
                "fastlane_launch_failed",
                "Fastlane is not installed or could not be started",
            ),
            Self::MatchPasswordInvalid => (
                "match_password_invalid",
                "the match repository could not be decrypted; check MATCH_PASSWORD on the server",
            ),
            Self::GitAccessFailed => (
                "git_access_failed",
                "the match git repository could not be cloned; check its URL and credentials",
            ),
            Self::KeychainImportFailed => (
                "keychain_import_failed",
                "a certificate or key was not imported into the keychain",
            ),
            Self::KeychainError => (
                "keychain_error",
                "the keychain is missing or refused its password; items may already be imported. Check MATCH_KEYCHAIN_NAME and MATCH_KEYCHAIN_PASSWORD on the server",
            ),
            Self::ReadonlyMissingAssets => (
                "readonly_missing_assets",
                "the match repository has no valid certificate or profile for this type and platform; readonly mode cannot create one",
            ),
            Self::MatchConfigurationError => (
                "match_configuration_error",
                "Fastlane rejected the Matchfile, Appfile or an option",
            ),
            Self::Cancelled => (
                "cancelled",
                "the run was cancelled; local keychain items or profiles may be partly installed",
            ),
            Self::Timeout => (
                "timeout",
                "the run timed out; local keychain items or profiles may be partly installed",
            ),
            Self::FastlaneFailed => (
                "fastlane_failed",
                "Fastlane failed for an unrecognized reason; run it in a terminal to see its log",
            ),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (code, message) = self.parts();
        write!(f, "{code}: {message}")
    }
}

impl std::error::Error for ErrorCode {}
