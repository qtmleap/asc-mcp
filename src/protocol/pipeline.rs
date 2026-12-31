//! Tool listing and the call pipeline shared by every transport:
//! authorize, validate, strip output and safety arguments, dispatch.
use super::Server;
use crate::{
    analytics, api_tools, catalog, client::ApiClient, discovery, expansion, fastlane, notary,
    notary::LocalFilePolicy, output, provisioning, release, safety, uploads,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::{
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};

/// Keeps a slow session read from discarding a finished readiness report.
const PRIVACY_BUDGET: Duration = Duration::from_secs(30);

/// Per-transport settings for one request. `Default` is unrestricted, without
/// local execution.
#[derive(Clone, Default)]
pub struct Context {
    /// Local-file policy of the transport; `None` on stdio, where the client
    /// override or `ASC_NOTARY_ALLOWED_DIRS` applies.
    pub file_policy: Option<LocalFilePolicy>,
    pub discovery: Arc<discovery::Config>,
    /// The caller runs this process itself, so tools may start local programs.
    /// Only the stdio transport sets it.
    pub local_exec: bool,
    pub fastlane: Arc<fastlane::Config>,
}

/// Configuration read from the environment by `Server::from_env`.
#[derive(Clone, Default)]
struct Installed {
    discovery: Arc<discovery::Config>,
    fastlane: Arc<fastlane::Config>,
}

fn installed() -> &'static RwLock<Installed> {
    static CONFIG: OnceLock<RwLock<Installed>> = OnceLock::new();
    CONFIG.get_or_init(Default::default)
}

/// Makes the environment configuration the default of this process. Servers
/// built from a struct literal without it stay unrestricted.
pub(super) fn install(discovery: discovery::Config, fastlane: fastlane::Config) {
    // The lock only guards a pointer swap, so a poisoned value is still valid.
    *installed().write().unwrap_or_else(|e| e.into_inner()) = Installed {
        discovery: Arc::new(discovery),
        fastlane: Arc::new(fastlane),
    };
}

impl Context {
    /// The installed discovery configuration with a transport file policy.
    /// Local execution stays off, whatever the environment enables.
    pub fn for_transport(file_policy: Option<&LocalFilePolicy>) -> Self {
        let installed = installed().read().unwrap_or_else(|e| e.into_inner());
        Self {
            file_policy: file_policy.cloned(),
            discovery: installed.discovery.clone(),
            ..Self::default()
        }
    }

    /// The installed configuration for the stdio transport and the CLI.
    pub fn for_stdio() -> Self {
        let installed = installed().read().unwrap_or_else(|e| e.into_inner());
        Self {
            file_policy: None,
            discovery: installed.discovery.clone(),
            local_exec: true,
            fastlane: installed.fastlane.clone(),
        }
    }

    pub fn with_discovery(mut self, config: Arc<discovery::Config>) -> Self {
        self.discovery = config;
        self
    }

    fn runs_fastlane(&self) -> bool {
        self.local_exec && self.fastlane.is_enabled()
    }
}

/// Tools that never use an App Store Connect credential.
const LOCAL: [&str; 5] = [
    "search_tools",
    "acknowledge_customer_reviews",
    "staple_notarization",
    "get_fastlane_match_status",
    "sync_fastlane_match",
];

/// Result of a call before it is rendered for the model.
pub(super) struct Outcome {
    pub options: output::Options,
    pub data: Value,
}

pub(super) fn contains(tools: &[Value], name: &str) -> bool {
    tools.iter().any(|t| t["name"].as_str() == Some(name))
}

pub(super) fn timeout_secs(name: &str, args: &Value) -> u64 {
    if notary::handles(name) {
        notary::dispatch_timeout_secs(name, args)
    } else if matches!(
        name,
        uploads::UPLOAD_BUILD_NAME | "upload_build_file" | "upload_app_event_media"
    ) {
        600
    } else {
        180
    }
}

