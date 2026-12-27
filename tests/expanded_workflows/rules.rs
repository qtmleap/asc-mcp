//! Account state rules that make the order of a workflow matter. They model the
//! preconditions App Store Connect enforces, not its exact error wording.
use crate::{
    apple::{Reply, Shared, conflict},
    state::{Key, State, key},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const CHUNK: usize = 7;

/// Reserved asset uploads: declared size and the chunks received so far.
#[derive(Default)]
pub struct Uploads(BTreeMap<String, (usize, BTreeMap<usize, Vec<u8>>)>);

impl Uploads {
    fn reserve(&mut self, origin: &str, id: &str, size: usize) -> Value {
        self.0.insert(id.into(), (size, BTreeMap::new()));
        (0..size)
            .step_by(CHUNK)
            .map(|offset| {
                json!({"method":"PUT","url":format!("{origin}/chunk/{id}/{offset}"),"offset":offset,
                    "length":CHUNK.min(size - offset),
                    "requestHeaders":[{"name":"Content-Type","value":"video/mp4"}]})
            })
            .collect()
    }
    pub fn receive(&mut self, path: &str, body: &[u8]) -> u16 {
        let mut parts = path.trim_start_matches("/chunk/").split('/');
        let (Some(id), Some(Ok(offset))) = (parts.next(), parts.next().map(str::parse)) else {
            return 404;
        };
        let Some((size, chunks)) = self.0.get_mut(id) else {
            return 404;
        };
        if offset >= *size
            || body.len() != CHUNK.min(*size - offset)
            || chunks.contains_key(&offset)
        {
            return 400;
        }
        chunks.insert(offset, body.to_vec());
        200
    }
    fn is_complete(&self, id: &str, checksum: &str) -> bool {
        self.0.get(id).is_some_and(|(size, chunks)| {
            let whole: Vec<u8> = chunks.values().flatten().copied().collect();
            whole.len() == *size && format!("{:x}", md5::compute(&whole)) == checksum
        })
    }
}

fn target<'a>(links: &'a [(String, Key)], rel: &str) -> Option<&'a Key> {
    links.iter().find(|(r, _)| r == rel).map(|(_, k)| k)
}

fn compliant(state: &State, build: &Key) -> bool {
    state.attr(build, "usesNonExemptEncryption") == false
        || state
            .linked(build, "appEncryptionDeclaration")
            .iter()
            .any(|d| state.attr(d, "appEncryptionDeclarationState") == "APPROVED")
}

/// Why this version cannot be submitted yet, if anything.
fn submission_blocker(state: &State, version: &Key) -> Option<&'static str> {
    let Some(build) = state.linked(version, "build").into_iter().next() else {
        return Some("a build must be selected");
    };
    if state.attr(&build, "processingState") != "VALID" || state.attr(&build, "expired") == true {
        return Some("the selected build is not usable");
    }
    if !compliant(state, &build) {
        return Some("export compliance is missing");
    }
    if state.attr(version, "releaseType") == "SCHEDULED"
        && state.attr(version, "earliestReleaseDate").is_null()
    {
        return Some("a scheduled release needs earliestReleaseDate");
    }
    let locales = state.linked(version, "appStoreVersionLocalizations");
    if locales.is_empty() {
        return Some("a localization is required");
    }
    let previews = locales
        .iter()
        .flat_map(|l| state.linked(l, "appPreviewSets"))
        .flat_map(|s| state.linked(&s, "appPreviews"));
    for preview in previews {
        if state.attr(&preview, "assetDeliveryState")["state"] != "COMPLETE" {
            return Some("a preview is still awaiting upload");
        }
    }
    None
}

