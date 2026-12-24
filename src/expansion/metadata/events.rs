//! In-app event localizations, territory schedule and media removal. Media
//! upload is in `media`.
use super::engine::{Op, Place, Spec, may, need};
use super::schema::{date_time, id, list, locale, nullable, object, text_max};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const TEXT: &str = "appEventLocalizations";

fn schedules() -> Value {
    let item = object(
        json!({
            "territories":list(id("Territory code, e.g. USA"), 1, 200, "Territories this schedule applies to"),
            "publish_start":date_time("When the event becomes visible"),
            "event_start":date_time("When the event starts"),
            "event_end":date_time("When the event ends")
        }),
        &["territories", "publish_start", "event_start", "event_end"],
    );
    list(
        item,
        1,
        200,
        "Complete schedule. It replaces every existing entry, so include the ones to keep; read them with get_app_event",
    )
}
pub fn time(value: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok()
}
fn check_schedule(args: &Value) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    let entries = args["territory_schedules"].as_array().into_iter().flatten();
    for (index, entry) in entries.enumerate() {
        let (publish, start, end) = (
            time(&entry["publish_start"]),
            time(&entry["event_start"]),
            time(&entry["event_end"]),
        );
        ensure!(
            publish <= start && start < end,
            "territory_schedules[{index}] must satisfy publish_start <= event_start < event_end"
        );
        for territory in entry["territories"].as_array().into_iter().flatten() {
            ensure!(
                seen.insert(territory.as_str()),
                "territory_schedules[{index}] repeats a territory"
            );
        }
    }
    Ok(())
}

pub fn specs() -> Vec<Spec> {
    let texts = || {
        vec![
            may(
                "name",
                Place::Attr("name"),
                nullable(text_max(30, "Event name (30 characters)")),
            ),
            may(
                "short_description",
                Place::Attr("shortDescription"),
                nullable(text_max(50, "Event card text (50 characters)")),
            ),
            may(
                "long_description",
                Place::Attr("longDescription"),
                nullable(text_max(120, "Event details page text (120 characters)")),
            ),
        ]
    };
    let mut create = vec![
        need(
            "event_id",
            Place::One("appEvent", "appEvents"),
            id("App event ID"),
        ),
        need("locale", Place::Attr("locale"), locale()),
    ];
    create.extend(texts());
    let mut update = vec![need(
        "localization_id",
        Place::Path,
        id("Event localization ID"),
    )];
    update.extend(texts());
    let mut schedule = Spec::new(
        "set_app_event_schedule",
        Op::Update,
        "/v1/appEvents/{}",
        "appEvents",
        "Replace the whole territory schedule of an in-app event.",
        vec![
            need("event_id", Place::Path, id("App event ID")),
            need(
                "territory_schedules",
                Place::Attr("territorySchedules"),
                schedules(),
            ),
        ],
    );
    schedule.check = Some(check_schedule);
    vec![
        Spec::new(
            "list_app_event_localizations",
            Op::List,
            "/v1/appEvents/{}/localizations",
            TEXT,
            "List an in-app event's localizations with their screenshots and video clips, including media processing state.",
            vec![need("event_id", Place::Path, id("App event ID"))],
        )
        .query(&[
            ("include", "appEventScreenshots,appEventVideoClips"),
            ("fields[appEventScreenshots]", "fileName,fileSize,appEventAssetType,assetDeliveryState"),
            (
                "fields[appEventVideoClips]",
                "fileName,fileSize,appEventAssetType,previewFrameTimeCode,assetDeliveryState,videoDeliveryState",
            ),
        ]),
        Spec::new(
            "create_app_event_localization",
            Op::Create,
            "/v1/appEventLocalizations",
            TEXT,
            "Add a locale to an in-app event. Then add media with upload_app_event_media.",
            create,
        ),
        Spec::new(
            "update_app_event_localization",
            Op::Update,
            "/v1/appEventLocalizations/{}",
            TEXT,
            "Change event text in one locale. Omitted fields stay as they are; null clears a field.",
            update,
        ),
        Spec::new(
            "delete_app_event_localization",
            Op::Delete,
            "/v1/appEventLocalizations/{}",
            TEXT,
            "Delete an event localization and its media.",
            vec![need("localization_id", Place::Path, id("Event localization ID"))],
        ),
        schedule,
        Spec::new(
            "delete_app_event_screenshot",
            Op::Delete,
            "/v1/appEventScreenshots/{}",
            "appEventScreenshots",
            "Delete an event image, including an unfinished upload.",
            vec![need("screenshot_id", Place::Path, id("Event screenshot ID"))],
        ),
        Spec::new(
            "delete_app_event_video_clip",
            Op::Delete,
            "/v1/appEventVideoClips/{}",
            "appEventVideoClips",
            "Delete an event video clip, including an unfinished upload.",
            vec![need("video_clip_id", Place::Path, id("Event video clip ID"))],
        ),
    ]
}
