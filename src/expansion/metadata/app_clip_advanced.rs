//! Advanced App Clip experiences: one card per invocation URL, with inline
//! localizations and an optional place.
use super::engine::{Field, Op, Place, Spec, may, need};
use super::schema::{http_url, id, list, nullable, object, one_of, text, text_max, uri};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const ADVANCED: &str = "appClipAdvancedExperiences";
const IMAGE: &str = "appClipAdvancedExperienceImages";
const ACTIONS: &[&str] = &["OPEN", "VIEW", "PLAY"];
const LANGUAGES: &[&str] = &[
    "AR", "CA", "CS", "DA", "DE", "EL", "EN", "ES", "FI", "FR", "HE", "HI", "HR", "HU", "ID", "IT",
    "JA", "KO", "MS", "NL", "NO", "PL", "PT", "RO", "RU", "SK", "SV", "TH", "TR", "UK", "VI", "ZH",
];
const BUSINESS: &[&str] = &[
    "AUTOMOTIVE",
    "BEAUTY",
    "BIKES",
    "BOOKS",
    "CASINO",
    "EDUCATION",
    "EDUCATION_JAPAN",
    "ENTERTAINMENT",
    "EV_CHARGER",
    "FINANCIAL_USD",
    "FINANCIAL_CNY",
    "FINANCIAL_GBP",
    "FINANCIAL_JPY",
    "FINANCIAL_EUR",
    "FITNESS",
    "FOOD_AND_DRINK",
    "GAS",
    "GROCERY",
    "HEALTH_AND_MEDICAL",
    "HOTEL_AND_TRAVEL",
    "MUSIC",
    "PARKING",
    "PET_SERVICES",
    "PROFESSIONAL_SERVICES",
    "SHOPPING",
    "TICKETING",
    "TRANSIT",
];
const MAP_ACTIONS: &[&str] = &[
    "BUY_TICKETS",
    "VIEW_AVAILABILITY",
    "VIEW_PRICING",
    "HOTEL_BOOK_ROOM",
    "PARKING_RESERVE_PARKING",
    "RESTAURANT_JOIN_WAITLIST",
    "RESTAURANT_ORDER_DELIVERY",
    "RESTAURANT_ORDER_FOOD",
    "RESTAURANT_ORDER_TAKEOUT",
    "RESTAURANT_RESERVATION",
    "SCHEDULE_APPOINTMENT",
    "RESTAURANT_VIEW_MENU",
    "THEATER_NOW_PLAYING",
    "AIRLINE_BOOK_TRAVEL",
    "AIRLINE_CHECK_IN",
    "AIRLINE_FLIGHT_STATUS",
    "APPLY",
    "BOOK",
    "BOOK_ACTIVITIES",
    "BOOK_RIDES",
    "BOOK_TEETIMES",
    "BOOK_TOURS",
    "CAREERS",
    "CHARGE_EV",
    "COUPONS",
    "DONATE",
    "EVENTS",
    "EVENTS_SHOWS",
    "EVENTS_SPORTS",
    "GIFT_CARD",
    "HOTEL_AMENITIES",
    "JOIN",
    "PARKING_AVAILABLE",
    "RESTAURANT_PICKUP",
    "RETAIL_SERVICE_QUOTE",
    "RETAIL_STORE_DELIVERY",
    "RETAIL_STORE_PICKUP",
    "RETAIL_STORE_SHOP",
    "SERVICES",
    "SUPPORT",
    "PAY_TO_PARK",
];

