//! Previews for TestFlight notifications and tester invitations.
use super::plan::{self, Plan, included, linked, list, pick, resource, shown, text};
use crate::client::ApiClient;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Everyone the notification can reach.
struct Recipients {
    /// Groups with their name and tester count, for display.
    groups: Vec<Value>,
    individual_count: usize,
    unique_count: usize,
    /// Complete sorted tester IDs per group. Bound to the token, never shown.
    bound: Value,
}

async fn recipients(client: &ApiClient, build_id: &str, app_id: &str) -> Result<Recipients> {
    let assigned = list(client, "/v1/betaGroups", &[("filter[builds]", build_id)]).await?;
    // Internal groups can have access to every build without being assigned.
    let internal = list(
        client,
        "/v1/betaGroups",
        &[("filter[app]", app_id), ("filter[isInternalGroup]", "true")],
    )
    .await?;
    let mut by_id = BTreeMap::new();
    for group in plan::rows(&assigned).chain(
        plan::rows(&internal).filter(|group| group["attributes"]["hasAccessToAllBuilds"] == true),
    ) {
        let id = group["id"]
            .as_str()
            .ok_or_else(|| anyhow!("App Store Connect returned a group without an ID"))?;
        by_id.insert(
            id,
            pick(group, &["name", "isInternalGroup", "hasAccessToAllBuilds"]),
        );
    }
    let mut paths = vec![plan::path(
        "v1/builds",
        build_id,
        "/relationships/individualTesters",
    )?];
    for id in by_id.keys() {
        paths.push(plan::path(
            "v1/betaGroups",
            id,
            "/relationships/betaTesters",
        )?);
    }
    let lists = plan::all_linkages(client, &paths).await?;
    let unique: BTreeSet<&String> = lists.iter().flatten().collect();
    let bound = json!({
        "individual": lists[0],
        "groups": by_id.keys().zip(&lists[1..]).collect::<Vec<_>>(),
    });
    let groups = by_id
        .into_values()
        .zip(&lists[1..])
        .map(|(mut group, testers)| {
            group["tester_count"] = json!(testers.len());
            group
        })
        .collect();
    Ok(Recipients {
        groups,
        individual_count: lists[0].len(),
        unique_count: unique.len(),
        bound,
    })
}

pub async fn notify(client: &ApiClient, args: &Value) -> Result<Plan> {
    let id = text(args, "build_id")?;
    let request = plan::request("create_beta_build_notification", args)?;
    let body = resource(
        client,
        "v1",
        "builds",
        id,
        &[("include", "app,preReleaseVersion,buildBetaDetail")],
    )
    .await?;
    let build = &body["data"];
    let detail = pick(
        included(&body, build, "buildBetaDetail"),
        &[
            "internalBuildState",
            "externalBuildState",
            "autoNotifyEnabled",
        ],
    );
    let app_id = linked(build, "app")
        .ok_or_else(|| anyhow!("the build's app could not be resolved; nothing was sent"))?;
    let recipients = recipients(client, id, app_id).await?;
    let mut warnings = Vec::new();
    if recipients.unique_count == 0 {
        warnings.push("The build has no testers, directly or through a group.".to_owned());
    }
    if build["attributes"]["expired"] == true {
        warnings.push("The build has expired.".to_owned());
    }
    if !["internalBuildState", "externalBuildState"]
        .iter()
        .any(|key| detail[*key] == "IN_BETA_TESTING")
    {
        warnings.push(
            "The build is not in beta testing; Apple may reject the notification.".to_owned(),
        );
    }
    Ok(Plan {
        target: json!({
            "app": pick(included(&body, build, "app"), &["name", "bundleId"]),
            "build": pick(build, &["version", "uploadedDate"]),
            "version": pick(included(&body, build, "preReleaseVersion"), &["version", "platform"]),
        }),
        current: json!({
            "build": pick(build, &["processingState", "expired"]),
            "beta_detail": detail,
            "beta_group_count": recipients.groups.len(),
            "beta_groups": recipients.groups,
            "individual_tester_count": recipients.individual_count,
            "unique_tester_count": recipients.unique_count,
        }),
        change: json!({"action": "notify every eligible tester of this build now"}),
        requests: vec![shown(&request)],
        warnings,
        bound: recipients.bound,
    })
}

pub async fn invite(client: &ApiClient, args: &Value) -> Result<Plan> {
    let email = text(args, "email")?;
    let request = plan::request("invite_beta_tester", args)?;
    let mut groups = Vec::new();
    let ids: Vec<&str> = args["beta_group_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let found = plan::resources(client, "v1", "betaGroups", &ids, &[("include", "app")]).await?;
    for body in &found {
        let mut group = pick(&body["data"], &["name", "isInternalGroup"]);
        group["app"] = pick(included(body, &body["data"], "app"), &["name", "bundleId"]);
        if group["app"].get("id").is_none() {
            group["app"]["id"] = json!(linked(&body["data"], "app"));
        }
        groups.push(group);
    }
    let found = list(client, "/v1/betaTesters", &[("filter[email]", email)]).await?;
    let mut testers: Vec<Value> = plan::rows(&found)
        .filter(|item| {
            item["attributes"]["email"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(email))
        })
        .map(|item| pick(item, &["state", "inviteType"]))
        .collect();
    testers.sort_by_key(|item| item["id"].as_str().unwrap_or_default().to_owned());
    let mut warnings = Vec::new();
    if groups.is_empty() {
        warnings.push(
            "No beta group is given, so the tester gets no builds from this request.".to_owned(),
        );
    }
    if !testers.is_empty() {
        warnings.push("A tester with this email already exists. To add an existing tester to a group, use add_tester_to_group.".to_owned());
    }
    Ok(Plan {
        target: json!({"email": email, "beta_groups": groups}),
        current: json!({"existing_testers": testers}),
        change: json!({"action": "create this beta tester; Apple may email them an invitation", "beta_group_count": groups.len()}),
        requests: vec![shown(&request)],
        warnings,
        bound: Value::Null,
    })
}
