//! Offer tools that map to exactly one Apple request.
use super::{
    spec::{DURATIONS, Field, IdPath, Kind::*, OFFER_MODES, Op, PLAN_TYPES, Place::*, Tool},
    table::{PRICE_INCLUDE, need, opt, subscription, tool},
};

const fn offer_code(suffix: &'static str) -> IdPath {
    (
        "/v1/subscriptionOfferCodes/",
        "offer_code_id",
        "Subscription offer code ID (from list_subscription_offer_codes).",
        suffix,
    )
}
const fn promotional(suffix: &'static str) -> IdPath {
    (
        "/v1/subscriptionPromotionalOffers/",
        "promotional_offer_id",
        "Promotional offer ID (from list_subscription_promotional_offers).",
        suffix,
    )
}
const OFFER_CODE: Field = need(
    "offer_code_id",
    Id,
    Relation("offerCode", "subscriptionOfferCodes"),
    "Subscription offer code ID (from list_subscription_offer_codes).",
);
const NUMBER_OF_CODES: Field = need(
    "number_of_codes",
    Int(1),
    Attribute("numberOfCodes"),
    "How many redemptions or codes to allow.",
);
const ACTIVE: Field = need(
    "active",
    Bool,
    Attribute("active"),
    "false deactivates the codes.",
);

pub const TOOLS: &[Tool] = &[
    tool(
        "list_subscription_introductory_offers",
        "List Subscription Introductory Offers",
        "List introductory offers of a subscription with territory and price point.",
        Op::List(subscription("/introductoryOffers"), PRICE_INCLUDE, true),
        &[],
    ),
    tool(
        "update_subscription_introductory_offer",
        "Update Subscription Introductory Offer",
        "Change the end date of an introductory offer, the only field Apple allows. To change anything else, delete it and create a new one.",
        Op::Update("subscriptionIntroductoryOffers", "introductory_offer_id"),
        &[need(
            "end_date",
            Date,
            Attribute("endDate"),
            "Last day of the offer",
        )],
    ),
    tool(
        "delete_subscription_introductory_offer",
        "Delete Subscription Introductory Offer",
        "Delete an introductory offer.",
        Op::Delete("subscriptionIntroductoryOffers", "introductory_offer_id"),
        &[],
    ),
    tool(
        "list_subscription_promotional_offers",
        "List Subscription Promotional Offers",
        "List promotional offers of a subscription. Read their prices with list_subscription_promotional_offer_prices.",
        Op::List(subscription("/promotionalOffers"), &[], true),
        &[],
    ),
    tool(
        "get_subscription_promotional_offer",
        "Get Subscription Promotional Offer",
        "Get one promotional offer.",
        Op::Get(promotional(""), &[]),
        &[],
    ),
    tool(
        "list_subscription_promotional_offer_prices",
        "List Subscription Promotional Offer Prices",
        "List the prices of a promotional offer by territory.",
        Op::List(promotional("/prices"), PRICE_INCLUDE, true),
        &[],
    ),
    tool(
        "delete_subscription_promotional_offer",
        "Delete Subscription Promotional Offer",
        "Delete a promotional offer. Apps that still sign it can no longer apply it.",
        Op::Delete("subscriptionPromotionalOffers", "promotional_offer_id"),
        &[],
    ),
    tool(
        "list_subscription_offer_code_prices",
        "List Subscription Offer Code Prices",
        "List the prices of a subscription offer code by territory.",
        Op::List(offer_code("/prices"), PRICE_INCLUDE, true),
        &[],
    ),
    tool(
        "list_subscription_offer_code_custom_codes",
        "List Subscription Offer Code Custom Codes",
        "List custom codes of a subscription offer code.",
        Op::List(offer_code("/customCodes"), &[], false),
        &[],
    ),
    tool(
        "create_subscription_offer_code_custom_code",
        "Create Subscription Offer Code Custom Code",
        "Create a custom code, such as SPRING26, that customers can redeem for a subscription offer code.",
        Op::Create("subscriptionOfferCodeCustomCodes"),
        &[
            OFFER_CODE,
            need(
                "custom_code",
                Text,
                Attribute("customCode"),
                "The code customers enter.",
            ),
            NUMBER_OF_CODES,
            opt(
                "expiration_date",
                Date,
                Attribute("expirationDate"),
                "Last day the code can be redeemed",
            ),
        ],
    ),
    tool(
        "update_subscription_offer_code_custom_code",
        "Update Subscription Offer Code Custom Code",
        "Activate or deactivate a custom code.",
        Op::Update("subscriptionOfferCodeCustomCodes", "custom_code_id"),
        &[ACTIVE],
    ),
    tool(
        "list_subscription_offer_code_one_time_use_codes",
        "List Subscription Offer Code One Time Use Codes",
        "List one-time-use code batches of a subscription offer code.",
        Op::List(offer_code("/oneTimeUseCodes"), &[], false),
        &[],
    ),
    tool(
        "create_subscription_offer_code_one_time_use_code",
        "Create Subscription Offer Code One Time Use Code",
        "Generate a batch of one-time-use codes. Read them with get_subscription_offer_code_one_time_use_code_values.",
        Op::Create("subscriptionOfferCodeOneTimeUseCodes"),
        &[
            OFFER_CODE,
            NUMBER_OF_CODES,
            need(
                "expiration_date",
                Date,
                Attribute("expirationDate"),
                "Last day the codes can be redeemed",
            ),
            opt(
                "environment",
                Enum(&["PRODUCTION", "SANDBOX"]),
                Attribute("environment"),
                "Where the codes work.",
            ),
        ],
    ),
    tool(
        "update_subscription_offer_code_one_time_use_code",
        "Update Subscription Offer Code One Time Use Code",
        "Activate or deactivate a batch of one-time-use codes.",
        Op::Update(
            "subscriptionOfferCodeOneTimeUseCodes",
            "one_time_use_code_id",
        ),
        &[ACTIVE],
    ),
];

