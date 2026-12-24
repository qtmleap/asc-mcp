//! L3: bounded results, explicit truncation, lossless continuation.
use super::*;

const SELF: &str = "https://api.test/v1/apps?limit=50&sort=name";
const NEXT: &str = "https://api.test/v1/apps?cursor=abc&limit=50";

fn page(count: usize, filler: usize) -> Value {
    let items: Vec<Value> = (0..count)
        .map(|i| {
            json!({"type":"apps","id":format!("app{i}"),
                "attributes":{"name":"n".repeat(filler)},
                "relationships":{"info":{"data":{"type":"appInfos","id":format!("i{i}")}}},
                "links":{"self":"https://api.test/v1/apps/x"}})
        })
        .collect();
    let included: Vec<Value> = (0..count)
        .map(|i| json!({"type":"appInfos","id":format!("i{i}"),"attributes":{"state":"READY"}}))
        .collect();
    json!({"data":items,"included":included,"links":{"self":SELF,"next":NEXT},
        "meta":{"paging":{"total":120,"limit":50}}})
}

fn list_tool(name: &str) {
    let mut tools = vec![tool(name, &["cursor", "limit"])];
    enhance(&mut tools);
}

/// Follow continuation cursors and return every delivered id.
fn drain(name: &str, args: Value, settings: &Settings) -> Vec<String> {
    let mut args = args;
    let mut seen = Vec::new();
    loop {
        let (options, forwarded) = prepare(name, &args).unwrap();
        assert!(forwarded.get("output_mode").is_none());
        if args["cursor"].is_string() {
            assert_eq!(forwarded["cursor"], SELF, "the marker is removed");
            assert!(forwarded.get("limit").is_none());
        }
        let out = render_with(settings, &options, page(50, 2_000));
        let data = &out["structuredContent"];
        assert!(shrink::size(data) <= settings.max_bytes);
        assert!(out["content"][0]["text"].as_str().unwrap().len() <= settings.max_bytes);
        let items = data["data"].as_array().unwrap();
        assert!(!items.is_empty());
        assert_eq!(data["included"].as_array().unwrap().len(), items.len());
        seen.extend(items.iter().map(|v| v["id"].as_str().unwrap().to_owned()));
        let cursor = data["next_cursor"].as_str().unwrap().to_owned();
        if data["truncated"] != true {
            assert_eq!(cursor, NEXT);
            return seen;
        }
        assert!(cursor.contains("ascResume="));
        assert!(!data.to_string().contains(NEXT), "nothing may be skipped");
        args["cursor"] = json!(cursor);
    }
}

#[test]
fn oversized_pages_continue_without_loss_or_duplicates() {
    list_tool("list_apps_paged");
    let settings = Settings::default();
    let expected: Vec<String> = (0..50).map(|i| format!("app{i}")).collect();
    for mode in ["full", "compact"] {
        let args = json!({"limit":50,"output_mode":mode});
        assert_eq!(drain("list_apps_paged", args, &settings), expected);
    }
}

#[test]
fn small_pages_keep_their_shape_and_gain_next_cursor() {
    list_tool("list_small");
    let (options, _) = prepare("list_small", &json!({})).unwrap();
    let original = page(2, 10);
    let out = render_with(&Settings::default(), &options, original.clone());
    let data = &out["structuredContent"];
    assert_eq!(data["data"], original["data"]);
    assert_eq!(data["links"], original["links"]);
    assert_eq!(data["next_cursor"], NEXT);
    assert!(data.get("truncated").is_none());
    assert_eq!(
        out["content"][0]["text"],
        serde_json::to_string(data).unwrap()
    );
}

#[test]
fn compact_mode_flattens_resources() {
    list_tool("list_compact");
    let (options, _) = prepare("list_compact", &json!({"output_mode":"compact"})).unwrap();
    let out = render_with(&Settings::default(), &options, page(1, 3));
    let data = &out["structuredContent"];
    assert_eq!(
        data["data"][0],
        json!({"type":"apps","id":"app0","name":"nnn","info":"i0"})
    );
    assert!(data.get("links").is_none());
    assert_eq!(data["next_cursor"], NEXT);
}

