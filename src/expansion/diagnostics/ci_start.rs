//! `start_ci_build_run` with source selection and resolved-target read-back.
use super::common;
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// Keep the new run ID inside the MCP call deadline if Apple stalls.
const READBACK_DEADLINE: Duration = Duration::from_secs(30);

pub const NAME: &str = "start_ci_build_run";
const TARGETS: [&str; 5] = [
    "git_reference_id",
    "branch",
    "tag",
    "pull_request_id",
    "rebuild_of_build_run_id",
];
const MAX_REFERENCE_PAGES: usize = 10;

pub fn enhance(tool: &mut Value) {
    tool["description"] = json!(
        "Start an Xcode Cloud build run, optionally for a branch, tag, pull request or as a rebuild, \
         and read back the resolved reference and commit. Provide at most one source argument."
    );
    let properties = &mut tool["inputSchema"]["properties"];
    for (name, description) in [
        ("git_reference_id", "scmGitReferences ID to build."),
        ("branch", "Exact branch name in the workflow's repository."),
        ("tag", "Exact tag name in the workflow's repository."),
        ("pull_request_id", "scmPullRequests ID to build."),
        (
            "rebuild_of_build_run_id",
            "Rebuild this run of the same workflow.",
        ),
    ] {
        properties[name] = json!({"type":"string","description":description});
    }
    properties["clean"] = json!({"type":"boolean","description":"Ignore cached derived data."});
}

