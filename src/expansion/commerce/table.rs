//! Products, prices, grace period and review screenshots: tools that map to
//! exactly one Apple request. Offers are in `offer_table`.
use super::{
    offer_table,
    spec::{
        Field, IdPath,
        Kind::{self, *},
        Op, PLAN_TYPES,
        Place::{self, *},
        Tool,
    },
};

const PERIODS: &[&str] = &[
    "ONE_WEEK",
    "ONE_MONTH",
    "TWO_MONTHS",
    "THREE_MONTHS",
    "SIX_MONTHS",
    "ONE_YEAR",
];
pub const PRICE_INCLUDE: &[(&str, &str)] = &[("include", "territory,subscriptionPricePoint")];
/// Everything except assetToken and the presigned uploadOperations.
const SCREENSHOT_FIELDS: &str =
    "fileSize,fileName,sourceFileChecksum,imageAsset,assetDeliveryState";

pub const fn need(arg: &'static str, kind: Kind, place: Place, doc: &'static str) -> Field {
    Field {
        arg,
        kind,
        required: true,
        place,
        doc,
    }
}
pub const fn opt(arg: &'static str, kind: Kind, place: Place, doc: &'static str) -> Field {
    Field {
        arg,
        kind,
        required: false,
        place,
        doc,
    }
}
pub const fn tool(
    name: &'static str,
    title: &'static str,
    doc: &'static str,
    op: Op,
    fields: &'static [Field],
) -> Tool {
    Tool {
        name,
        title,
        doc,
        op,
        fields,
    }
}
pub const fn subscription(suffix: &'static str) -> IdPath {
    (
        "/v1/subscriptions/",
        "subscription_id",
        "Subscription ID (from list_subscriptions).",
        suffix,
    )
}
const PLAN_FILTER: Field = opt(
    "plan_type",
    Enum(PLAN_TYPES),
    Query("filter[planType]"),
    "Return only this plan type.",
);