#[test]
fn a_changed_list_is_refused() {
    list_tool("list_changed");
    let (options, _) = prepare("list_changed", &json!({})).unwrap();
    let out = render_with(&Settings::default(), &options, page(50, 2_000));
    let cursor = out["structuredContent"]["next_cursor"].clone();
    let (options, _) = prepare("list_changed", &json!({ "cursor": cursor })).unwrap();
    let mut changed = page(50, 2_000);
    changed["data"].as_array_mut().unwrap().remove(0);
    let out = render_with(&Settings::default(), &options, changed);
    assert_eq!(out["isError"], true);
    assert!(out.to_string().contains("restart"));
}

#[test]
fn unpageable_cuts_are_flagged_and_drop_the_next_link() {
    let out = plain(page(50, 2_000));
    let data = &out["structuredContent"];
    assert!(shrink::size(data) <= DEFAULT_MAX_BYTES);
    assert_eq!(data["truncated"], true);
    assert!(data["truncation"]["note"].is_string());
    assert!(data.get("next_cursor").is_none());
    assert!(data["links"].get("next").is_none());
}

#[test]
fn one_huge_item_and_non_list_results_stay_bounded() {
    list_tool("list_huge");
    let (options, _) = prepare("list_huge", &json!({})).unwrap();
    let out = render_with(&Settings::default(), &options, page(3, 100_000));
    let data = &out["structuredContent"];
    assert!(
        shrink::size(data) <= DEFAULT_MAX_BYTES,
        "{}",
        shrink::size(data)
    );
    assert_eq!(data["data"].as_array().unwrap().len(), 1);
    assert!(
        data["next_cursor"]
            .as_str()
            .unwrap()
            .contains("ascResume=1%3A")
    );
    let many: serde_json::Map<String, Value> =
        (0..5_000).map(|i| (format!("k{i}"), json!(i))).collect();
    for value in [
        json!({"logText":"界".repeat(100_000)}),
        json!({"rows":vec![json!({"a":"b".repeat(100)}); 2_000]}),
        Value::Object(many),
        json!([1, 2, 3]),
    ] {
        let big = shrink::size(&value) > DEFAULT_MAX_BYTES;
        let out = plain(value);
        let data = &out["structuredContent"];
        assert!(shrink::size(data) <= DEFAULT_MAX_BYTES);
        assert_eq!(data["truncated"] == true, big);
    }
    let compound = plain(json!({"content":[{"type":"text","text":"x".repeat(200_000)}]}));
    assert!(compound.to_string().len() < DEFAULT_MAX_BYTES + 500);
    assert!(compound.to_string().contains("truncated"));
}

#[test]
fn settings_are_clamped_and_text_can_be_summarized() {
    let lookup = |k: &str| match k {
        "ASC_OUTPUT_MAX_BYTES" => Some("1".to_owned()),
        "ASC_OUTPUT_TEXT" => Some("summary".to_owned()),
        _ => None,
    };
    let settings = Settings::from_lookup(lookup);
    assert_eq!(settings.max_bytes, MIN_MAX_BYTES);
    let out = render_with(&settings, &Options::default(), page(1, 5));
    assert!(out["content"][0]["text"].as_str().unwrap().len() < 300);
    assert_eq!(out["structuredContent"]["data"][0]["id"], "app0");
}

#[test]
fn legacy_cursor_descriptions_are_corrected() {
    let mut tools = vec![json!({"name":"list_desc","inputSchema":{"properties":{
        "cursor":{"type":"string","description":"Next cursor from the previous page"}}}})];
    enhance(&mut tools);
    let properties = &tools[0]["inputSchema"]["properties"];
    assert!(
        properties["cursor"]["description"]
            .as_str()
            .unwrap()
            .starts_with("next_cursor")
    );
    assert_eq!(
        properties["output_mode"]["enum"],
        json!(["full", "compact"])
    );
}

#[test]
fn cutting_text_only_keeps_the_next_page() {
    let mut single = page(1, 100_000);
    single["included"] = json!([]);
    let data = plain(single)["structuredContent"].clone();
    assert!(shrink::size(&data) <= DEFAULT_MAX_BYTES);
    assert_eq!(data["truncated"], true);
    assert_eq!(data["next_cursor"], NEXT);
    let log = json!({"text":"x".repeat(100_000),"next_cursor":NEXT});
    assert_eq!(plain(log)["structuredContent"]["next_cursor"], NEXT);
}
