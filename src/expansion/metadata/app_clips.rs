//! App Clip default experiences, card localizations and review details. Images are uploaded by `media`.
use super::engine::{Op, Place, Spec, may, need};
use super::schema::{http_url, id, list, locale, nullable, one_of, text_max};

const DEFAULT: &str = "appClipDefaultExperiences";
const CARD: &str = "appClipDefaultExperienceLocalizations";
const REVIEW: &str = "appClipAppStoreReviewDetails";
const ACTIONS: &[&str] = &["OPEN", "VIEW", "PLAY"];
pub fn specs() -> Vec<Spec> {
    let release = || {
        may(
            "release_with_version_id",
            Place::One("releaseWithAppStoreVersion", "appStoreVersions"),
            id("App Store version this experience is released with"),
        )
    };
    let action = || {
        may(
            "action",
            Place::Attr("action"),
            one_of(ACTIONS, "Card button"),
        )
    };
    let subtitle = || {
        nullable(text_max(
            56,
            "Card subtitle (56 characters); null clears it",
        ))
    };
    let urls = || {
        need(
            "invocation_urls",
            Place::Attr("invocationUrls"),
            list(
                http_url("Invocation URL"),
                1,
                50,
                "URLs App Review uses to launch the App Clip; replaces the current list",
            ),
        )
    };
    vec![
        Spec::new(
            "create_app_clip_default_experience",
            Op::Create,
            "/v1/appClipDefaultExperiences",
            DEFAULT,
            "Create the default App Clip experience for an App Store version, optionally copied from an earlier one.",
            vec![
                need(
                    "app_clip_id",
                    Place::One("appClip", "appClips"),
                    id("App Clip ID"),
                ),
                release(),
                may(
                    "template_experience_id",
                    Place::One("appClipDefaultExperienceTemplate", DEFAULT),
                    id("Existing default experience to copy"),
                ),
                action(),
            ],
        ),
        Spec::new(
            "update_app_clip_default_experience",
            Op::Update,
            "/v1/appClipDefaultExperiences/{}",
            DEFAULT,
            "Change the card button or the App Store version of a default App Clip experience.",
            vec![
                need("experience_id", Place::Path, id("Default experience ID")),
                action(),
                release(),
            ],
        ),
        Spec::new(
            "delete_app_clip_default_experience",
            Op::Delete,
            "/v1/appClipDefaultExperiences/{}",
            DEFAULT,
            "Delete a default App Clip experience and its localizations.",
            vec![need(
                "experience_id",
                Place::Path,
                id("Default experience ID"),
            )],
        ),
        Spec::new(
            "list_app_clip_default_experience_localizations",
            Op::List,
            "/v1/appClipDefaultExperiences/{}/appClipDefaultExperienceLocalizations",
            CARD,
            "List App Clip card subtitles and header images, including image processing state.",
            vec![
                need("experience_id", Place::Path, id("Default experience ID")),
                may("locale", Place::Query("filter[locale]"), locale()),
            ],
        )
        .query(&[
            ("include", "appClipHeaderImage"),
            (
                "fields[appClipHeaderImages]",
                "fileName,fileSize,assetDeliveryState",
            ),
        ]),
        Spec::new(
            "create_app_clip_default_experience_localization",
            Op::Create,
            "/v1/appClipDefaultExperienceLocalizations",
            CARD,
            "Add a locale to a default App Clip experience. Then add its image with upload_app_clip_header_image.",
            vec![
                need(
                    "experience_id",
                    Place::One("appClipDefaultExperience", DEFAULT),
                    id("Default experience ID"),
                ),
                need("locale", Place::Attr("locale"), locale()),
                may("subtitle", Place::Attr("subtitle"), subtitle()),
            ],
        ),
        Spec::new(
            "update_app_clip_default_experience_localization",
            Op::Update,
            "/v1/appClipDefaultExperienceLocalizations/{}",
            CARD,
            "Change the App Clip card subtitle in one locale.",
            vec![
                need("localization_id", Place::Path, id("Card localization ID")),
                need("subtitle", Place::Attr("subtitle"), subtitle()),
            ],
        ),
        Spec::new(
            "delete_app_clip_default_experience_localization",
            Op::Delete,
            "/v1/appClipDefaultExperienceLocalizations/{}",
            CARD,
            "Delete an App Clip card localization and its image.",
            vec![need(
                "localization_id",
                Place::Path,
                id("Card localization ID"),
            )],
        ),
        Spec::new(
            "delete_app_clip_header_image",
            Op::Delete,
            "/v1/appClipHeaderImages/{}",
            "appClipHeaderImages",
            "Delete an App Clip card header image, including an unfinished upload.",
            vec![need("image_id", Place::Path, id("Header image ID"))],
        ),
        Spec::new(
            "get_app_clip_review_detail",
            Op::Get,
            "/v1/appClipDefaultExperiences/{}/appClipAppStoreReviewDetail",
            REVIEW,
            "Read the invocation URLs App Review uses for a default App Clip experience.",
            vec![need(
                "experience_id",
                Place::Path,
                id("Default experience ID"),
            )],
        ),
        Spec::new(
            "create_app_clip_review_detail",
            Op::Create,
            "/v1/appClipAppStoreReviewDetails",
            REVIEW,
            "Add App Review invocation URLs to a default App Clip experience that has none.",
            vec![
                need(
                    "experience_id",
                    Place::One("appClipDefaultExperience", DEFAULT),
                    id("Default experience ID"),
                ),
                urls(),
            ],
        ),
        Spec::new(
            "update_app_clip_review_detail",
            Op::Update,
            "/v1/appClipAppStoreReviewDetails/{}",
            REVIEW,
            "Replace the App Review invocation URLs of a default App Clip experience.",
            vec![
                need(
                    "review_detail_id",
                    Place::Path,
                    id("App Clip review detail ID"),
                ),
                urls(),
            ],
        ),
    ]
}
