//! MCP `notifications/progress` heartbeats for long calls. The transport opts
//! in by wrapping a dispatch; handlers need no changes.
use serde_json::{Value, json};
use std::{future::Future, time::Duration};
use tokio::sync::mpsc::UnboundedSender;

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(10);

/// `params._meta.progressToken`, when the client asked for progress.
pub fn token(params: &Value) -> Option<Value> {
    let token = &params["_meta"]["progressToken"];
    (token.is_string() || token.is_number()).then(|| token.clone())
}

fn notification(token: &Value, beat: u64, elapsed: Duration) -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/progress","params":{
        "progressToken":token,
        "progress":beat,
        "message":format!("still running after {} s", elapsed.as_secs())
    }})
}

/// Run `future`, sending a notification every `every` while it is pending.
pub async fn with_heartbeat<F: Future>(
    token: Option<Value>,
    sink: UnboundedSender<Value>,
    every: Duration,
    future: F,
) -> F::Output {
    let Some(token) = token else {
        return future.await;
    };
    let started = tokio::time::Instant::now();
    let mut ticks = tokio::time::interval_at(started + every, every);
    tokio::pin!(future);
    let mut beat = 0;
    loop {
        tokio::select! {
            biased;
            output = &mut future => return output,
            _ = ticks.tick() => {
                beat += 1;
                // A closed transport must not abort the call.
                let _ = sink.send(notification(&token, beat, started.elapsed()));
            }
        }
    }
}