impl Server {
    /// Every tool this server could offer, with final descriptors, before the
    /// discovery filter.
    pub fn tools_all_in(&self, context: &Context) -> Vec<Value> {
        // Tool listing does not require credentials. Reviewer-only startup avoids
        // exposing official handlers whose client isn't configured.
        let mut tools =
            if self.api.is_some() || (self.reviewer.is_none() && self.developer.is_none()) {
                catalog::tools()
            } else {
                Vec::new()
            };
        if let Some(reviewer) = &self.reviewer {
            tools.extend(reviewer.tools())
        }
        if let Some(developer) = &self.developer {
            tools.extend(developer.tools());
        }
        if self.api.is_some() {
            tools.extend(provisioning::tools());
            tools.push(uploads::upload_build_tool());
            tools.extend(notary::tools());
        }
        if cfg!(unix) && self.api.is_some() {
            tools.push(release::tool());
            tools.push(release::cancel::tool());
        }
        if self.api.is_some() {
            tools.extend(expansion::tools());
        }
        if self.reviewer.is_some() {
            tools.extend(expansion::reviews::session_tools());
        }
        // Opt-in and local: needs no App Store Connect credential.
        if context.runs_fastlane() {
            tools.extend(fastlane::tools_for(&context.fastlane, context.local_exec));
        }
        tools.extend(discovery::tools(&context.discovery));
        expansion::enhance(&mut tools);
        uploads::enhance(&mut tools);
        safety::enhance(&mut tools);
        output::enhance(&mut tools);
        tools
    }

    /// The tools a client may see and call under `context`.
    pub fn tools_in(&self, context: &Context) -> Vec<Value> {
        discovery::visible(&context.discovery, self.tools_all_in(context))
    }

    /// Adds the selected API profile to a finished result of a write that the
    /// public API client serves. Session, Portal and local tools use other
    /// credentials.
    pub(super) fn annotate(&self, name: &str, all: &[Value], result: &mut Value) {
        let Some(client) = &self.api else { return };
        let reviewer = self.reviewer.as_ref().is_some_and(|reviewer| {
            contains(&reviewer.tools(), name)
                || contains(&expansion::reviews::session_tools(), name)
        });
        let developer = self
            .developer
            .as_ref()
            .is_some_and(|developer| contains(&developer.tools(), name));
        let local = LOCAL.contains(&name);
        if let Some(tool) = all.iter().find(|tool| tool["name"] == name)
            && !(reviewer || developer || local)
        {
            expansion::auth::annotate_write(client, tool, result);
        }
    }

    pub(super) async fn execute(
        &self,
        name: &str,
        args: &Value,
        context: &Context,
        all: &[Value],
    ) -> Result<Outcome> {
        let tool = all
            .iter()
            .find(|t| t["name"].as_str() == Some(name))
            .ok_or_else(|| anyhow!("unknown tool"))?;
        // Carry the transport policy and the app allowlist on the client, so
        // every handler that reads local files or stored data sees them.
        let client = self.api.as_ref().map(|api| {
            let mut client = api.clone();
            if let Some(policy) = &context.file_policy {
                client = client.with_notary_file_policy(policy.clone());
            }
            if let Some(apps) = context.discovery.apps() {
                client = client.with_allowed_apps(apps.clone());
            }
            client
        });
        // Settings decide first, then the arguments. The full check comes last,
        // because an app allowlist may look up a resource's owner over HTTP.
        discovery::authorize_local(&context.discovery, all, name)?;
        validate_call(tool, name, args)?;
        discovery::authorize(&context.discovery, client.as_ref(), all, name, args).await?;
        let (options, args) = output::prepare(name, args)?;
        let args = match safety::prepare(client.as_ref(), name, &args).await? {
            safety::Prepared::Proceed(args) => args,
            safety::Prepared::Respond(data) => return Ok(Outcome { options, data }),
        };
        let args = output::resolve_secrets(name, args)?;
        let mut data = self
            .route(name, &args, context, all, client.as_ref())
            .await?;
        if name == expansion::readiness::NAME {
            self.add_app_privacy(&mut data, &args["app_id"], context, all, client.as_ref())
                .await;
        }
        Ok(Outcome { options, data })
    }