/// Returns the attributes of the resource to store, or Apple's refusal.
pub fn before_create(
    shared: &mut Shared,
    origin: &str,
    at: &Key,
    data: &Value,
    links: &[(String, Key)],
) -> Result<Value, Reply> {
    let state = &shared.state;
    let mut attributes = match &data["attributes"] {
        Value::Null => json!({}),
        given => given.clone(),
    };
    let refuse = |detail: &str| Err(conflict("STATE_ERROR", detail));
    match at.0.as_str() {
        "appStoreVersions" => {
            attributes["appVersionState"] = json!("PREPARE_FOR_SUBMISSION");
            attributes["appStoreState"] = json!("PREPARE_FOR_SUBMISSION");
        }
        "appPreviews" => {
            let size = attributes["fileSize"].as_u64().unwrap_or(0) as usize;
            attributes["uploadOperations"] = shared.uploads.reserve(origin, &at.1, size);
            attributes["assetDeliveryState"] = json!({"state":"AWAITING_UPLOAD"});
        }
        "appEncryptionDeclarations" => {
            attributes["appEncryptionDeclarationState"] = json!("IN_REVIEW");
        }
        "buildUploads" => attributes["state"] = processing("AWAITING_UPLOAD"),
        "buildUploadFiles" => {
            let size = attributes["fileSize"].as_u64().unwrap_or(0) as usize;
            attributes["uploadOperations"] = shared.uploads.reserve(origin, &at.1, size);
            attributes["assetDeliveryState"] = json!({"state":"AWAITING_UPLOAD"});
        }
        "reviewSubmissions" => attributes["state"] = json!("READY_FOR_REVIEW"),
        "reviewSubmissionItems" => {
            if let Some(version) = target(links, "appStoreVersion")
                && let Some(reason) = submission_blocker(state, version)
            {
                return refuse(reason);
            }
            attributes["state"] = json!("READY_FOR_REVIEW");
        }
        "betaGroups" => {
            let internal = attributes["isInternalGroup"] == true;
            if internal && attributes["publicLinkEnabled"] == true {
                return refuse("internal groups have no public link");
            }
            attributes["isInternalGroup"] = json!(internal);
        }
        "betaTesters" => {
            let email = attributes["email"].as_str().unwrap_or_default();
            if state
                .all("betaTesters")
                .iter()
                .any(|t| state.matches(t, "email", &[email]))
            {
                return refuse("tester already exists");
            }
            attributes["state"] = json!("INVITED");
        }
        "betaAppReviewSubmissions" => {
            let build = target(links, "build").expect("schema requires a build");
            let app = &state.linked(build, "app")[0];
            let detail = &state.linked(app, "betaAppReviewDetail")[0];
            if !compliant(state, build) {
                return refuse("export compliance is missing");
            }
            if state.attr(detail, "contactEmail").is_null() {
                return refuse("beta review contact is missing");
            }
            if state.linked(build, "betaBuildLocalizations").is_empty() {
                return refuse("what to test is missing");
            }
            if !state.linked(build, "betaAppReviewSubmission").is_empty() {
                return refuse("already submitted");
            }
            attributes["betaReviewState"] = json!("WAITING_FOR_REVIEW");
        }
        "betaTesterInvitations" => {
            let tester = target(links, "betaTester").expect("the tool names a tester");
            let app = target(links, "app").expect("schema requires an app");
            if !state.linked(tester, "apps").contains(app) {
                return refuse("the tester does not test this app");
            }
        }
        "buildBetaNotifications" => {
            let build = target(links, "build").expect("schema requires a build");
            let detail = &state.linked(build, "buildBetaDetail")[0];
            let approved = ["BETA_APPROVED", "READY_FOR_BETA_TESTING"];
            let current = state.attr(detail, "externalBuildState");
            if !approved.contains(&current.as_str().unwrap_or_default()) {
                return refuse("the build is not ready to notify");
            }
        }
        _ => {}
    }
    Ok(attributes)
}

pub fn after_create(state: &mut State, at: &Key) {
    let external = match at.0.as_str() {
        "betaAppReviewSubmissions" => "WAITING_FOR_BETA_REVIEW",
        "buildBetaNotifications" => "IN_BETA_TESTING",
        _ => return,
    };
    let build = state.linked(at, "build")[0].clone();
    set_external_state(state, &build, external);
}

pub fn set_external_state(state: &mut State, build: &Key, external: &str) {
    let detail = state.linked(build, "buildBetaDetail")[0].clone();
    state.merge(&detail, &json!({"externalBuildState":external}));
}

/// Apple approving the beta review, which no tool can do.
pub fn approve_beta(state: &mut State, build: &Key) {
    let submission = state.linked(build, "betaAppReviewSubmission")[0].clone();
    state.merge(&submission, &json!({"betaReviewState":"APPROVED"}));
    set_external_state(state, build, "BETA_APPROVED");
}