const TOOLS: &[Tool] = &[
    tool(
        "create_subscription_group",
        "Create Subscription Group",
        "Create a subscription group for an app. Next: create_subscription, then create_subscription_group_version and create_subscription_group_localization.",
        Op::Create("subscriptionGroups"),
        &[
            need("app_id", Id, Relation("app", "apps"), "App ID."),
            need(
                "reference_name",
                Text,
                Attribute("referenceName"),
                "Internal name, not shown to customers.",
            ),
        ],
    ),
    tool(
        "update_subscription_group",
        "Update Subscription Group",
        "Rename a subscription group (internal reference name only).",
        Op::Update("subscriptionGroups", "group_id"),
        &[need(
            "reference_name",
            Text,
            Attribute("referenceName"),
            "New internal name.",
        )],
    ),
    tool(
        "delete_subscription_group",
        "Delete Subscription Group",
        "Permanently delete a subscription group.",
        Op::Delete("subscriptionGroups", "group_id"),
        &[],
    ),
    tool(
        "create_subscription",
        "Create Subscription",
        "Create an auto-renewable subscription in a group. product_id is the StoreKit identifier and cannot be changed by update_subscription. Next: create_subscription_version, create_subscription_localization, create_subscription_plan_availability, set_subscription_prices and upload_subscription_review_screenshot; then attach the version with add_review_submission_item.",
        Op::Create("subscriptions"),
        &[
            need(
                "group_id",
                Id,
                Relation("group", "subscriptionGroups"),
                "Subscription group ID.",
            ),
            need("name", Text, Attribute("name"), "Internal reference name."),
            need(
                "product_id",
                Text,
                Attribute("productId"),
                "Product identifier used by StoreKit, e.g. com.example.pro.monthly.",
            ),
            opt(
                "subscription_period",
                Enum(PERIODS),
                Attribute("subscriptionPeriod"),
                "Renewal period. Optional at creation, but set it before pricing.",
            ),
            opt(
                "family_sharable",
                Bool,
                Attribute("familySharable"),
                "Allow Family Sharing.",
            ),
            opt(
                "review_note",
                Text,
                Attribute("reviewNote"),
                "Note for App Review.",
            ),
            opt(
                "group_level",
                Int(1),
                Attribute("groupLevel"),
                "Service level within the group; 1 is the highest.",
            ),
        ],
    ),
    tool(
        "update_subscription",
        "Update Subscription",
        "Change a subscription. Omitted fields stay unchanged.",
        Op::Update("subscriptions", "subscription_id"),
        &[
            opt("name", Text, Attribute("name"), "Internal reference name."),
            opt(
                "subscription_period",
                Enum(PERIODS),
                Attribute("subscriptionPeriod"),
                "Renewal period.",
            ),
            opt(
                "family_sharable",
                Bool,
                Attribute("familySharable"),
                "Allow Family Sharing.",
            ),
            opt(
                "review_note",
                Text,
                Attribute("reviewNote"),
                "Note for App Review.",
            ),
            opt(
                "group_level",
                Int(1),
                Attribute("groupLevel"),
                "Service level within the group; 1 is the highest.",
            ),
        ],
    ),
    tool(
        "delete_subscription",
        "Delete Subscription",
        "Permanently delete a subscription.",
        Op::Delete("subscriptions", "subscription_id"),
        &[],
    ),
    tool(
        "list_subscription_prices",
        "List Subscription Prices",
        "List current, scheduled and preserved prices of a subscription with territory, currency and price point. startDate null is the initial price; preserved true applies to existing subscribers only.",
        Op::List(subscription("/prices"), PRICE_INCLUDE, true),
        &[PLAN_FILTER],
    ),
    tool(
        "delete_subscription_price",
        "Delete Subscription Price",
        "Delete a scheduled subscription price change (IDs from list_subscription_prices).",
        Op::Delete("subscriptionPrices", "price_id"),
        &[],
    ),
    tool(
        "get_subscription_grace_period",
        "Get Subscription Grace Period",
        "Get an app's billing grace period settings and their ID.",
        Op::Get(
            ("/v1/apps/", "app_id", "App ID.", "/subscriptionGracePeriod"),
            &[],
        ),
        &[],
    ),
    tool(
        "update_subscription_grace_period",
        "Update Subscription Grace Period",
        "Change the billing grace period, which applies to every subscription of the app. Omitted fields stay unchanged.",
        Op::Update("subscriptionGracePeriods", "grace_period_id"),
        &[
            opt(
                "opt_in",
                Bool,
                Attribute("optIn"),
                "Enable the grace period in production.",
            ),
            opt(
                "sandbox_opt_in",
                Bool,
                Attribute("sandboxOptIn"),
                "Enable the grace period in the sandbox.",
            ),
            opt(
                "duration",
                Enum(&["THREE_DAYS", "SIXTEEN_DAYS", "TWENTY_EIGHT_DAYS"]),
                Attribute("duration"),
                "Grace period length.",
            ),
            opt(
                "renewal_type",
                Enum(&["ALL_RENEWALS", "PAID_TO_PAID_ONLY"]),
                Attribute("renewalType"),
                "Which renewals qualify.",
            ),
        ],
    ),
    tool(
        "get_subscription_review_screenshot",
        "Get Subscription Review Screenshot",
        "Get the App Review screenshot of a subscription and its processing state.",
        Op::Get(
            subscription("/appStoreReviewScreenshot"),
            &[(
                "fields[subscriptionAppStoreReviewScreenshots]",
                SCREENSHOT_FIELDS,
            )],
        ),
        &[],
    ),
    tool(
        "delete_subscription_review_screenshot",
        "Delete Subscription Review Screenshot",
        "Delete the App Review screenshot of a subscription.",
        Op::Delete("subscriptionAppStoreReviewScreenshots", "screenshot_id"),
        &[],
    ),
    tool(
        "get_in_app_purchase_review_screenshot",
        "Get In App Purchase Review Screenshot",
        "Get the App Review screenshot of an in-app purchase and its processing state.",
        Op::Get(
            (
                "/v2/inAppPurchases/",
                "iap_id",
                "In-app purchase ID (from list_in_app_purchases).",
                "/appStoreReviewScreenshot",
            ),
            &[(
                "fields[inAppPurchaseAppStoreReviewScreenshots]",
                SCREENSHOT_FIELDS,
            )],
        ),
        &[],
    ),
    tool(
        "delete_in_app_purchase_review_screenshot",
        "Delete In App Purchase Review Screenshot",
        "Delete the App Review screenshot of an in-app purchase.",
        Op::Delete("inAppPurchaseAppStoreReviewScreenshots", "screenshot_id"),
        &[],
    ),
];

/// Every single-request tool.
pub fn all() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().chain(offer_table::TOOLS)
}
