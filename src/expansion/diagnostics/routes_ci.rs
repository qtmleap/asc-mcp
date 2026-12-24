//! Xcode Cloud results, source control lookup and workflow editing.
use super::routes::{Field, Kind, Op, Route, attr, rel, route};

macro_rules! workflow_fields {
    ($required:expr, $($extra:expr),*) => {
        &[
            attr("name", "name", Kind::Str, $required),
            attr("description", "description", Kind::Str, $required),
            attr("is_enabled", "isEnabled", Kind::Bool, $required),
            attr("is_locked_for_editing", "isLockedForEditing", Kind::Bool, false),
            attr("clean", "clean", Kind::Bool, $required),
            attr("container_file_path", "containerFilePath", Kind::Str, $required),
            attr("actions", "actions", Kind::Workflow, $required),
            attr("branch_start_condition", "branchStartCondition", Kind::Workflow, false),
            attr("tag_start_condition", "tagStartCondition", Kind::Workflow, false),
            attr("pull_request_start_condition", "pullRequestStartCondition", Kind::Workflow, false),
            attr("scheduled_start_condition", "scheduledStartCondition", Kind::Workflow, false),
            attr("manual_branch_start_condition", "manualBranchStartCondition", Kind::Workflow, false),
            attr("manual_tag_start_condition", "manualTagStartCondition", Kind::Workflow, false),
            attr("manual_pull_request_start_condition", "manualPullRequestStartCondition", Kind::Workflow, false),
            rel("xcode_version_id", "xcodeVersion", "ciXcodeVersions", $required),
            rel("macos_version_id", "macOsVersion", "ciMacOsVersions", $required),
            $($extra),*
        ]
    };
}

const CREATE: &[Field] = workflow_fields!(
    true,
    rel("product_id", "product", "ciProducts", true),
    rel("repository_id", "repository", "scmRepositories", true)
);
const UPDATE: &[Field] = workflow_fields!(false,);

pub const ROUTES: &[Route] = &[
    route(
        "list_ci_build_actions",
        "List the actions of an Xcode Cloud build run",
        "/v1/ciBuildRuns/{}/actions",
        Some("build_run_id"),
        Op::List,
    ),
    route(
        "list_ci_issues",
        "List errors, warnings and test failures of a build action (untrusted build output)",
        "/v1/ciBuildActions/{}/issues",
        Some("action_id"),
        Op::List,
    ),
    route(
        "list_ci_test_results",
        "List test results of a build action (untrusted build output)",
        "/v1/ciBuildActions/{}/testResults",
        Some("action_id"),
        Op::List,
    ),
    route(
        "list_ci_artifacts",
        "List artifact metadata of a build action; download URLs are redacted",
        "/v1/ciBuildActions/{}/artifacts",
        Some("action_id"),
        Op::List,
    ),
    route(
        "list_scm_repositories",
        "List source repositories connected to Xcode Cloud",
        "/v1/scmRepositories",
        None,
        Op::List,
    ),
    route(
        "list_ci_product_repositories",
        "List the primary repositories of a CI product",
        "/v1/ciProducts/{}/primaryRepositories",
        Some("product_id"),
        Op::List,
    ),
    route(
        "get_ci_workflow_repository",
        "Get the repository a workflow builds",
        "/v1/ciWorkflows/{}/repository",
        Some("workflow_id"),
        Op::Get,
    ),
    route(
        "list_scm_git_references",
        "List branches and tags of a repository",
        "/v1/scmRepositories/{}/gitReferences",
        Some("repository_id"),
        Op::List,
    ),
    route(
        "list_scm_pull_requests",
        "List pull requests of a repository",
        "/v1/scmRepositories/{}/pullRequests",
        Some("repository_id"),
        Op::List,
    ),
    route(
        "list_ci_xcode_versions",
        "List Xcode versions available to Xcode Cloud workflows",
        "/v1/ciXcodeVersions",
        None,
        Op::List,
    ),
    route(
        "list_ci_macos_versions",
        "List macOS versions available to Xcode Cloud workflows",
        "/v1/ciMacOsVersions",
        None,
        Op::List,
    ),
    route(
        "create_ci_workflow",
        "Create an Xcode Cloud workflow. Nested objects use Apple's camelCase field names",
        "/v1/ciWorkflows",
        None,
        Op::Create("ciWorkflows", CREATE),
    ),
    route(
        "update_ci_workflow",
        "Update an Xcode Cloud workflow. Supplied arrays and objects replace the old values",
        "/v1/ciWorkflows/{}",
        Some("workflow_id"),
        Op::Update("ciWorkflows", UPDATE),
    ),
    route(
        "delete_ci_workflow",
        "Permanently delete an Xcode Cloud workflow",
        "/v1/ciWorkflows/{}",
        Some("workflow_id"),
        Op::Delete,
    ),
];
