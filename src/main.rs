use anyhow::{Result, bail};
use asc_mcp::{
    developer::DeveloperPortal,
    discovery, fastlane, http,
    notify::NotifyConfig,
    protocol::{Context, Server},
    reviewer::{self, Reviewer},
};
use clap::{Parser, Subcommand};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};

// `mod reviewer_cli;` alone would look for src/reviewer_cli.rs, next to the library.
#[path = "main/reviewer_cli.rs"]
mod reviewer_cli;
#[path = "main/stage.rs"]
mod stage;
#[path = "main/stdio.rs"]
mod stdio;

#[derive(Parser)]
#[command(version, about = "Rust App Store Connect MCP server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Serve,
    ServeHttp {
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        #[arg(long, default_value = "")]
        allowed_origins: String,
        #[arg(long, env = "ASC_MCP_AUTH_TOKENS", default_value = "")]
        auth_tokens: String,
        #[arg(long)]
        tls_cert: Option<String>,
        #[arg(long)]
        tls_key: Option<String>,
        #[arg(long, default_value = "json")]
        log_format: String,
        #[arg(long, default_value = "info")]
        log_level: String,
        /// Directories (platform path-list) that local-file notary tools may use.
        #[arg(long, env = "ASC_NOTARY_ALLOWED_DIRS")]
        notary_allowed_dirs: Option<std::ffi::OsString>,
    },
    Tools,
    Validate,
    Version,
    /// Check one app for new App Review messages, or acknowledge a snapshot.
    ReviewerCheck(reviewer_cli::Check),
    /// Preview, then confirm, how to close an unfinished reply record. Only
    /// reads from Apple; never sends a message.
    ReviewerReconcile(reviewer_cli::Reconcile),
    ReviewerImportSession {
        source: PathBuf,
    },
    ReviewerRenew,
    DeveloperLogin {
        #[arg(long)]
        apple_id: String,
        #[arg(long)]
        team_id: String,
    },
    ReviewerLogin {
        #[arg(long)]
        apple_id: Option<String>,
        /// Skip session preflight for recovery; still reuse private trust cookies.
        #[arg(long)]
        fresh: bool,
        /// Explicitly accept a different App Store Connect team after human login.
        #[arg(long)]
        accept_provider_change: bool,
    },
    /// Internal: copies stdin into the container for script/docker/mcp.sh.
    #[command(hide = true)]
    StageFile {
        id: String,
        size: u64,
        name: String,
    },
    /// Internal: removes what stage-file created.
    #[command(hide = true)]
    UnstageFile {
        id: String,
    },
}
#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
async fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Serve => stdio::serve(Arc::new(Server::from_env_stdio()?)).await,
        Command::ServeHttp {
            addr,
            allowed_origins,
            auth_tokens,
            tls_cert,
            tls_key,
            log_format,
            log_level,
            notary_allowed_dirs,
        } => {
            if !["json", "text"].contains(&log_format.as_str())
                || !["debug", "info", "warn", "error"].contains(&log_level.as_str())
            {
                bail!("invalid log format/level")
            }
            let options = http::Options {
                allowed_origins: csv(&allowed_origins),
                auth_tokens: csv(&auth_tokens),
                notary_file_policy: Some(asc_mcp::notary::LocalFilePolicy::from_http_config(
                    notary_allowed_dirs.as_deref(),
                )?),
            };
            let tls = match (tls_cert, tls_key) {
                (Some(cert), Some(key)) => Some((cert, key)),
                (None, None) => None,
                _ => bail!("--tls-cert and --tls-key must be provided together"),
            };
            let notify = NotifyConfig::from_env()?;
            let server = Arc::new(Server::from_env()?);
            match tls {
                Some((cert, key)) => {
                    http::serve_tls_with_notifications(server, &addr, options, &cert, &key, notify)
                        .await
                }
                None => http::serve_with_notifications(server, &addr, options, notify).await,
            }
        }
        Command::Tools => {
            let tools = match Server::from_env() {
                Ok(server) => {
                    let context = Context::for_stdio();
                    if server.api.is_none()
                        && server.reviewer.is_none()
                        && server.developer.is_none()
                        && !context.fastlane.is_enabled()
                    {
                        eprintln!(
                            "note: no credentials are configured; these tools are listed but cannot reach Apple"
                        );
                    }
                    // The stdio server's own list, so both show the same tools.
                    server.tools_in(&context)
                }
                Err(error) => tools_without_api(error)?,
            };
            println!("{}", serde_json::to_string_pretty(&tools)?);
            Ok(())
        }
        Command::Validate => {
            let s = Server::from_env_stdio()?;
            if s.api.is_none()
                && s.reviewer.is_none()
                && s.developer.is_none()
                && !Context::for_stdio().fastlane.is_enabled()
            {
                bail!(
                    "configure public API credentials, reviewer session, Developer tools or Fastlane match"
                )
            };
            println!("configuration valid (live authentication not tested)");
            Ok(())
        }
        Command::Version => {
            println!("asc-mcp {} (Rust)", asc_mcp::protocol::version());
            Ok(())
        }
        Command::ReviewerCheck(args) => reviewer_cli::check(args).await,
        Command::ReviewerReconcile(args) => reviewer_cli::reconcile(args).await,
        Command::ReviewerRenew => {
            println!("{}", asc_mcp::renewal::run_once().await?);
            Ok(())
        }
        Command::DeveloperLogin { apple_id, team_id } => {
            let path = asc_mcp::apple_login::developer_login(&apple_id, &team_id).await?;
            println!("Developer session saved privately to {}", path.display());
            Ok(())
        }
        Command::ReviewerLogin {
            apple_id,
            fresh,
            accept_provider_change,
        } => {
            use std::io::{IsTerminal, Write};
            if !std::io::stdin().is_terminal() {
                bail!(
                    "reviewer-login requires an interactive terminal; scheduled checks never request passwords or 2FA"
                )
            }
            let email =
                if let Some(email) = asc_mcp::apple_login::resolve_account(apple_id.as_deref())? {
                    email
                } else {
                    print!("Apple ID: ");
                    std::io::stdout().flush()?;
                    let mut value = String::new();
                    std::io::stdin().read_line(&mut value)?;
                    value.trim().to_owned()
                };
            let path =
                asc_mcp::renewal::interactive_login(&email, fresh, accept_provider_change).await?;
            println!("Session saved privately to {}", path.display());
            Ok(())
        }
        Command::ReviewerImportSession { source } => {
            let path = reviewer::import_session(&source)?;
            println!("Session imported privately to {}", path.display());
            Ok(())
        }
        Command::StageFile { id, size, name } => {
            let input = std::io::stdin().lock();
            stage::put(stage::ROOT.as_ref(), &id, size, &name, input)
        }
        Command::UnstageFile { id } => stage::remove(stage::ROOT.as_ref(), &id),
    }
}
/// Listing stays possible while the API key settings are incomplete. Any other
/// configuration error, including one in the discovery settings, is returned.
fn tools_without_api(error: anyhow::Error) -> Result<Vec<Value>> {
    let context = Context {
        discovery: Arc::new(discovery::Config::from_env()?),
        fastlane: Arc::new(fastlane::Config::from_env()?),
        ..Context::for_stdio()
    };
    let server = Server {
        api: None,
        reviewer: Reviewer::from_env()?,
        developer: DeveloperPortal::from_env()?,
    };
    if server.developer.is_some() {
        return Err(error);
    }
    eprintln!("note: {error}; the server does not start with these settings");
    Ok(server.tools_in(&context))
}
fn csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