/// Base entry of the introductory offer; `offers` adds cross-field checks.
pub const INTRODUCTORY: Tool = tool(
    "create_subscription_introductory_offer",
    "Create Subscription Introductory Offer",
    "Create an introductory offer for new subscribers. FREE_TRIAL takes no price; omit territory_id to cover every territory. PAY_AS_YOU_GO and PAY_UP_FRONT need territory_id and that territory's price_point_id (from list_subscription_price_points), one call per territory.",
    Op::Create("subscriptionIntroductoryOffers"),
    &[
        need(
            "subscription_id",
            Id,
            Relation("subscription", "subscriptions"),
            "Subscription ID.",
        ),
        need(
            "offer_mode",
            Enum(OFFER_MODES),
            Attribute("offerMode"),
            "How the customer pays during the offer.",
        ),
        need(
            "duration",
            Enum(DURATIONS),
            Attribute("duration"),
            "Length of one offer period.",
        ),
        need(
            "number_of_periods",
            Int(1),
            Attribute("numberOfPeriods"),
            "Number of periods. Use 1 for FREE_TRIAL and PAY_UP_FRONT.",
        ),
        opt(
            "territory_id",
            Id,
            Relation("territory", "territories"),
            "Three-letter territory ID, e.g. USA.",
        ),
        opt(
            "price_point_id",
            Id,
            Relation("subscriptionPricePoint", "subscriptionPricePoints"),
            "Subscription price point ID for the territory.",
        ),
        opt(
            "start_date",
            Date,
            Attribute("startDate"),
            "First day of the offer",
        ),
        opt(
            "end_date",
            Date,
            Attribute("endDate"),
            "Last day of the offer",
        ),
        opt(
            "plan_type",
            Enum(PLAN_TYPES),
            Attribute("targetSubscriptionPlanType"),
            "Subscription plan type the offer targets.",
        ),
    ],
);
