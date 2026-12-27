//! Offline acceptance tests that cross feature domains, driven only through
//! MCP JSON-RPC against a stateful, credential-free fake of Apple's API.
//!
//! The fake checks every request against the bundled Apple OpenAPI document, so
//! an invented endpoint, query parameter or attribute fails the workflow.
#[path = "expanded_workflows/apple.rs"]
mod apple;
#[path = "expanded_workflows/mcp.rs"]
mod mcp;
#[path = "expanded_workflows/release.rs"]
mod release;
#[path = "expanded_workflows/rules.rs"]
mod rules;
#[path = "expanded_workflows/schema.rs"]
mod schema;
#[path = "expanded_workflows/state.rs"]
mod state;
#[path = "expanded_workflows/testflight.rs"]
mod testflight;
