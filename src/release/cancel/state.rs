use crate::release::state;
use serde::{Deserialize, Serialize};

pub type Receipt = state::Receipt<Target, Outcome>;
pub type Store = state::Store<Target>;

/// Everything a confirmation token is bound to.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub app_id: String,
    pub version_id: String,
    pub expected_version_string: String,
    pub expected_build_id: String,
    pub submission_id: String,
    pub platform: String,
}

impl Target {
    /// Compares the part of the target that the caller names.
    pub fn matches(&self, expected: &state::Target) -> bool {
        self.app_id == expected.app_id
            && self.version_id == expected.version_id
            && self.expected_version_string == expected.expected_version_string
            && self.expected_build_id == expected.expected_build_id
    }
}

impl state::Subject for Target {
    const CODE: &'static str = "cancel_release";
    const PER_BUILD: bool = true;
    type Outcome = Outcome;
    fn version_id(&self) -> &str {
        &self.version_id
    }
    fn build_id(&self) -> &str {
        &self.expected_build_id
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub status: String,
    pub reason: Option<String>,
}
