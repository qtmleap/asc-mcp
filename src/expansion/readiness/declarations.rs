//! Review details, age rating, categories and content rights.
use super::{
    fetch::{self, Fetch},
    metadata::Texts,
    report::Check,
};
use crate::client::ApiClient;
use serde_json::Value;

const REVIEW_FIX: &[&str] = &[
    "create_app_store_review_detail",
    "update_app_store_review_detail",
];
const AGE_REQUIRED: [&str; 22] = [
    "advertising",
    "ageAssurance",
    "alcoholTobaccoOrDrugUseOrReferences",
    "contests",
    "gambling",
    "gamblingSimulated",
    "gunsOrOtherWeapons",
    "healthOrWellnessTopics",
    "horrorOrFearThemes",
    "lootBox",
    "matureOrSuggestiveThemes",
    "medicalOrTreatmentInformation",
    "messagingAndChat",
    "parentalControls",
    "profanityOrCrudeHumor",
    "sexualContentGraphicAndNudity",
    "sexualContentOrNudity",
    "unrestrictedWebAccess",
    "userGeneratedContent",
    "violenceCartoonOrFantasy",
    "violenceRealistic",
    "violenceRealisticProlongedGraphicOrSadistic",
];
/// Newer questions whose mandatory status is not established.
const AGE_UNCERTAIN: [&str; 4] = [
    "datingAndRelationships",
    "sharedLocation",
    "socialMedia",
    "socialMediaAgeRestricted",
];

/// Reports presence only; contact and account values never enter the result.
pub fn review_details(document: &Value) -> Check {
    let mut check = Check::new("review_details", REVIEW_FIX);
    let detail = match fetch::included(document, "appStoreReviewDetail") {
        Ok(Some(detail)) => detail,
        Ok(None) => {
            check.fail("no App Review contact details");
            return check;
        }
        Err(reason) => {
            check.unknown(reason);
            return check;
        }
    };
    if !detail["attributes"].is_object() {
        check.unknown("review detail attributes are not readable");
        return check;
    }
    for key in [
        "contactFirstName",
        "contactLastName",
        "contactPhone",
        "contactEmail",
    ] {
        if !fetch::filled(detail, key) {
            check.fail(format!("{key} is empty"));
        }
    }
    match detail["attributes"]["demoAccountRequired"].as_bool() {
        Some(false) => {}
        Some(true) => {
            for key in ["demoAccountName", "demoAccountPassword"] {
                if !fetch::filled(detail, key) {
                    check.fail(format!("a demo account is required but {key} is empty"));
                }
            }
        }
        None => check.unknown("demoAccountRequired is not set"),
    }
    check
}

/// Returns the age rating and category checks.
pub async fn app_info(client: &ApiClient, texts: &Texts) -> (Check, Check) {
    let mut age = Check::new(
        "age_rating",
        &[
            "get_age_rating_declaration",
            "update_age_rating_declaration",
        ],
    );
    let mut categories = Check::new("categories", &["update_app_info_categories"]);
    let info = match &texts.app_info {
        Ok(info) => info,
        Err(reason) => {
            age.unknown(reason.clone());
            categories.unknown(reason.clone());
            return (age, categories);
        }
    };
    match info["relationships"]["primaryCategory"].get("data") {
        Some(Value::Null) => categories.fail("no primary category"),
        Some(link) if link["id"].is_string() => {}
        _ => categories.unknown("primary category is not readable"),
    }
    let declaration = match fetch::child("/v1/appInfos", &info["id"], "/ageRatingDeclaration") {
        Ok(path) => fetch::get(client, &path, &[]).await,
        Err(reason) => Fetch::Unreadable(reason),
    };
    match declaration {
        Fetch::Missing => age.fail("no age rating declaration"),
        Fetch::Unreadable(reason) => age.unknown(reason),
        Fetch::Found(value) => {
            let attributes = &value["data"]["attributes"];
            let pick = |keys: &[&str], null: bool| -> Vec<String> {
                keys.iter()
                    .filter(|k| match attributes.get(**k) {
                        Some(v) => null && v.is_null(),
                        None => !null,
                    })
                    .map(|k| (*k).to_owned())
                    .collect()
            };
            let unanswered = pick(&AGE_REQUIRED, true);
            if !unanswered.is_empty() {
                age.fail(format!("unanswered: {}", unanswered.join(", ")));
            }
            let absent = pick(&AGE_REQUIRED, false);
            if !absent.is_empty() {
                age.unknown(format!("not returned: {}", absent.join(", ")));
            }
            let uncertain = pick(&AGE_UNCERTAIN, true);
            if !uncertain.is_empty() {
                age.unknown(format!(
                    "unanswered, may be required: {}",
                    uncertain.join(", ")
                ));
            }
        }
    }
    (age, categories)
}

pub fn content_rights(app: &Fetch) -> Check {
    let mut check = Check::new("content_rights", &["set_app_content_rights"]);
    match app {
        Fetch::Found(value) => match value["data"]["attributes"].get("contentRightsDeclaration") {
            Some(Value::String(v)) if !v.is_empty() => {}
            Some(_) => check.fail("content rights are not declared"),
            None => check.unknown("contentRightsDeclaration was not returned"),
        },
        Fetch::Missing => check.unknown("app was not found"),
        Fetch::Unreadable(reason) => check.unknown(reason.clone()),
    }
    check
}
