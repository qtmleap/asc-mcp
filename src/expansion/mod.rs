//! Registry of feature modules. Each domain exposes `tools()` and `handle()`;
//! modules that extend existing tools also expose `enhance()`. New tools are
//! listed only with public API credentials, like provisioning tools.
use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;
use std::sync::OnceLock;

pub mod auth;
pub mod beta;
pub mod commerce;
pub mod diagnostics;
pub mod metadata;
mod output_schema;
pub mod readiness;
pub mod reports;
pub mod reviews;
pub mod signing;
pub mod store;

type Registry = Vec<(&'static str, Vec<Value>)>;

/// Descriptors grouped by domain, in listing order.
pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        vec![
            ("signing", signing::tools()),
            ("commerce", commerce::tools()),
            ("store", store::tools()),
            ("readiness", readiness::tools()),
            ("beta", beta::tools()),
            ("metadata", metadata::tools()),
            ("diagnostics", diagnostics::tools()),
            ("reviews", reviews::tools()),
            ("reports", reports::tools()),
            ("auth", auth::tools()),
        ]
    })
}

pub fn tools() -> Vec<Value> {
    registry()
        .iter()
        .flat_map(|(_, tools)| tools.iter().cloned())
        .collect()
}

/// Domain that added `name`; `None` for legacy tools, including enhanced ones.
pub fn domain_of(name: &str) -> Option<&'static str> {
    registry()
        .iter()
        .find(|(_, tools)| tools.iter().any(|t| t["name"] == name))
        .map(|(domain, _)| *domain)
}

/// Lets feature modules extend descriptors of existing tools in place.
pub fn enhance(tools: &mut [Value]) {
    store::enhance(tools);
    beta::enhance(tools);
    reports::enhance(tools);
    commerce::enhance(tools);
    diagnostics::enhance(tools);
    // Last: it reads the descriptors the domains have finished.
    output_schema::enhance(tools);
}

/// Dispatches one domain; `Ok(None)` when it does not implement `name`.
pub async fn handle_in(
    domain: &str,
    client: &ApiClient,
    name: &str,
    args: &Value,
) -> Result<Option<Value>> {
    // Boxed so unrelated domains do not inflate the dispatcher's future.
    match domain {
        "signing" => Box::pin(signing::handle(client, name, args)).await,
        "commerce" => Box::pin(commerce::handle(client, name, args)).await,
        "store" => Box::pin(store::handle(client, name, args)).await,
        "readiness" => Box::pin(readiness::handle(client, name, args)).await,
        "beta" => Box::pin(beta::handle(client, name, args)).await,
        "metadata" => Box::pin(metadata::handle(client, name, args)).await,
        "diagnostics" => Box::pin(diagnostics::handle(client, name, args)).await,
        "reviews" => Box::pin(reviews::handle(client, name, args)).await,
        "reports" => Box::pin(reports::handle(client, name, args)).await,
        "auth" => Box::pin(auth::handle(client, name, args)).await,
        _ => Ok(None),
    }
}

/// New tools go to their own domain. Existing names are offered to every
/// domain first, so an enhanced tool can take over; `None` selects legacy code.
pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    if let Some(domain) = domain_of(name) {
        return handle_in(domain, client, name, args).await;
    }
    for (domain, _) in registry() {
        if let Some(value) = handle_in(domain, client, name, args).await? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
