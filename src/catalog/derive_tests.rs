use super::{
    catalogue,
    derive::{Spec, derive},
    find, schema,
};
use crate::api_tools::runtime_recipes;
use serde_json::Value;

fn path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/catalog/generated.json")
}

/// CI gate: the checked-in facts match the bundled Apple document.
#[test]
fn generated_facts_are_current() {
    let fresh = derive(&Spec::load(), runtime_recipes());
    if std::env::var("ASC_SCHEMA_WRITE").is_ok_and(|v| v == "1") {
        // One tool per line keeps the file small and its diffs readable.
        let lines = |map: Value| {
            map.as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| format!("    {}: {v}", Value::from(k.as_str())))
                .collect::<Vec<_>>()
                .join(",\n")
        };
        let text = format!(
            "{{\n  \"openapi_version\": \"{}\",\n  \"unpublished\": {},\n  \"fields\": {{\n{}\n  }},\n  \"tools\": {{\n{}\n  }}\n}}\n",
            fresh.openapi_version,
            serde_json::to_string(&fresh.unpublished).unwrap(),
            lines(serde_json::to_value(&fresh.fields).unwrap()),
            lines(serde_json::to_value(&fresh.tools).unwrap()),
        );
        std::fs::write(path(), text).unwrap();
        return;
    }
    assert!(
        fresh == *schema::generated(),
        "src/catalog/generated.json is stale; run ASC_SCHEMA_WRITE=1 cargo test --lib catalog::derive"
    );
}

/// CI gate: every published enum is Apple's, and long ones are accounted for.
#[test]
fn published_enums_match_the_generated_facts() {
    let facts = schema::generated();
    for (name, tool) in &facts.tools {
        let properties = &find(name).unwrap()["inputSchema"]["properties"];
        for (argument, values) in &tool.enums {
            let property = &properties[argument];
            let shown = if property["type"] == "array" {
                &property["items"]["enum"]
            } else {
                &property["enum"]
            };
            assert_eq!(*shown, serde_json::json!(values), "{name}.{argument}");
        }
    }
    for key in facts.unpublished.keys() {
        assert!(find(key.split('.').next().unwrap()).is_some(), "{key}");
    }
}

/// CI gate: prose must not offer a constant that the enum refuses.
#[test]
fn descriptions_do_not_contradict_enums() {
    let mut wrong = Vec::new();
    for tool in catalogue() {
        for (key, property) in tool["inputSchema"]["properties"].as_object().unwrap() {
            let values = property["enum"]
                .as_array()
                .or_else(|| property["items"]["enum"].as_array());
            let (Some(values), Some(text)) = (values, property["description"].as_str()) else {
                continue;
            };
            let constant = |word: &&str| {
                word.len() > 3 && word.chars().all(|c| c.is_ascii_uppercase() || c == '_')
            };
            for word in text
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(constant)
            {
                if !values.iter().any(|value| value == word) {
                    wrong.push(format!("{}.{key}: {word}", tool["name"]));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
