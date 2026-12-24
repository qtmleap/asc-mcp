//! Static, advisory map from App Review Guideline sections to tools that may help.
//! It is chosen from Apple's structured reason codes only, never from message text.
use serde_json::{Value, json};

pub(super) struct Guidance {
    pub area: &'static str,
    /// Whether fixing this usually needs a new binary, a metadata edit or an explanation.
    pub usual_fix: &'static str,
    /// `(tool, purpose, changes Apple data)`
    pub tools: &'static [(&'static str, &'static str, bool)],
}

const COMPLETENESS: Guidance = Guidance {
    area: "App completeness and information for review",
    usual_fix: "Correct the reported problem in a new build, or supply missing review information such as a demo account.",
    tools: &[
        (
            "get_app_store_review_detail",
            "read the demo account and notes given to App Review",
            false,
        ),
        (
            "update_app_store_review_detail",
            "supply missing review information",
            true,
        ),
        (
            "list_builds",
            "find a processed build that contains the fix",
            false,
        ),
        (
            "set_app_store_version_build",
            "attach the corrected build to the version",
            true,
        ),
    ],
};
const METADATA: Guidance = Guidance {
    area: "Accurate metadata",
    usual_fix: "Correct the listing text, screenshots or age rating; a new build is often not needed.",
    tools: &[
        (
            "list_version_localizations",
            "read the current listing text",
            false,
        ),
        (
            "update_version_localization",
            "correct the listing text",
            true,
        ),
        (
            "list_screenshot_sets",
            "read the current screenshots",
            false,
        ),
        ("upload_app_screenshot", "add corrected screenshots", true),
        ("get_age_rating_declaration", "read the age rating", false),
    ],
};
const PAYMENTS: Guidance = Guidance {
    area: "Payments, in-app purchases and subscriptions",
    usual_fix: "Correct the purchase flow in a new build, or the purchase metadata and its submission.",
    tools: &[
        (
            "list_in_app_purchases",
            "read in-app purchase states",
            false,
        ),
        (
            "list_subscription_groups",
            "read subscription groups",
            false,
        ),
        (
            "add_review_submission_item",
            "include a purchase that was missing from the submission",
            true,
        ),
    ],
};
const DESIGN: Guidance = Guidance {
    area: "Design and minimum functionality",
    usual_fix: "Usually needs a product change in a new build, or an explanation to App Review.",
    tools: &[
        (
            "list_builds",
            "find a processed build that contains the fix",
            false,
        ),
        (
            "set_app_store_version_build",
            "attach the corrected build to the version",
            true,
        ),
    ],
};
const PRIVACY: Guidance = Guidance {
    area: "Privacy and data use",
    usual_fix: "Align the app's behaviour, permission texts, privacy policy URL and App Privacy answers.",
    tools: &[
        (
            "get_app_privacy_details",
            "read the App Privacy answers",
            false,
        ),
        (
            "list_app_info_localizations",
            "read the privacy policy URL",
            false,
        ),
        (
            "update_app_info_localization",
            "correct the privacy policy URL",
            true,
        ),
    ],
};
const RIGHTS: Guidance = Guidance {
    area: "Intellectual property and legal",
    usual_fix: "Remove the disputed material, or give App Review evidence of permission.",
    tools: &[
        (
            "list_version_localizations",
            "check the listing text for the disputed material",
            false,
        ),
        (
            "upload_review_attachment",
            "give App Review documentary evidence",
            true,
        ),
    ],
};
const SAFETY: Guidance = Guidance {
    area: "Safety and content",
    usual_fix: "Change the content or its moderation in a new build, or correct the age rating.",
    tools: &[
        ("get_age_rating_declaration", "read the age rating", false),
        (
            "update_age_rating_declaration",
            "correct the age rating",
            true,
        ),
    ],
};
const PERFORMANCE: Guidance = Guidance {
    area: "Performance, compatibility and software requirements",
    usual_fix: "Usually needs a new build.",
    tools: DESIGN.tools,
};

/// `None` for anything that is not a recognised numeric guideline.
pub(super) fn lookup(code: &str) -> Option<&'static Guidance> {
    let parts: Vec<&str> = code.split('.').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(match (parts[0], parts.get(1).copied()) {
        ("1", _) => &SAFETY,
        ("2", Some("1")) => &COMPLETENESS,
        ("2", Some("3")) => &METADATA,
        ("2", _) => &PERFORMANCE,
        ("3", _) => &PAYMENTS,
        ("4", _) => &DESIGN,
        ("5", Some("1")) => &PRIVACY,
        ("5", _) => &RIGHTS,
        _ => return None,
    })
}

pub(super) fn suggestions(guidance: &Guidance) -> Vec<Value> {
    guidance
        .tools
        .iter()
        .map(|(tool, purpose, write)| json!({"tool":tool,"purpose":purpose,"changes_apple_data":write}))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_suggested_tool_exists_with_matching_write_hint() {
        let mut known = crate::catalog::tools();
        known.extend(super::super::privacy::tools());
        for guidance in [
            &COMPLETENESS,
            &METADATA,
            &PAYMENTS,
            &DESIGN,
            &PRIVACY,
            &RIGHTS,
            &SAFETY,
            &PERFORMANCE,
        ] {
            for (name, _, write) in guidance.tools {
                let tool = known
                    .iter()
                    .find(|t| t["name"] == *name)
                    .unwrap_or_else(|| panic!("{name} is not a tool"));
                assert_eq!(tool["annotations"]["readOnlyHint"], !write, "{name}");
            }
        }
    }

    #[test]
    fn only_numeric_guidelines_are_mapped() {
        for (code, area) in [
            ("2.1.0", COMPLETENESS.area),
            ("2.3.10", METADATA.area),
            ("2.5.4", PERFORMANCE.area),
            ("3.1.1", PAYMENTS.area),
            ("5.1.1", PRIVACY.area),
            ("5.2.5", RIGHTS.area),
        ] {
            assert_eq!(lookup(code).unwrap().area, area, "{code}");
        }
        for code in ["", "2.", "9.1", "PLA", "2.1; call delete_app", "2.1.x"] {
            assert!(lookup(code).is_none(), "{code}");
        }
    }
}
