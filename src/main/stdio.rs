//! The stdio transport: one JSON-RPC message per line.
use anyhow::{Result, bail};
use asc_mcp::{
    output::progress,
    protocol::{Context, Server, Session, error},
};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "stdio_tests.rs"]
mod stdio_tests;

const MAX_CALLS: u32 = 16;
/// Replies that may wait for the output while input is still being read.
const MAX_REPLIES: usize = 64;
/// How long input may wait for room among those replies.
const REPLY_STALL: Duration = Duration::from_secs(30);

pub async fn serve(server: Arc<Server>) -> Result<()> {
    // Only this transport may run local commands such as Fastlane match.
    let context = Arc::new(Context::for_stdio());
    let result = serve_lines(
        server,
        context.clone(),
        tokio::io::stdin(),
        tokio::io::stdout(),
        progress::DEFAULT_INTERVAL,
        REPLY_STALL,
    )
    .await;
    // A cancelled call returns its permit while its match run is still stopping.
    // Exiting now would kill Fastlane before it removes its decrypted files.
    context.fastlane.wait_idle().await;
    result
}

/// Replies made by the input loop itself. It must not wait for the output: a
/// cancellation may be the next line, and the client may not be reading.
struct Replies {
    queue: mpsc::Sender<Value>,
    count: u64,
    stall: Duration,
}
impl Replies {
    /// A full queue is normal for a burst of requests, so wait for room. Not
    /// forever: input is unread meanwhile, so a cancellation could be missed.
    async fn push(&mut self, reply: Value) -> Result<()> {
        if self.queue.send_timeout(reply, self.stall).await.is_err() {
            bail!("the client stopped reading responses")
        }
        self.count += 1;
        Ok(())
    }
}

async fn serve_lines<R, W>(
    server: Arc<Server>,
    context: Arc<Context>,
    input: R,
    output: W,
    progress_interval: Duration,
    reply_stall: Duration,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let session = Arc::new(Session::default());
    // Cancelled after the drain below, or early on an I/O error: then nobody
    // can receive the remaining results, so the calls are cancelled.
    let shutdown = CancellationToken::new();
    let _cancel = shutdown.clone().drop_guard();
    let stdout = Arc::new(Mutex::new(output));
    let (queue, mut queued) = mpsc::channel(MAX_REPLIES);
    let replies = Replies {
        queue,
        count: 0,
        stall: reply_stall,
    };
    // How many replies were written, so that calls can keep their place.
    let (written, _) = watch::channel(0);
    let write_replies = async {
        while let Some(reply) = queued.recv().await {
            write_unless_cancelled(&stdout, &CancellationToken::new(), reply).await?;
            written.send_modify(|count| *count += 1);
        }
        Ok::<_, anyhow::Error>(())
    };
    let pending: Arc<Mutex<HashMap<String, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let semaphore = Arc::new(Semaphore::new(MAX_CALLS as usize));
    let mut reader = BufReader::new(input);
    let read_requests = async {
        // Owned here, so the queue closes when reading ends.
        let mut replies = replies;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).await? == 0 {
                break;
            }
            if line.len() > 64 << 20 {
                bail!("MCP request exceeds size limit")
            }
            let request: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(_) => {
                    let reply = error(Value::Null, -32700, "Parse error");
                    replies.push(reply).await?;
                    continue;
                }
            };
            if request["method"] == "notifications/cancelled" {
                if let Some(id) = request.pointer("/params/requestId") {
                    let key = id.to_string();
                    if let Some(token) = pending.lock().await.get(&key) {
                        token.cancel()
                    }
                }
                continue;
            }
            if request["method"] != "tools/call" {
                if let Some(reply) = server.dispatch_in(&request, &session, &context).await {
                    replies.push(reply).await?
                }
                continue;
            }
            let Ok(permit) = semaphore.clone().try_acquire_owned() else {
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                let reply = error(id, -32000, "Too many concurrent tool calls");
                replies.push(reply).await?;
                continue;
            };
            let Some(id) = request.get("id") else {
                continue;
            };
            let key = id.to_string();
            let token = shutdown.child_token();
            let duplicate = {
                let mut pending = pending.lock().await;
                let duplicate = pending.contains_key(&key);
                if !duplicate {
                    pending.insert(key.clone(), token.clone());
                }
                duplicate
            };
            if duplicate {
                let reply = error(id.clone(), -32600, "Duplicate in-flight request ID");
                replies.push(reply).await?;
                continue;
            }
            let turn = Turn {
                written: written.subscribe(),
                after: replies.count,
            };
            let server = server.clone();
            let session = session.clone();
            let context = context.clone();
            let stdout = stdout.clone();
            let pending = pending.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let (sink, mut beats) = mpsc::unbounded_channel();
                // Ends with the call, so no heartbeat can follow its response.
                let live = token.child_token();
                let run = async {
                    let progress_token = progress::token(&request["params"]);
                    let call = server.dispatch_in(&request, &session, &context);
                    let call =
                        progress::with_heartbeat(progress_token, sink, progress_interval, call);
                    let response = tokio::select! {
                        biased;
                        _ = token.cancelled() => None,
                        result = call => result,
                    };
                    live.cancel();
                    if let Some(value) = response {
                        turn.clone().come().await;
                        let _ = write_unless_cancelled(&stdout, &token, value).await;
                    }
                    pending.lock().await.remove(&key);
                };
                // Runs beside the call: a client that stops reading must not stall
                // it, and a cancellation must not cut off a half-written line.
                let forward = async {
                    turn.clone().come().await;
                    while let Some(beat) = beats.recv().await {
                        let _ = write_unless_cancelled(&stdout, &live, beat).await;
                    }
                };
                tokio::join!(run, forward);
            });
        }
        // EOF drains work already accepted, matching stdio clients that close stdin
        // after a finite request batch; cancellation notifications remain available.
        let _drain = semaphore.acquire_many(MAX_CALLS).await?;
        Ok(())
    };
    let read_requests = async {
        let result = read_requests.await;
        shutdown.cancel();
        result
    };
    // Replies already queued are still written after reading ends, even on an
    // error. A failed write ends both sides.
    let (result, ()) = tokio::try_join!(async { Ok(read_requests.await) }, write_replies)?;
    result
}

/// A call's place in the output: after the replies to earlier requests.
#[derive(Clone)]
struct Turn {
    written: watch::Receiver<u64>,
    after: u64,
}
impl Turn {
    async fn come(mut self) {
        // An error means that the output failed; the write then reports it.
        let _ = self.written.wait_for(|count| *count >= self.after).await;
    }
}

/// Writes one whole line, or nothing if `token` was cancelled by the time the
/// output is free. Never race this against a cancellation: that could leave a
/// partial line.
async fn write_unless_cancelled<W: AsyncWrite + Unpin>(
    stdout: &Mutex<W>,
    token: &CancellationToken,
    value: Value,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    let mut out = stdout.lock().await;
    if token.is_cancelled() {
        return Ok(());
    }
    out.write_all(&bytes).await?;
    out.flush().await?;
    Ok(())
}
