//! Bounded GET probes that tell a bad key, a missing role or agreement and a
//! network failure apart. Response bodies of successful probes are never read,
//! and nothing credential-derived is returned.
use super::{ApiClient, KeyType, error_from_response};
use crate::api_error::ApiError;
use reqwest::header::{ACCEPT, USER_AGENT};
use serde_json::{Value, json};
use std::time::Duration;

/// Per-probe limit; all probes together stay far below the dispatch timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionCheck {
    Apps,
    Users,
    Provisioning,
}
impl ConnectionCheck {
    pub const ALL: [Self; 3] = [Self::Apps, Self::Users, Self::Provisioning];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apps => "apps",
            Self::Users => "users",
            Self::Provisioning => "provisioning",
        }
    }
    /// Fixed endpoint and minimal query; callers cannot supply either.
    fn request(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Apps => ("/v1/apps", "fields[apps]", "bundleId"),
            Self::Users => ("/v1/users", "fields[users]", "roles"),
            Self::Provisioning => ("/v1/bundleIds", "fields[bundleIds]", "platform"),
        }
    }
}

enum Failure {
    Signing,
    Timeout,
    Network,
    Http(ApiError),
}

impl ApiClient {
    async fn probe(&self, check: ConnectionCheck, timeout: Duration) -> Result<u16, Failure> {
        let (path, field, value) = check.request();
        let token = self.token().map_err(|_| Failure::Signing)?;
        let url = self.origin.join(path).map_err(|_| Failure::Network)?;
        let response = self
            .http
            .get(url)
            .bearer_auth(&token)
            .header(ACCEPT, "application/json")
            .header(
                USER_AGENT,
                concat!("asc-mcp-rust/", env!("CARGO_PKG_VERSION")),
            )
            .query(&[("limit", "1"), (field, value)])
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Failure::Timeout
                } else {
                    Failure::Network
                }
            })?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(status);
        }
        let mut secrets = self.identifiers();
        secrets.push(token);
        Err(Failure::Http(
            error_from_response(response, status, &secrets).await,
        ))
    }

    /// Run the baseline `apps` probe plus the requested ones, one GET each.
    pub async fn connection_status(&self, checks: &[ConnectionCheck]) -> Value {
        self.connection_status_within(checks, PROBE_TIMEOUT).await
    }

    pub(super) async fn connection_status_within(
        &self,
        checks: &[ConnectionCheck],
        timeout: Duration,
    ) -> Value {
        let individual = self.key_type() == Some(KeyType::Individual);
        let mut probes = Vec::new();
        let mut overall = None;
        let mut stop = false;
        for check in ConnectionCheck::ALL {
            if check != ConnectionCheck::Apps && !checks.contains(&check) {
                continue;
            }
            let mut entry = if check == ConnectionCheck::Provisioning && individual {
                outcome(
                    "unsupported_for_key_type",
                    "Apple does not allow Individual keys on provisioning endpoints; use a Team key for them.",
                )
            } else if stop {
                outcome("skipped", "Fix the earlier probe failure first.")
            } else {
                match self.probe(check, timeout).await {
                    Ok(status) => {
                        let mut entry = outcome("ok", "No action needed.");
                        entry["http_status"] = json!(status);
                        entry
                    }
                    Err(failure) => {
                        // A refused resource says nothing about the others; a
                        // rejected key or unreachable host does.
                        stop = !matches!(&failure, Failure::Http(e) if e.status == 403);
                        describe(&failure)
                    }
                }
            };
            entry["check"] = json!(check.as_str());
            entry["endpoint"] = json!(format!("GET {}", check.request().0));
            if check == ConnectionCheck::Apps {
                overall = Some((entry["status"].clone(), entry["next_step"].clone()));
            }
            probes.push(entry);
        }
        let (status, next_step) = overall.unwrap_or_default();
        let mut notes = vec![
            "Sales and Finance (needs a vendor number) and the notary service were not probed.",
        ];
        if individual {
            notes.push(
                "Apple does not allow Individual keys on provisioning, Sales and Finance, or notarytool.",
            );
        }
        json!({
            "status": status,
            "next_step": next_step,
            "profile": self.profile_name(),
            "key_type": self.key_type().map(KeyType::as_str),
            "probes": probes,
            "notes": notes,
        })
    }
}

fn outcome(status: &str, next_step: &str) -> Value {
    json!({"status": status, "next_step": next_step})
}

fn describe(failure: &Failure) -> Value {
    let error = match failure {
        Failure::Signing => {
            return outcome(
                "invalid_private_key",
                "The private key could not sign an ES256 token; configure the .p8 downloaded from App Store Connect and restart.",
            );
        }
        Failure::Timeout => {
            return outcome(
                "timeout",
                "No response in time; check connectivity and Apple system status, then retry. Credentials were not evaluated.",
            );
        }
        Failure::Network => {
            return outcome(
                "network_error",
                "Check DNS, proxy, firewall and TLS access to api.appstoreconnect.apple.com. Credentials were not evaluated.",
            );
        }
        Failure::Http(error) => error,
    };
    // Heuristic: Apple's agreement failures name the agreement in the code.
    let agreement = error.errors.iter().any(|e| {
        e.code
            .as_deref()
            .is_some_and(|code| code.to_ascii_uppercase().contains("AGREEMENT"))
    });
    let mut entry = match error.status {
        401 => outcome(
            "authentication_failed",
            "Check that the key ID, key type, issuer ID (Team keys only) and .p8 belong together, the key is not revoked and the system clock is correct.",
        ),
        403 if agreement => outcome(
            "agreement_required",
            "The Account Holder must accept the pending agreement in App Store Connect; retrying will not help.",
        ),
        403 => outcome(
            "forbidden",
            "The key is not permitted to do this; check its role in Users and Access and any pending agreements.",
        ),
        429 => outcome("rate_limited", "Wait before retrying."),
        500..=599 => outcome(
            "apple_server_error",
            "Retry later and check Apple system status.",
        ),
        _ => outcome(
            "unexpected_status",
            "Inspect the HTTP status and Apple errors.",
        ),
    };
    entry["http_status"] = json!(error.status);
    if !error.errors.is_empty() {
        entry["errors"] = error.to_json()["errors"].clone();
    }
    entry
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
