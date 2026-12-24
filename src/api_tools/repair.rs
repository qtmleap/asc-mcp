//! Reviewed runtime repairs of the captured Go request recipes.
//!
//! `build_request` keeps compiling the untouched recipes and stays the
//! differential baseline; `prepare_request` compiles the recipes returned here.
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::OnceLock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Repair {
    tool: String,
    #[allow(dead_code)] // kept next to the change for reviewers
    reason: String,
    #[serde(default)]
    set: Map<String, Value>,
    #[serde(default)]
    remove: Vec<String>,
}

/// Splits a JSON pointer whose keys contain no escapes into parent and key.
fn split(pointer: &str) -> (&str, &str) {
    pointer.rsplit_once('/').expect("absolute recipe pointer")
}

fn apply(recipe: &mut Value, repair: &Repair) {
    for pointer in &repair.remove {
        let (parent, key) = split(pointer);
        recipe
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .and_then(|object| object.remove(key))
            .unwrap_or_else(|| panic!("{}: nothing to remove at {pointer}", repair.tool));
    }
    for (pointer, value) in &repair.set {
        let (parent, key) = split(pointer);
        recipe
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .unwrap_or_else(|| panic!("{}: no object at {parent}", repair.tool))
            .insert(key.to_owned(), value.clone());
    }
}

/// Recipes used at runtime: the Go recipes plus the reviewed repairs.
pub(crate) fn recipes() -> &'static Value {
    static RECIPES: OnceLock<Value> = OnceLock::new();
    RECIPES.get_or_init(|| {
        let mut recipes = super::recipes().clone();
        let repairs: Vec<Repair> =
            serde_json::from_str(include_str!("recipe_repairs.json")).expect("recipe repairs");
        for repair in &repairs {
            let recipe = recipes
                .get_mut(&repair.tool)
                .unwrap_or_else(|| panic!("{}: unknown recipe", repair.tool));
            apply(recipe, repair);
        }
        recipes
    })
}