    /// Resolves the readiness report's App Privacy check from the reviewer
    /// session. The read obeys the same policy as a direct call; a missing
    /// session, refusal, failure or delay leaves the check `unknown`.
    async fn add_app_privacy(
        &self,
        report: &mut Value,
        app_id: &Value,
        context: &Context,
        all: &[Value],
        client: Option<&ApiClient>,
    ) {
        const READ: &str = "get_app_privacy_details";
        let Some(reviewer) = &self.reviewer else {
            return;
        };
        let args = json!({"app_id": app_id});
        let read = async {
            discovery::authorize(&context.discovery, client, all, READ, &args).await?;
            reviewer
                .call_with_api(READ, &args, Some(client.is_some()))
                .await
        };
        // Errors are dropped on purpose: they may describe the session.
        if let Ok(Ok(details)) = tokio::time::timeout(PRIVACY_BUDGET, read).await {
            expansion::readiness::apply_app_privacy(report, &details);
        }
    }

    async fn route(
        &self,
        name: &str,
        args: &Value,
        context: &Context,
        all: &[Value],
        client: Option<&ApiClient>,
    ) -> Result<Value> {
        if let Some(value) = discovery::handle(&context.discovery, all, name, args)? {
            return Ok(value);
        }
        if context.runs_fastlane()
            && let Some(value) =
                fastlane::handle_with(&context.fastlane, context.local_exec, name, args).await?
        {
            return Ok(value);
        }
        if let Some(reviewer) = &self.reviewer {
            if contains(&reviewer.tools(), name) {
                return reviewer
                    .call_with_api(name, args, Some(self.api.is_some()))
                    .await;
            }
            if contains(&expansion::reviews::session_tools(), name) {
                let policy = match client
                    .and_then(ApiClient::notary_file_policy)
                    .or(context.file_policy.as_ref())
                {
                    Some(policy) => policy.clone(),
                    None => LocalFilePolicy::from_env_stdio()?,
                };
                return expansion::reviews::handle_session_with(
                    reviewer, client, &policy, name, args,
                )
                .await?
                .ok_or_else(|| anyhow!("{name} is not implemented"));
            }
        }
        if let Some(developer) = &self.developer
            && contains(&developer.tools(), name)
        {
            return developer
                .call_with_reviewer(name, args, self.reviewer.as_ref())
                .await;
        }
        let client = client.ok_or_else(|| anyhow!("public API credentials are not configured"))?;
        if let Some(value) = expansion::handle(client, name, args).await? {
            return Ok(value);
        }
        if provisioning::handles(name) {
            return provisioning::call(client, name, args).await;
        }
        if notary::handles(name) {
            return notary::call_with_policy(client, name, args, context.file_policy.as_ref())
                .await;
        }
        if name == uploads::UPLOAD_BUILD_NAME {
            return uploads::call_upload_build(client, args).await;
        }
        if name == release::NAME {
            return release::call(client, &release::state_root()?, args).await;
        }
        if name == release::cancel::NAME {
            return release::cancel::call(client, &release::state_root()?, args).await;
        }
        if let Some(value) = analytics::handle(client, name, args).await? {
            return Ok(value);
        }
        if let Some(value) = uploads::handle(client, name, args).await? {
            return Ok(value);
        }
        api_tools::call(client, name, args).await
    }
}

/// Validates against the final descriptor, so arguments added by a hook are
/// accepted. A null argument means omitted, except for session, Portal,
/// provisioning, notary and release tools, whose handlers never expected one.
fn validate_call(tool: &Value, name: &str, args: &Value) -> Result<()> {
    catalog::validate_schema(tool, args)?;
    let accepts_null = catalog::find(name).is_some() || expansion::domain_of(name).is_some();
    if !accepts_null && let Some(object) = args.as_object() {
        let properties = &tool["inputSchema"]["properties"];
        for (key, value) in object {
            if value.is_null() && properties[key]["type"].is_string() {
                bail!("invalid type/value for {key}");
            }
        }
    }
    Ok(())
}
