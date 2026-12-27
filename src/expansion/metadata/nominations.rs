//! Featuring nominations. Creation and edits always stay drafts; submitting to
//! Apple is a separate tool that checks which nomination it is about to send.
use super::engine::{self, Op, Place, Spec, may, need};
use super::events::time;
use super::schema::{date_time, flag, id, list, locale, nullable, object, one_of, text, uri};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub const SUBMIT: &str = "submit_nomination";
const KIND: &str = "nominations";
const TYPES: &[&str] = &["APP_LAUNCH", "APP_ENHANCEMENTS", "NEW_CONTENT"];
const DEVICES: &[&str] = &["IPHONE", "IPAD", "APPLE_TV", "APPLE_WATCH", "MAC", "VISION"];

fn check_dates(args: &Value) -> Result<()> {
    if let (Some(start), Some(end)) = (
        time(&args["publish_start_date"]),
        time(&args["publish_end_date"]),
    ) {
        ensure!(
            start <= end,
            "publish_end_date is before publish_start_date"
        );
    }
    Ok(())
}
fn ids(what: &str, max: usize) -> Value {
    list(
        id(what),
        1,
        max,
        &format!("{what}s; the list replaces the current one"),
    )
}
fn fields(create: bool) -> Vec<engine::Field> {
    let main = |arg, key, schema| {
        if create {
            need(arg, Place::Attr(key), schema)
        } else {
            may(arg, Place::Attr(key), schema)
        }
    };
    let mut fields = vec![
        main("name", "name", text("Internal nomination name")),
        main("type", "type", one_of(TYPES, "What is being nominated")),
        main(
            "description",
            "description",
            text("What Apple's editors should know"),
        ),
        main(
            "publish_start_date",
            "publishStartDate",
            date_time("Expected publish date"),
        ),
        may(
            "publish_end_date",
            Place::Attr("publishEndDate"),
            nullable(date_time("End of the publish window")),
        ),
        may(
            "device_families",
            Place::Attr("deviceFamilies"),
            list(
                one_of(DEVICES, "Device family"),
                0,
                6,
                "Supported device families",
            ),
        ),
        may(
            "locales",
            Place::Attr("locales"),
            list(locale(), 0, 100, "Locales covered"),
        ),
        may(
            "supplemental_materials_uris",
            Place::Attr("supplementalMaterialsUris"),
            list(uri("Link"), 0, 50, "Links to supporting material"),
        ),
        may(
            "has_in_app_events",
            Place::Attr("hasInAppEvents"),
            nullable(flag("Includes in-app events")),
        ),
        may(
            "launch_in_select_markets_first",
            Place::Attr("launchInSelectMarketsFirst"),
            nullable(flag("Launches in selected markets first")),
        ),
        may(
            "pre_order_enabled",
            Place::Attr("preOrderEnabled"),
            nullable(flag("Offered for pre-order")),
        ),
        may(
            "notes",
            Place::Attr("notes"),
            nullable(text("Additional notes")),
        ),
    ];
    let apps = ids("App ID", 50);
    fields.push(if create {
        need("related_app_ids", Place::Many("relatedApps", "apps"), apps)
    } else {
        may("related_app_ids", Place::Many("relatedApps", "apps"), apps)
    });
    fields.push(may(
        "in_app_event_ids",
        Place::Many("inAppEvents", "appEvents"),
        ids("App event ID", 50),
    ));
    fields.push(may(
        "supported_territory_ids",
        Place::Many("supportedTerritories", "territories"),
        ids("Territory code", 200),
    ));
    fields
}

pub fn specs() -> Vec<Spec> {
    let mut create = Spec::new(
        "create_nomination",
        Op::Create,
        "/v1/nominations",
        KIND,
        "Create a featuring nomination as a draft. Nothing is sent to Apple's editors until submit_nomination.",
        fields(true),
    );
    create.fixed = &[("submitted", false)];
    create.check = Some(check_dates);
    let mut edits = fields(false);
    edits.insert(0, need("nomination_id", Place::Path, id("Nomination ID")));
    edits.push(may(
        "archived",
        Place::Attr("archived"),
        flag("Archive or unarchive"),
    ));
    let mut update = Spec::new(
        "update_nomination",
        Op::Update,
        "/v1/nominations/{}",
        KIND,
        "Edit or archive a nomination without submitting it. Omitted fields stay as they are.",
        edits,
    );
    update.check = Some(check_dates);
    vec![
        Spec::new(
            "list_nominations",
            Op::List,
            "/v1/nominations",
            KIND,
            "List featuring nominations in the given states.",
            vec![
                need(
                    "states",
                    Place::Query("filter[state]"),
                    list(
                        one_of(&["DRAFT", "SUBMITTED", "ARCHIVED"], "State"),
                        1,
                        3,
                        "States to include (required by Apple)",
                    ),
                ),
                may(
                    "types",
                    Place::Query("filter[type]"),
                    list(one_of(TYPES, "Type"), 1, 3, "Nomination types"),
                ),
                may(
                    "app_ids",
                    Place::Query("filter[relatedApps]"),
                    list(id("App ID"), 1, 50, "Only nominations for these apps"),
                ),
            ],
        ),
        Spec::new(
            "get_nomination",
            Op::Get,
            "/v1/nominations/{}",
            KIND,
            "Read one nomination with its related app, event and territory IDs.",
            vec![need("nomination_id", Place::Path, id("Nomination ID"))],
        )
        .query(&[
            ("include", "relatedApps,inAppEvents,supportedTerritories"),
            ("fields[apps]", "name,bundleId"),
            ("fields[appEvents]", "referenceName,eventState"),
            ("limit[relatedApps]", "50"),
            ("limit[inAppEvents]", "50"),
            ("limit[supportedTerritories]", "200"),
        ]),
        create,
        update,
        Spec::new(
            "delete_nomination",
            Op::Delete,
            "/v1/nominations/{}",
            KIND,
            "Delete a nomination.",
            vec![need("nomination_id", Place::Path, id("Nomination ID"))],
        ),
    ]
}

pub fn submit_tool() -> Value {
    let input = object(
        json!({
            "nomination_id":id("Nomination ID"),
            "expected_name":text("Current name of the nomination, from get_nomination. A mismatch stops the submission")
        }),
        &["nomination_id", "expected_name"],
    );
    let mut tool = engine::descriptor(
        SUBMIT,
        "Send a draft nomination to Apple's editorial team. Ask the user first. The nomination must be a draft with the expected name.",
        input,
        Op::Update,
    );
    tool["annotations"]["idempotentHint"] = json!(false);
    tool
}
pub async fn submit(client: &ApiClient, args: &Value) -> Result<Value> {
    let id = args["nomination_id"].as_str().unwrap_or_default();
    let path = format!("/v1/nominations/{}", resource_segment(id)?);
    let query = vec![("fields[nominations]".into(), "name,state".into())];
    let current = client.request("GET", &path, query, None).await?;
    let attributes = &current["data"]["attributes"];
    ensure!(
        attributes["state"] == "DRAFT",
        "nomination is not a draft; nothing was submitted"
    );
    ensure!(
        attributes["name"] == args["expected_name"],
        "nomination name does not match expected_name; nothing was submitted"
    );
    let body = json!({"data":{"type":KIND,"id":id,"attributes":{"submitted":true}}});
    engine::write(client, "PATCH", &path, Some(body)).await
}
