//! Progress heartbeats on the stdio transport, over in-memory pipes.
use super::*;
use asc_mcp::client::ApiClient;
use httpmock::{Method::POST, Mock, MockServer};
use serde_json::json;
use tokio::io::{AsyncReadExt, DuplexStream, Lines, ReadHalf, WriteHalf, duplex, split};
use tokio::task::JoinHandle;

const EVERY: Duration = Duration::from_millis(50);
const STALL: Duration = Duration::from_millis(200);
const APPLE_DELAY: Duration = Duration::from_millis(600);
/// Long enough for a surviving call to send its second Apple request.
const SETTLE: Duration = Duration::from_millis(1100);

struct Client {
    input: DuplexStream,
    output: Lines<BufReader<ReadHalf<DuplexStream>>>,
    // Keeps the pipe open; the server only writes to its end.
    _output: WriteHalf<DuplexStream>,
    server: JoinHandle<Result<()>>,
}

impl Client {
    /// An initialized session whose output pipe holds `capacity` bytes.
    async fn start(apple: &MockServer, capacity: usize) -> Self {
        let server = Arc::new(Server {
            api: Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()),
            reviewer: None,
            developer: None,
        });
        let (input, server_input) = duplex(1 << 16);
        let (output, server_output) = duplex(capacity);
        let context = Arc::new(Context::default());
        let server = serve_lines(server, context, server_input, server_output, EVERY, STALL);
        let (read, write) = split(output);
        let mut client = Self {
            input,
            output: BufReader::new(read).lines(),
            _output: write,
            server: tokio::spawn(server),
        };
        client
            .send(
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}}}),
            )
            .await;
        assert_eq!(client.next().await["id"], 0);
        client
    }
    async fn send(&mut self, message: Value) {
        let line = format!("{message}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
    }
    async fn cancel(&mut self, id: u64) {
        self.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled",
            "params":{"requestId":id}}))
            .await;
    }
    async fn ping(&mut self, id: u64) {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"ping"}))
            .await;
    }
    async fn next(&mut self) -> Value {
        let line = self.output.next_line().await.unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }
    /// Closes stdin and returns every remaining line, each a whole message.
    async fn finish(self) -> Vec<Value> {
        drop(self.input);
        let mut rest = String::new();
        let mut output = self.output.into_inner();
        output.read_to_string(&mut rest).await.unwrap();
        self.server.await.unwrap().unwrap();
        messages(&rest)
    }
}

fn messages(lines: &str) -> Vec<Value> {
    lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `upload_build` sends two Apple requests; the first is slow.
async fn apple(server: &MockServer) -> (Mock<'_>, Mock<'_>) {
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploads");
            then.status(201)
                .delay(APPLE_DELAY)
                .json_body(json!({"data":{"id":"UP1","type":"buildUploads"}}));
        })
        .await;
    let reserve = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploadFiles");
            then.status(400).json_body(json!({"errors":[]}));
        })
        .await;
    (create, reserve)
}

async fn started(create: &Mock<'_>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while create.calls_async().await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the call never reached Apple");
}

fn call(id: u64, progress_token: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
        "name":"upload_build","_meta":{"progressToken":progress_token},"arguments":{
            "app_id":"1","version":"1.0","build_number":"1",
            "file_name":"a.ipa","file_data_base64":"cGF5bG9hZA=="}}})
}

fn is_beat(message: &Value, token: &str) -> bool {
    message["method"] == "notifications/progress" && message["params"]["progressToken"] == token
}

#[tokio::test]
async fn heartbeats_precede_the_response_while_eof_drains() {
    let mock = MockServer::start_async().await;
    let _mocks = apple(&mock).await;
    let mut client = Client::start(&mock, 1 << 16).await;
    client.send(call(1, json!("p"))).await;
    client.send(call(2, Value::Null)).await;
    let messages = client.finish().await;
    let position = |id: u64| messages.iter().position(|m| m["id"] == id).unwrap();
    let beats: Vec<usize> = (0..messages.len())
        .filter(|&i| is_beat(&messages[i], "p"))
        .collect();
    assert!(beats.len() > 1, "{messages:?}");
    assert!(*beats.last().unwrap() < position(1), "{messages:?}");
    // Only the call with a token has heartbeats, and each call one response.
    position(2);
    assert_eq!(messages.len(), beats.len() + 2, "{messages:?}");
}

