//! Store metadata and merchandising (gap M1): bulk localized text with a
//! snapshot, plan and guarded apply, plus the child resources of custom product
//! pages, in-app events, product page experiments, App Clips and nominations.
//!
//! Endpoints and bodies follow Apple's OpenAPI. Every tool is a fixed operation
//! and rejects unknown arguments before any request. Writes are sent once.
use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;

mod app_clip_advanced;
mod app_clips;
mod apply;
mod engine;
mod events;
mod fields;
mod keywords;
mod media;
mod nominations;
mod pages;
mod plan;
mod remote;
mod schema;
mod sets;
mod snapshot;
mod store;
#[cfg(test)]
mod tests;

pub fn tools() -> Vec<Value> {
    let mut tools = vec![snapshot::tool(), plan::tool(), apply::tool()];
    tools.extend(engine::specs().iter().map(engine::Spec::tool));
    tools.extend(keywords::tools());
    tools.extend(sets::tools());
    tools.extend(media::tools());
    tools.push(nominations::submit_tool());
    tools
}

/// Runs one M1 tool; `Ok(None)` means the name belongs to another module.
pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let Some(tool) = tools().into_iter().find(|tool| tool["name"] == name) else {
        return Ok(None);
    };
    schema::check(&tool["inputSchema"], args, "")?;
    if let Some(spec) = engine::specs().iter().find(|spec| spec.name == name) {
        return engine::run(client, spec, args).await.map(Some);
    }
    match name {
        snapshot::NAME => snapshot::call(client, args).await,
        plan::NAME => plan::call(client, args).await,
        apply::NAME => apply::call(client, args).await,
        nominations::SUBMIT => nominations::submit(client, args).await,
        _ if keywords::handles(name) => keywords::call(client, name, args).await,
        _ if sets::handles(name) => sets::call(client, name, args).await,
        _ => media::call(client, name, args).await,
    }
    .map(Some)
}
