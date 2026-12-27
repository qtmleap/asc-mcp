//! Build-over-build regression summary from Apple's Xcode metrics document.
//! Only Apple's own insights are reported; nothing is derived or summed.
use anyhow::{Result, bail};
use serde_json::{Value, json};

const MAX_INSIGHTS: usize = 50;
const MAX_METRICS: usize = 100;

fn list<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Summarize an `xcodeMetrics` document. Empty data is `no_data`, which is
/// different from measured metrics without any reported regression.
pub fn summarize(metrics: &Value) -> Result<Value> {
    if !metrics.is_object() || metrics.get("productData").is_none() {
        bail!("Apple returned an unrecognized performance metrics document")
    }
    let mut measured = Vec::new();
    for product in list(metrics, "/productData") {
        for category in list(product, "/metricCategories") {
            for metric in list(category, "/metrics") {
                let has_points = list(metric, "/datasets")
                    .iter()
                    .any(|d| !list(d, "/points").is_empty());
                if has_points {
                    measured.push(json!({
                        "platform": product["platform"],
                        "category": category["identifier"],
                        "metric": metric["identifier"],
                        "unit": metric["unit"]["displayName"],
                    }));
                }
            }
        }
    }
    let regressions = list(metrics, "/insights/regressions");
    let trending = list(metrics, "/insights/trendingUp");
    let take = |items: &[Value]| items.iter().take(MAX_INSIGHTS).cloned().collect::<Vec<_>>();
    let empty = measured.is_empty() && regressions.is_empty() && trending.is_empty();
    Ok(json!({
        "status": if empty { "no_data" } else { "available" },
        "metrics_version": metrics["version"],
        "regressions": take(regressions),
        "regression_count": regressions.len(),
        "trending_up": take(trending),
        "trending_up_count": trending.len(),
        "measured_metric_count": measured.len(),
        "measured_metrics": measured.iter().take(MAX_METRICS).collect::<Vec<_>>(),
        "truncated": regressions.len() > MAX_INSIGHTS
            || trending.len() > MAX_INSIGHTS
            || measured.len() > MAX_METRICS,
        "note": if empty {
            "Apple returned no performance data. It may be insufficient or privacy-thresholded; this is not a measurement of zero and not evidence of no regression."
        } else {
            "Regressions and trends are Apple's own insights. An empty list means Apple reported none, not that every metric was compared."
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insights_are_kept_and_missing_data_is_not_zero() {
        let out = summarize(&json!({"version":"1","productData":[{"platform":"IOS","metricCategories":[
                {"identifier":"LAUNCH","metrics":[{"identifier":"launchTime","unit":{"displayName":"ms"},
                    "datasets":[{"points":[{"version":"1.0","value":0}]}]}]}]}],
            "insights":{"regressions":[{"metric":"launchTime","latestVersion":"1.1","referenceVersions":"1.0"}]}}))
        .unwrap();
        assert_eq!(out["status"], "available");
        assert_eq!(out["regression_count"], 1);
        assert_eq!(out["regressions"][0]["latestVersion"], "1.1");
        assert_eq!(out["measured_metrics"][0]["metric"], "launchTime");
        assert_eq!(
            summarize(&json!({"productData":[]})).unwrap()["status"],
            "no_data"
        );
        assert!(summarize(&json!({"data":[]})).is_err());
    }
}
