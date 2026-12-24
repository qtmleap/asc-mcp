//! Cutting must not leave usable tokens, wrong counts or unreachable records.
use super::*;

fn long(n: usize) -> String {
    "v".repeat(n)
}

#[test]
fn token_bearing_previews_are_complete_or_fail_closed() {
    for key in ["confirmation_token", "plan_id", "snapshot_token"] {
        let preview = json!({"changes":[{"old":long(60_000),"new":long(60_000)}],
            "nested":{"deeper":[{ key: "TOKENVALUE" }]}});
        let out = plain(preview.clone());
        assert_eq!(
            out["structuredContent"], preview,
            "{key}: nothing is trimmed"
        );
        let huge = json!({"changes":vec![long(1_000); 500], "nested":[{ key: "TOKENVALUE" }]});
        let out = plain(huge);
        assert_eq!(out["isError"], true);
        assert!(!out.to_string().contains("TOKENVALUE"));
        assert!(out.to_string().contains("withheld"));
    }
    let error = render_error(
        "x",
        "failed".into(),
        Some(json!({"a":{"plan_id":"TOKENVALUE"},"log":long(100_000)})),
    );
    assert!(!error.to_string().contains("TOKENVALUE"));
    let text = json!({"confirmation_token":"TOKENVALUE","rows":vec![long(1_000); 500]});
    let out = plain(json!({"content":[{"type":"text","text":text.to_string()}]}));
    assert!(!out.to_string().contains("TOKENVALUE"));
}

#[test]
fn multi_app_checks_drop_whole_apps_and_say_so() {
    let apps: Vec<Value> = (0..5)
        .map(|i| json!({"app_id":i.to_string(),"status":"new_messages","snapshot_token":"t","body":long(100_000)}))
        .collect();
    let out =
        plain(json!({"apps":apps,"omitted_app_ids":[],"complete":true,"apps_with_new_messages":5}));
    let data = &out["structuredContent"];
    let kept = data["apps"].as_array().unwrap().len();
    assert!(kept < 5 && kept > 0);
    assert_eq!(data["complete"], false);
    assert_eq!(data["apps_with_new_messages"], kept);
    assert_eq!(data["omitted_app_ids"].as_array().unwrap().len(), 5 - kept);
    assert_eq!(data["apps"][0]["body"], long(100_000));
}

#[test]
fn table_rows_are_counted_and_every_row_is_reachable() {
    let total = 1_000_u64;
    let mut offset = 0;
    let mut seen = Vec::new();
    while offset < total {
        let rows: Vec<Value> = (offset..total)
            .map(|i| json!({"n":i,"title":long(300)}))
            .collect();
        let out = plain(
            json!({"column_names":["n","title"],"rows":rows,"total_row_count":total,
            "returned_row_count":total - offset,"offset":offset,"truncated":false,
            "totals":[{"sum":"5"}]}),
        );
        let data = &out["structuredContent"];
        assert!(shrink::size(data) <= DEFAULT_MAX_BYTES);
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(data["returned_row_count"], rows.len());
        assert_eq!(data["totals"][0]["sum"], "5");
        seen.extend(rows.iter().map(|r| r["n"].as_u64().unwrap()));
        match data["next_offset"].as_u64() {
            Some(next) => {
                assert_eq!(next, offset + rows.len() as u64);
                assert_eq!(data["truncated"], true);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(seen, (0..total).collect::<Vec<_>>());
    let lines = plain(json!({"offset":5,"line_count":9_000,"csv_lines":vec![long(100); 1_000]}));
    let data = &lines["structuredContent"];
    let kept = data["csv_lines"].as_array().unwrap().len() as u64;
    assert_eq!(data["next_offset"], 5 + kept);
    assert_eq!(data["line_count"], 9_000);
}

fn reviews() -> Value {
    let item = |i: usize| json!({"review_id":format!("R{i}"),"body":long(1_500)});
    json!({"app_id":"1","unanswered":(0..60).map(item).collect::<Vec<_>>(),
        "response_not_published":(60..80).map(item).collect::<Vec<_>>(),
        "unanswered_count":60,"response_not_published_count":20,
        "next_cursor":null,"complete":true})
}

#[test]
fn trimmed_reviews_are_counted_incomplete_and_resumable() {
    let name = "list_reviews_sectioned";
    enhance(&mut [tool(name, &["cursor", "limit", "app_id"])]);
    let first = json!({"app_id":"1","limit":80,"ratings":[1,2]});
    let mut args = first.clone();
    let mut seen = Vec::new();
    loop {
        let (options, forwarded) = prepare(name, &args).unwrap();
        assert_eq!(forwarded["limit"], 80, "the same page is read again");
        assert_eq!(forwarded["ratings"], json!([1, 2]));
        assert!(forwarded.get("cursor").is_none());
        let out = render_with(&Settings::default(), &options, reviews());
        let data = &out["structuredContent"];
        assert!(shrink::size(data) <= DEFAULT_MAX_BYTES);
        for (key, count) in [
            ("unanswered", "unanswered_count"),
            ("response_not_published", "response_not_published_count"),
        ] {
            let items = data[key].as_array().unwrap();
            assert_eq!(data[count], items.len());
            seen.extend(
                items
                    .iter()
                    .map(|r| r["review_id"].as_str().unwrap().to_owned()),
            );
        }
        if data["complete"] == true {
            assert!(data["next_cursor"].is_null());
            break;
        }
        args = json!({"app_id":"1","cursor":data["next_cursor"]});
    }
    assert_eq!(seen, (0..80).map(|i| format!("R{i}")).collect::<Vec<_>>());
}

#[test]
fn generic_cuts_correct_flags_and_counts() {
    let out = plain(
        json!({"batch":{"items":vec![long(500); 400],"items_count":400,"complete":true},
        "complete":true,"omitted_count":0}),
    );
    let data = &out["structuredContent"];
    let kept = data["batch"]["items"].as_array().unwrap().len();
    assert_eq!(data["batch"]["items_count"], kept);
    assert_eq!(data["batch"]["complete"], false);
    assert_eq!(data["complete"], false);
}