/// Resolve a branch or tag name to exactly one live reference.
async fn resolve(client: &ApiClient, workflow: &str, name: &str, kind: &str) -> Result<Value> {
    let repository = common::get(
        client,
        &format!("/v1/ciWorkflows/{}/repository", resource_segment(workflow)?),
        &[],
    )
    .await?;
    let repository = repository["data"]["id"]
        .as_str()
        .context("workflow has no readable repository")?;
    let pages = common::pages(
        client,
        &format!(
            "/v1/scmRepositories/{}/gitReferences",
            resource_segment(repository)?
        ),
        MAX_REFERENCE_PAGES,
    )
    .await?;
    let mut found: Vec<Value> = pages
        .data
        .into_iter()
        .filter(|r| {
            let a = &r["attributes"];
            a["kind"] == kind
                && a["isDeleted"] != true
                && (a["name"] == name || a["canonicalName"] == name)
        })
        .collect();
    ensure!(
        found.len() <= 1,
        "{kind} {name} is ambiguous; use git_reference_id (matches: {})",
        found
            .iter()
            .take(10)
            .map(|r| r["id"].as_str().unwrap_or("?"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let Some(reference) = found.pop() else {
        ensure!(
            !pages.more,
            "{kind} {name} was not found in the first {MAX_REFERENCE_PAGES} pages; use git_reference_id"
        );
        bail!("{kind} {name} does not exist in the workflow repository");
    };
    // Only a full canonical name is known to be unique among unread references.
    ensure!(
        !pages.more || reference["attributes"]["canonicalName"] == name,
        "{kind} {name} may be ambiguous because not all references were read; use git_reference_id or the canonical name"
    );
    common::id(&reference, "id").with_context(|| {
        format!("{kind} {name} has no valid reference ID; use git_reference_id")
    })?;
    Ok(reference)
}

fn included<'a>(response: &'a Value, relation: &str) -> Option<&'a Value> {
    let id = &response["data"]["relationships"][relation]["data"]["id"];
    id.as_str()?;
    response["included"]
        .as_array()?
        .iter()
        .find(|r| r["id"] == *id)
}

/// Never fails: the run already exists once this is called.
async fn read_back(client: &ApiClient, run: &str, resolved: &Value) -> Value {
    let read = async {
        let path = format!("/v1/ciBuildRuns/{}", resource_segment(run)?);
        common::get(
            client,
            &path,
            &[("include", "sourceBranchOrTag,pullRequest")],
        )
        .await
    };
    let response = match tokio::time::timeout(READBACK_DEADLINE, read).await {
        Ok(Ok(v)) => v,
        _ => {
            return json!({
                "status":"readback_failed",
                "git_reference":summary(Some(resolved)),
                "commit_sha":null,
                "note":"The run was created. Use get_ci_build_run; do not start it again."
            });
        }
    };
    let attributes = &response["data"]["attributes"];
    let commit = &attributes["sourceCommit"]["commitSha"];
    let reference = included(&response, "sourceBranchOrTag");
    json!({
        "status": if commit.is_string() { "resolved" } else { "commit_pending" },
        "git_reference": summary(reference.or(Some(resolved))),
        "pull_request": included(&response, "pullRequest").map(|p| json!({
            "id":p["id"], "number":p["attributes"]["number"],
            "source_branch":p["attributes"]["sourceBranchName"],
            "destination_branch":p["attributes"]["destinationBranchName"]
        })),
        "commit_sha": commit,
        "start_reason": attributes["startReason"]
    })
}

fn summary(reference: Option<&Value>) -> Value {
    match reference {
        Some(r) if r.is_object() => json!({
            "id":r["id"], "name":r["attributes"]["name"], "kind":r["attributes"]["kind"]
        }),
        _ => Value::Null,
    }
}

pub async fn run(client: &ApiClient, args: &Value) -> Result<Value> {
    let mut allowed = vec!["workflow_id", "clean"];
    allowed.extend(TARGETS);
    common::object(args, &allowed)?;
    let workflow = common::id(args, "workflow_id")?;
    let supplied: Vec<_> = TARGETS
        .iter()
        .filter(|k| args.get(**k).is_some_and(|v| !v.is_null()))
        .collect();
    ensure!(supplied.len() <= 1, "provide at most one build source");
    let clean = match args.get("clean") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => bail!("clean must be a boolean"),
    };
    let mut relationships = json!({"workflow":{"data":{"type":"ciWorkflows","id":workflow}}});
    let mut resolved = Value::Null;
    if let Some(name) = common::optional_str(args, "branch")? {
        resolved = resolve(client, workflow, name, "BRANCH").await?;
    } else if let Some(name) = common::optional_str(args, "tag")? {
        resolved = resolve(client, workflow, name, "TAG").await?;
    }
    let reference = match resolved["id"].as_str() {
        Some(id) => Some(id),
        None if supplied.first() == Some(&&"git_reference_id") => {
            Some(common::id(args, "git_reference_id")?)
        }
        None => None,
    };
    if let Some(id) = reference {
        relationships["sourceBranchOrTag"] = json!({"data":{"type":"scmGitReferences","id":id}});
    }
    if supplied.first() == Some(&&"pull_request_id") {
        let id = common::id(args, "pull_request_id")?;
        relationships["pullRequest"] = json!({"data":{"type":"scmPullRequests","id":id}});
    }
    if supplied.first() == Some(&&"rebuild_of_build_run_id") {
        let previous = common::id(args, "rebuild_of_build_run_id")?;
        let run = common::get(
            client,
            &format!("/v1/ciBuildRuns/{}", resource_segment(previous)?),
            &[("include", "workflow")],
        )
        .await?;
        ensure!(
            run["data"]["relationships"]["workflow"]["data"]["id"] == workflow,
            "rebuild_of_build_run_id does not belong to workflow_id"
        );
        // The rebuild inherits its workflow and source from the previous run.
        relationships = json!({"buildRun":{"data":{"type":"ciBuildRuns","id":previous}}});
    }
    let mut data = json!({"type":"ciBuildRuns","relationships":relationships});
    if let Some(clean) = clean {
        data["attributes"] = json!({"clean":clean});
    }
    let mut response = common::write(
        client,
        "POST",
        "/v1/ciBuildRuns",
        Some(json!({"data":data})),
    )
    .await?;
    let readback = match response["data"]["id"].as_str() {
        Some(id) => read_back(client, id, &resolved).await,
        None => json!({
            "status":"readback_failed",
            "note":"No run ID was returned; inspect list_ci_build_runs before retrying."
        }),
    };
    response["resolved"] = readback;
    Ok(response)
}