#[tokio::test]
async fn nothing_follows_a_cancellation() {
    let mock = MockServer::start_async().await;
    let (_create, reserve) = apple(&mock).await;
    let mut client = Client::start(&mock, 1 << 16).await;
    client.send(call(1, json!("p"))).await;
    assert!(is_beat(&client.next().await, "p"));
    client.cancel(1).await;
    // Input is handled in order, so this reply marks the cancellation.
    client.ping(9).await;
    while client.next().await["id"] != 9 {}
    tokio::time::sleep(SETTLE).await;
    assert_eq!(client.finish().await, Vec::<Value>::new());
    reserve.assert_calls_async(0).await;
}

#[tokio::test]
async fn an_unread_output_neither_blocks_cancellation_nor_splits_a_line() {
    let mock = MockServer::start_async().await;
    let (create, reserve) = apple(&mock).await;
    // Too small for one message, so the first heartbeat stays half written.
    let mut client = Client::start(&mock, 16).await;
    client.send(call(1, json!("p"))).await;
    started(&create).await;
    tokio::time::sleep(EVERY * 4).await;
    // Replies the input loop writes itself must not stop it reading either.
    client.ping(9).await;
    client.send(call(1, Value::Null)).await;
    client.cancel(1).await;
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(0).await;
    let messages = client.finish().await;
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert!(is_beat(&messages[0], "p"));
    assert_eq!(messages[1]["id"], 9);
    assert_eq!(messages[2]["error"]["code"], -32600, "{messages:?}");
}

#[tokio::test]
async fn an_unread_output_does_not_stall_the_call_or_replay_heartbeats() {
    let mock = MockServer::start_async().await;
    let (_create, reserve) = apple(&mock).await;
    let mut client = Client::start(&mock, 16).await;
    client.send(call(1, json!("p"))).await;
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(1).await;
    let messages = client.finish().await;
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(is_beat(&messages[0], "p"));
    assert_eq!(messages[1]["id"], 1);
}

#[tokio::test]
async fn a_client_that_never_reads_its_replies_ends_its_calls() {
    let mock = MockServer::start_async().await;
    let (create, reserve) = apple(&mock).await;
    let mut client = Client::start(&mock, 16).await;
    client.send(call(1, json!("p"))).await;
    started(&create).await;
    // One reply is being written and the queue is full, so the last ping, and
    // the cancellation behind it, cannot be handled.
    let pings = MAX_REPLIES as u64 + 2;
    for id in 0..pings {
        client.ping(100 + id).await;
    }
    client.cancel(1).await;
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(0).await;
    // Input is still open, but the server has given up on it. It ends as soon as
    // the queued replies are read, never in the middle of a line.
    let mut rest = String::new();
    let mut output = client.output.into_inner();
    output.read_to_string(&mut rest).await.unwrap();
    assert!(client.server.await.unwrap().is_err());
    let replies: Vec<Value> = messages(&rest)
        .into_iter()
        .filter(|message| !is_beat(message, "p"))
        .collect();
    assert_eq!(replies.len() as u64, pings - 1);
}

#[tokio::test]
async fn a_burst_beyond_the_queue_is_answered_in_order_at_eof() {
    let mock = MockServer::start_async().await;
    let mut client = Client::start(&mock, 1 << 16).await;
    let pings = MAX_REPLIES as u64 * 4;
    for id in 1..=pings {
        client.ping(id).await;
    }
    // Fails at once, yet must not overtake the replies before it.
    client
        .send(json!({"jsonrpc":"2.0","id":pings + 1,"method":"tools/call",
            "params":{"name":"no_such_tool"}}))
        .await;
    let ids: Vec<u64> = client
        .finish()
        .await
        .iter()
        .map(|message| message["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, (1..=pings + 1).collect::<Vec<_>>());
}

#[tokio::test]
async fn an_input_error_ends_the_session_after_the_queued_replies() {
    let mock = MockServer::start_async().await;
    let mut client = Client::start(&mock, 16).await;
    client.ping(1).await;
    client.input.write_all(b"\xff\n").await.unwrap();
    assert_eq!(client.next().await["id"], 1);
    assert!(client.server.await.unwrap().is_err());
}
