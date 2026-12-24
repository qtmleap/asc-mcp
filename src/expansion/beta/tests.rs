//! Descriptor checks; request behaviour is in `tests/beta_expansion.rs`.
use super::{enhance, tools as beta_tools};
use crate::catalog;

#[test]
fn descriptors_are_closed_unique_and_annotated() {
    let tools = beta_tools();
    let mut names = std::collections::HashSet::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(names.insert(name), "duplicate {name}");
        assert!(catalog::find(name).is_none(), "{name} collides");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        assert!(tool["annotations"]["readOnlyHint"].is_boolean(), "{name}");
        assert!(
            tool["annotations"]["destructiveHint"].is_boolean(),
            "{name}"
        );
    }
    for name in [
        "update_build",
        "remove_testers_from_group",
        "remove_builds_from_beta_group",
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["destructiveHint"], true, "{name}");
    }
}

#[test]
fn enhance_extends_existing_descriptors_only() {
    let mut tools = catalog::tools();
    enhance(&mut tools);
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    let properties = &find("create_beta_group")["inputSchema"]["properties"];
    for key in [
        "app_id",
        "name",
        "feedback_enabled",
        "public_link_enabled",
        "is_internal_group",
        "has_access_to_all_builds",
        "public_link_limit_enabled",
        "public_link_limit",
    ] {
        assert!(properties[key].is_object(), "{key}");
    }
    let description = find("remove_beta_tester")["description"].as_str().unwrap();
    assert!(description.contains("remove_testers_from_group"));
}