pub fn update(shared: &mut Shared, at: &Key, attributes: &Value) -> Result<(), Reply> {
    let refuse = |detail: &str| Err(conflict("STATE_ERROR", detail));
    let mut change = attributes.clone();
    match at.0.as_str() {
        "builds" => {
            let current = shared.state.attr(at, "usesNonExemptEncryption");
            let wanted = &attributes["usesNonExemptEncryption"];
            if !current.is_null() && !wanted.is_null() && current != *wanted {
                return refuse("export compliance was already answered");
            }
            if shared.state.attr(at, "expired") == true && attributes["expired"] == false {
                return refuse("an expired build cannot be restored");
            }
            if attributes["expired"] == true {
                set_external_state(&mut shared.state, at, "EXPIRED");
            } else if *wanted == false {
                set_external_state(&mut shared.state, at, "READY_FOR_BETA_SUBMISSION");
            }
        }
        "buildUploadFiles" if attributes["uploaded"] == true => {
            let sums = &attributes["sourceFileChecksums"];
            let hash = sums["file"]["hash"].as_str().unwrap_or("");
            if !shared.uploads.is_complete(&at.1, hash) {
                return refuse("binary is incomplete or its checksum differs");
            }
            let upload = shared.state.linked(at, "buildUpload")[0].clone();
            let state = json!({"state":processing("PROCESSING")});
            shared.state.merge(&upload, &state);
            change = json!({"sourceFileChecksums":sums,"uploadOperations":[],
                "assetDeliveryState":{"state":"UPLOAD_COMPLETE"}});
        }
        "reviewSubmissionItems" => {
            if attributes["removed"] == true {
                for submission in shared.state.linked(at, "reviewSubmission") {
                    shared.state.unlink(at, "reviewSubmission", &submission);
                }
                change = json!({"state":"REMOVED"});
            } else {
                change = json!({"state":"READY_FOR_REVIEW"});
            }
        }
        "appPreviews" if attributes["uploaded"] == true => {
            let checksum = attributes["sourceFileChecksum"].as_str().unwrap_or("");
            if !shared.uploads.is_complete(&at.1, checksum) {
                return refuse("asset is incomplete or its checksum differs");
            }
            change = json!({"sourceFileChecksum":checksum,"uploadOperations":[],
                "assetDeliveryState":{"state":"COMPLETE"}});
        }
        "reviewSubmissions" if attributes["submitted"] == true => {
            let items = shared.state.linked(at, "items");
            if items.is_empty() || shared.state.attr(at, "state") != "READY_FOR_REVIEW" {
                return refuse("nothing to submit");
            }
            for item in items {
                let version = shared.state.linked(&item, "appStoreVersion")[0].clone();
                if let Some(reason) = submission_blocker(&shared.state, &version) {
                    return refuse(reason);
                }
                let waiting = json!({"appVersionState":"WAITING_FOR_REVIEW","appStoreState":"WAITING_FOR_REVIEW"});
                shared.state.merge(&version, &waiting);
            }
            change = json!({"state":"WAITING_FOR_REVIEW","submittedDate":"2026-12-24T09:00:00Z"});
        }
        _ => {}
    }
    shared.state.merge(at, &change);
    Ok(())
}

pub fn relate(
    state: &State,
    method: &str,
    at: &Key,
    rel: &str,
    targets: &[Key],
) -> Result<(), Reply> {
    if method == "DELETE" {
        let current = state.linked(at, rel);
        if targets.iter().any(|t| !current.contains(t)) {
            return Err(conflict("STATE_ERROR", "not a member"));
        }
    }
    if at.0 == "betaGroups" && rel == "builds" && method == "POST" {
        for build in targets {
            if state.attr(build, "expired") == true || !compliant(state, build) {
                return Err(conflict("STATE_ERROR", "the build cannot be tested yet"));
            }
        }
    }
    Ok(())
}

/// Everyone in a group of an app is a tester of that app.
pub fn adopt_testers(state: &mut State) {
    for group in state.all("betaGroups") {
        for app in state.linked(&group, "app") {
            for tester in state.linked(&group, "betaTesters") {
                state.link(&tester, "apps", &app);
            }
        }
    }
}

fn processing(state: &str) -> Value {
    json!({"state":state,"errors":[],"warnings":[],"infos":[]})
}

fn add(state: &mut State, kind: &str, attributes: Value) -> Key {
    let at = key(kind, &state.next_id());
    state.put(&at, attributes);
    at
}

/// An app that exists in App Store Connect, before any build or release work.
pub fn seed_app(state: &mut State) -> Key {
    let app = key("apps", "1000000001");
    state.put(
        &app,
        json!({"name":"Demo","bundleId":"com.example.demo","sku":"DEMO","primaryLocale":"en-US",
            "contentRightsDeclaration":"DOES_NOT_USE_THIRD_PARTY_CONTENT"}),
    );
    let review = add(
        state,
        "betaAppReviewDetails",
        json!({"demoAccountRequired":false}),
    );
    state.link(&review, "app", &app);
    app
}

/// Apple turning an uploaded binary into a build that is still processing.
pub fn register_build(state: &mut State, app: &Key, version: &str, number: &str) -> Key {
    let build = add(
        state,
        "builds",
        json!({"version":number,"uploadedDate":"2026-12-24T08:00:00Z",
            "expirationDate":"2027-03-24T08:00:00Z","expired":false,"minOsVersion":"17.0",
            "processingState":"PROCESSING","buildAudienceType":"APP_STORE_ELIGIBLE"}),
    );
    let beta = add(
        state,
        "buildBetaDetails",
        json!({"autoNotifyEnabled":false,"internalBuildState":"PROCESSING",
            "externalBuildState":"PROCESSING"}),
    );
    let train = add(
        state,
        "preReleaseVersions",
        json!({"version":version,"platform":"IOS"}),
    );
    state.link(&build, "app", app);
    state.link(&build, "preReleaseVersion", &train);
    state.link(&beta, "build", &build);
    build
}

/// Apple finishing processing. Export compliance is still unanswered.
pub fn finish_processing(state: &mut State, build: &Key) {
    state.merge(build, &json!({"processingState":"VALID"}));
    for upload in state.all("buildUploads") {
        state.link(&upload, "build", build);
        state.merge(&upload, &json!({"state":processing("COMPLETE")}));
    }
    set_external_state(state, build, "MISSING_EXPORT_COMPLIANCE");
}