fn place() -> Value {
    let strings = |what: &str| list(text(what), 0, 50, what);
    let address = object(
        json!({
            "street_address":strings("Street address line"), "floor":text("Floor"),
            "neighborhood":text("Neighborhood"), "locality":text("City"),
            "state_province":text("State or province"), "postal_code":text("Postal code"),
            "country_code":text("Country code")
        }),
        &[],
    );
    let coordinates = object(
        json!({
            "latitude":{"type":"number","minimum":-90,"maximum":90},
            "longitude":{"type":"number","minimum":-180,"maximum":180}
        }),
        &["latitude", "longitude"],
    );
    let mut place = object(
        json!({
            "place_id":text("Apple Maps place ID"),
            "names":strings("Place name"),
            "main_address":object(json!({"full_address":text("Full address"),"structured_address":address}), &[]),
            "display_point":object(json!({
                "coordinates":coordinates,
                "source":one_of(&["CALCULATED", "MANUALLY_PLACED"], "How the point was set")
            }), &[]),
            "map_action":one_of(MAP_ACTIONS, "Action shown in Maps"),
            "relationship":one_of(&["OWNER", "AUTHORIZED", "OTHER"], "Your relationship to the place"),
            "phone_number":object(json!({
                "number":text("Phone number"),
                "type":one_of(&["FAX", "LANDLINE", "MOBILE", "TOLLFREE"], "Phone type"),
                "intent":text("Purpose of the number")
            }), &[]),
            "home_page":uri("Web page"),
            "categories":strings("Category")
        }),
        &[],
    );
    place["description"] = json!("Physical place for a location-based App Clip");
    place
}
fn advanced(create: bool) -> Vec<Field> {
    let either = |arg, place, schema| {
        if create {
            need(arg, place, schema)
        } else {
            may(arg, place, schema)
        }
    };
    let card = object(
        json!({
            "language":one_of(LANGUAGES, "Card language"),
            "title":text_max(30, "Card title (30 characters)"),
            "subtitle":text_max(56, "Card subtitle (56 characters)")
        }),
        &["language", "title", "subtitle"],
    );
    vec![
        either(
            "header_image_id",
            Place::One("headerImage", IMAGE),
            id("ID from upload_app_clip_advanced_experience_image"),
        ),
        either(
            "is_powered_by",
            Place::Attr("isPoweredBy"),
            json!({"type":"boolean","description":"Whether the card shows the \"Powered by\" app name"}),
        ),
        either(
            "default_language",
            Place::Attr("defaultLanguage"),
            one_of(LANGUAGES, "Default card language"),
        ),
        either(
            "localizations",
            Place::Inline("localizations", "appClipAdvancedExperienceLocalizations"),
            list(card, 1, 32, "Complete set of card texts, one per language"),
        ),
        may(
            "action",
            Place::Attr("action"),
            one_of(ACTIONS, "Card button"),
        ),
        may(
            "business_category",
            Place::Attr("businessCategory"),
            nullable(one_of(BUSINESS, "Business category")),
        ),
        may("place", Place::Attr("place"), place()),
    ]
}
fn check_cards(args: &Value) -> Result<()> {
    let Some(cards) = args["localizations"].as_array() else {
        return Ok(());
    };
    let mut seen = std::collections::BTreeSet::new();
    for card in cards {
        ensure!(
            seen.insert(card["language"].as_str()),
            "localizations repeats a language"
        );
    }
    ensure!(
        args["default_language"]
            .as_str()
            .is_none_or(|language| seen.contains(&Some(language))),
        "localizations must include default_language"
    );
    Ok(())
}

pub fn specs() -> Vec<Spec> {
    let mut create = vec![
        need(
            "app_clip_id",
            Place::One("appClip", "appClips"),
            id("App Clip ID"),
        ),
        need(
            "link",
            Place::Attr("link"),
            http_url("Invocation URL of this experience; it cannot be changed later"),
        ),
    ];
    create.extend(advanced(true));
    let mut create = Spec::new(
        "create_app_clip_advanced_experience",
        Op::Create,
        "/v1/appClipAdvancedExperiences",
        ADVANCED,
        "Create an advanced App Clip experience for one invocation URL. Upload its header image first.",
        create,
    );
    create.check = Some(check_cards);
    let mut update = vec![need(
        "experience_id",
        Place::Path,
        id("Advanced experience ID"),
    )];
    update.extend(advanced(false));
    update.push(may(
        "removed",
        Place::Attr("removed"),
        json!({"type":"boolean","description":"true takes the experience out of service; Apple has no delete operation"}),
    ));
    let mut update = Spec::new(
        "update_app_clip_advanced_experience",
        Op::Update,
        "/v1/appClipAdvancedExperiences/{}",
        ADVANCED,
        "Change or remove an advanced App Clip experience. Omitted fields stay as they are.",
        update,
    );
    update.check = Some(check_cards);
    vec![
        create,
        update,
        Spec::new(
            "get_app_clip_advanced_experience_image",
            Op::Get,
            "/v1/appClipAdvancedExperienceImages/{}",
            IMAGE,
            "Read the processing state of an advanced experience header image.",
            vec![need(
                "image_id",
                Place::Path,
                id("Advanced experience image ID"),
            )],
        )
        .query(&[(
            "fields[appClipAdvancedExperienceImages]",
            "fileName,fileSize,assetDeliveryState",
        )]),
    ]
}
