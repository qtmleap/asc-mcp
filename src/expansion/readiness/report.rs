//! Check accumulation and report assembly.
use serde_json::{Value, json};

#[derive(Debug)]
pub struct Check {
    id: &'static str,
    fix: &'static [&'static str],
    failures: Vec<String>,
    unknowns: Vec<String>,
    notes: Vec<String>,
}
impl Check {
    pub fn new(id: &'static str, fix: &'static [&'static str]) -> Self {
        Self {
            id,
            fix,
            failures: Vec::new(),
            unknowns: Vec::new(),
            notes: Vec::new(),
        }
    }
    pub fn fail(&mut self, message: impl Into<String>) {
        self.failures.push(message.into());
    }
    pub fn unknown(&mut self, message: impl Into<String>) {
        self.unknowns.push(message.into());
    }
    pub fn note(&mut self, message: impl Into<String>) {
        self.notes.push(message.into());
    }
    fn status(&self) -> &'static str {
        if !self.failures.is_empty() {
            "fail"
        } else if !self.unknowns.is_empty() {
            "unknown"
        } else {
            "pass"
        }
    }
    fn into_json(self) -> Value {
        let status = self.status();
        let mut value = json!({"id": self.id, "status": status});
        for (key, list) in [
            ("failures", self.failures),
            ("unknowns", self.unknowns),
            ("notes", self.notes),
        ] {
            if !list.is_empty() {
                value[key] = json!(list);
            }
        }
        if status != "pass" {
            value["fix_tools"] = json!(self.fix);
        }
        value
    }
}

pub fn app_privacy() -> Check {
    let mut check = Check::new("app_privacy", &["get_app_privacy_details"]);
    check.unknown(
        "App Privacy publication is not in the public API; it needs a reviewer session (get_app_privacy_details)",
    );
    check
}

fn summarize(report: &mut Value) {
    let count = |status: &str| {
        report["checks"]
            .as_array()
            .map_or(0, |c| c.iter().filter(|c| c["status"] == status).count())
    };
    let (pass, fail, unknown) = (count("pass"), count("fail"), count("unknown"));
    let overall = if fail > 0 {
        "fail"
    } else if unknown > 0 || pass == 0 {
        "unknown"
    } else {
        "pass"
    };
    report["status"] = json!(overall);
    report["summary"] = json!({"pass": pass, "fail": fail, "unknown": unknown});
}

pub fn assemble(mut identity: Value, checks: Vec<Check>) -> Value {
    identity["checks"] = Value::Array(checks.into_iter().map(Check::into_json).collect());
    summarize(&mut identity);
    identity
}

/// Resolve the `app_privacy` check from a `get_app_privacy_details` result for
/// the same app. For an integrator that holds a reviewer session; anything that
/// is not conclusive stays `unknown`.
pub fn apply_app_privacy(report: &mut Value, details: &Value) {
    if report["app"]["id"].is_null()
        || details["app_id"] != report["app"]["id"]
        || details["outcome_unknown"] == true
    {
        return;
    }
    let Some(published) = details["published"].as_bool() else {
        return;
    };
    let Some(check) = report["checks"]
        .as_array_mut()
        .and_then(|c| c.iter_mut().find(|c| c["id"] == "app_privacy"))
    else {
        return;
    };
    *check = if published {
        json!({"id": "app_privacy", "status": "pass"})
    } else {
        json!({"id": "app_privacy", "status": "fail", "failures": ["App Privacy is not published"],
            "fix_tools": ["get_app_privacy_details", "publish_app_privacy_collection", "publish_app_privacy_no_data"]})
    };
    summarize(report);
}
