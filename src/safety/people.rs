//! Preview for App Store Connect team invitations.
use super::plan::{self, Plan, list, pick, shown, text};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

/// Argument added by the store domain; see `expansion/store/enhance.rs`.
const VISIBLE: &str = "visible_app_ids";

/// Exact, case-insensitive matches only: Apple's filter may be broader.
fn matching(body: &Value, field: &str, email: &str, attributes: &[&str]) -> Vec<Value> {
    let mut found: Vec<Value> = plan::rows(body)
        .filter(|item| {
            item["attributes"][field]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(email))
        })
        .map(|item| pick(item, attributes))
        .collect();
    found.sort_by_key(|item| item["id"].as_str().unwrap_or_default().to_owned());
    found
}

/// Names of the apps the invitation is limited to.
async fn visible_apps(client: &ApiClient, ids: &[&str]) -> Result<Vec<Value>> {
    let found = list(client, "/v1/apps", &[("filter[id]", &ids.join(","))]).await?;
    ids.iter()
        .map(|id| {
            plan::rows(&found)
                .find(|item| item["id"] == *id)
                .map(|item| pick(item, &["name", "bundleId"]))
                .ok_or_else(|| anyhow!("app {id} in {VISIBLE} was not found; nothing was sent"))
        })
        .collect()
}

pub async fn invite(client: &ApiClient, args: &Value) -> Result<Plan> {
    let email = text(args, "email")?;
    let mut base = args.clone();
    let visible = base.as_object_mut().and_then(|map| map.remove(VISIBLE));
    let mut request = plan::request("create_user_invitation", &base)?;
    let mut apps = Vec::new();
    if let Some(visible) = &visible {
        let ids: Vec<&str> = visible
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids.is_empty()
            || ids.len() > 200
            || visible.as_array().map(Vec::len) != Some(ids.len())
            || ids.iter().any(|id| {
                id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            bail!("{VISIBLE} must list 1 to 200 app IDs");
        }
        if args["all_apps_visible"] == true {
            bail!("all_apps_visible=true conflicts with {VISIBLE}");
        }
        apps = visible_apps(client, &ids).await?;
        let data = &mut request
            .body
            .as_mut()
            .ok_or_else(|| anyhow!("invitation request has no body"))?["data"];
        let links: Vec<_> = ids
            .iter()
            .map(|id| json!({"type": "apps", "id": id}))
            .collect();
        data["relationships"]["visibleApps"] = json!({"data": links});
        data["attributes"]["allAppsVisible"] = json!(false);
    }
    let users = list(client, "/v1/users", &[("filter[username]", email)]).await?;
    let users = matching(&users, "username", email, &["roles", "allAppsVisible"]);
    let pending = list(client, "/v1/userInvitations", &[("filter[email]", email)]).await?;
    let pending = matching(
        &pending,
        "email",
        email,
        &["roles", "allAppsVisible", "expirationDate"],
    );
    let access = request.body.as_ref().map_or(Value::Null, |body| {
        body["data"]["attributes"]["allAppsVisible"].clone()
    });
    let mut warnings = Vec::new();
    if !users.is_empty() {
        warnings.push(
            "This person is already a team member; use update_user to change access.".to_owned(),
        );
    }
    if !pending.is_empty() {
        warnings.push("An invitation to this email is already pending.".to_owned());
    }
    if args["roles"]
        .as_array()
        .is_some_and(|roles| roles.iter().any(|role| role == "ADMIN"))
    {
        warnings.push("The ADMIN role gives wide control over the account.".to_owned());
    }
    if access == true {
        warnings.push("The person will see all apps, now and in future.".to_owned());
    } else if access.is_null() {
        warnings.push(format!("all_apps_visible=false is not part of the request, so Apple's default applies. Use {VISIBLE} to limit access."));
    }
    let mut target = json!({"email": email});
    if visible.is_some() {
        target["visible_apps"] = json!(apps);
    }
    Ok(Plan {
        target,
        current: json!({"existing_users": users, "pending_invitations": pending}),
        change: json!({"action": "email this person an invitation to the App Store Connect team", "roles": args["roles"], "all_apps_visible": access}),
        requests: vec![shown(&request)],
        warnings,
        bound: Value::Null,
    })
}
