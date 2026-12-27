//! Custom product page versions and localizations, and product page experiment
//! treatments with their localizations.
use super::engine::{Op, Place, Spec, may, need};
use super::schema::{id, locale, nullable, text, uri};

const VERSION: &str = "appCustomProductPageVersions";
const PAGE_TEXT: &str = "appCustomProductPageLocalizations";
const TREATMENT: &str = "appStoreVersionExperimentTreatments";
const TREATMENT_TEXT: &str = "appStoreVersionExperimentTreatmentLocalizations";
const PROMO: &str = "Promotional text shown on this page only; null clears it. Apple documents a 170-character limit for the standard product page";

pub fn specs() -> Vec<Spec> {
    vec![
        Spec::new(
            "list_app_custom_product_page_versions",
            Op::List,
            "/v1/appCustomProductPages/{}/appCustomProductPageVersions",
            VERSION,
            "List the versions of a custom product page with state, deep link and localizations. Localizations and media are edited on a version, not on the page.",
            vec![need("page_id", Place::Path, id("Custom product page ID"))],
        )
        .query(&[
            ("include", "appCustomProductPageLocalizations"),
            ("limit[appCustomProductPageLocalizations]", "50"),
        ]),
        Spec::new(
            "create_app_custom_product_page_version",
            Op::Create,
            "/v1/appCustomProductPageVersions",
            VERSION,
            "Create a new version of a custom product page. List versions first; a page normally has one editable version.",
            vec![
                need(
                    "page_id",
                    Place::One("appCustomProductPage", "appCustomProductPages"),
                    id("Custom product page ID"),
                ),
                may("deep_link", Place::Attr("deepLink"), nullable(uri("Deep link opened from this page"))),
            ],
        ),
        Spec::new(
            "update_app_custom_product_page_version",
            Op::Update,
            "/v1/appCustomProductPageVersions/{}",
            VERSION,
            "Change or clear (null) the deep link of a custom product page version.",
            vec![
                need("version_id", Place::Path, id("Custom product page version ID")),
                need("deep_link", Place::Attr("deepLink"), nullable(uri("Deep link; null clears it"))),
            ],
        ),
        Spec::new(
            "list_app_custom_product_page_localizations",
            Op::List,
            "/v1/appCustomProductPageVersions/{}/appCustomProductPageLocalizations",
            PAGE_TEXT,
            "List the localizations of a custom product page version.",
            vec![
                need("version_id", Place::Path, id("Custom product page version ID")),
                may("locale", Place::Query("filter[locale]"), locale()),
            ],
        ),
        Spec::new(
            "create_app_custom_product_page_localization",
            Op::Create,
            "/v1/appCustomProductPageLocalizations",
            PAGE_TEXT,
            "Add a locale to a custom product page version. Then add media with create_merchandising_asset_set.",
            vec![
                need(
                    "version_id",
                    Place::One("appCustomProductPageVersion", VERSION),
                    id("Custom product page version ID"),
                ),
                need("locale", Place::Attr("locale"), locale()),
                may("promotional_text", Place::Attr("promotionalText"), nullable(text(PROMO))),
            ],
        ),
        Spec::new(
            "update_app_custom_product_page_localization",
            Op::Update,
            "/v1/appCustomProductPageLocalizations/{}",
            PAGE_TEXT,
            "Replace or clear the promotional text of one custom product page localization.",
            vec![
                need("localization_id", Place::Path, id("Custom product page localization ID")),
                need("promotional_text", Place::Attr("promotionalText"), nullable(text(PROMO))),
            ],
        ),
        Spec::new(
            "delete_app_custom_product_page_localization",
            Op::Delete,
            "/v1/appCustomProductPageLocalizations/{}",
            PAGE_TEXT,
            "Delete a custom product page localization and its media.",
            vec![need("localization_id", Place::Path, id("Custom product page localization ID"))],
        ),
        Spec::new(
            "list_app_store_version_experiment_treatments",
            Op::List,
            "/v2/appStoreVersionExperiments/{}/appStoreVersionExperimentTreatments",
            TREATMENT,
            "List the treatments of a product page optimization experiment with their localizations.",
            vec![need("experiment_id", Place::Path, id("Experiment ID"))],
        )
        .query(&[
            ("include", TREATMENT_TEXT),
            ("limit[appStoreVersionExperimentTreatmentLocalizations]", "50"),
        ]),
        Spec::new(
            "create_app_store_version_experiment_treatment",
            Op::Create,
            "/v1/appStoreVersionExperimentTreatments",
            TREATMENT,
            "Add a treatment to an experiment that has not started.",
            vec![
                need(
                    "experiment_id",
                    Place::One("appStoreVersionExperimentV2", "appStoreVersionExperiments"),
                    id("Experiment ID"),
                ),
                need("name", Place::Attr("name"), text("Internal treatment name")),
                may("app_icon_name", Place::Attr("appIconName"), nullable(text(ICON))),
            ],
        ),
        Spec::new(
            "update_app_store_version_experiment_treatment",
            Op::Update,
            "/v1/appStoreVersionExperimentTreatments/{}",
            TREATMENT,
            "Rename a treatment or change its alternate icon.",
            vec![
                need("treatment_id", Place::Path, id("Treatment ID")),
                may("name", Place::Attr("name"), text("Internal treatment name")),
                may("app_icon_name", Place::Attr("appIconName"), nullable(text(ICON))),
            ],
        ),
        Spec::new(
            "delete_app_store_version_experiment_treatment",
            Op::Delete,
            "/v1/appStoreVersionExperimentTreatments/{}",
            TREATMENT,
            "Delete a treatment with its localizations and media.",
            vec![need("treatment_id", Place::Path, id("Treatment ID"))],
        ),
        Spec::new(
            "list_app_store_version_experiment_treatment_localizations",
            Op::List,
            "/v1/appStoreVersionExperimentTreatments/{}/appStoreVersionExperimentTreatmentLocalizations",
            TREATMENT_TEXT,
            "List the localizations of an experiment treatment.",
            vec![
                need("treatment_id", Place::Path, id("Treatment ID")),
                may("locale", Place::Query("filter[locale]"), locale()),
            ],
        ),
        Spec::new(
            "create_app_store_version_experiment_treatment_localization",
            Op::Create,
            "/v1/appStoreVersionExperimentTreatmentLocalizations",
            TREATMENT_TEXT,
            "Add a locale to a treatment. A treatment localization holds media only; add it with create_merchandising_asset_set.",
            vec![
                need(
                    "treatment_id",
                    Place::One("appStoreVersionExperimentTreatment", TREATMENT),
                    id("Treatment ID"),
                ),
                need("locale", Place::Attr("locale"), locale()),
            ],
        ),
        Spec::new(
            "delete_app_store_version_experiment_treatment_localization",
            Op::Delete,
            "/v1/appStoreVersionExperimentTreatmentLocalizations/{}",
            TREATMENT_TEXT,
            "Delete a treatment localization and its media.",
            vec![need("localization_id", Place::Path, id("Treatment localization ID"))],
        ),
    ]
}
const ICON: &str =
    "Name of an alternate app icon included in the build; null uses the default icon";
