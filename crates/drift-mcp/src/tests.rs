use super::*;
use serde_json::{Value, json};
use std::sync::atomic::AtomicUsize;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream},
    time::timeout,
};

// A replaceable application behind the same stdio session. Only the fixture
// knows these tool names and arguments.
#[derive(Clone, Default)]
struct Fixture {
    generation: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    fixed_reply: Option<Reply<usize>>,
    running: Arc<AtomicUsize>,
}

impl Fixture {
    fn show(&self, generation: usize) {
        self.generation.store(generation, Ordering::SeqCst);
    }

    fn client(&self) -> Client {
        let (server, client) = tokio::io::duplex(8192);
        let bridge = Bridge::new(self.clone());
        tokio::spawn(async move {
            bridge.serve(server).await.unwrap().waiting().await.unwrap();
        });
        Client(BufReader::new(client))
    }
}

impl Application for Fixture {
    type Catalog = usize;
    fn catalog(&self) -> Option<usize> {
        Some(self.generation.load(Ordering::SeqCst)).filter(|v| *v != 0)
    }

    async fn exchange(&self, op: Operation, progress: Option<Progress>) -> Reply<usize> {
        if let Some(reply) = &self.fixed_reply {
            return reply.clone();
        }
        let Some(generation) = self.catalog() else {
            return Ok(None);
        };
        let name = format!("fixture_{generation}");
        let uri = format!("fixture://{generation}/item");
        let bytes = |v: Value| v.to_string().into_bytes();
        let outcome = match op {
            Operation::ListTools(_) => Outcome::Tools(bytes(json!({"tools":[{
                "name":name, "description":"fixture",
                "inputSchema":{"type":"object","properties":{"word":{"type":"string"}}}
            }]}))),
            Operation::CallTool(call) => {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if call.name != name {
                    Outcome::Error(bytes(json!({"code":-32602,"message":"Unknown fixture"})))
                } else {
                    let input: Value =
                        serde_json::from_slice(&call.arguments_json.unwrap()).unwrap();
                    if input["word"] == "wait" {
                        struct Running<'a>(&'a AtomicUsize);
                        impl Drop for Running<'_> {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        self.running.fetch_add(1, Ordering::SeqCst);
                        let _running = Running(&self.running);
                        for n in [0, 12] {
                            if let Some(progress) = &progress {
                                progress
                                    .report(McpProgress {
                                        progress: n,
                                        message: format!("{n} entries"),
                                    })
                                    .await;
                            }
                            tokio::time::sleep(Duration::from_millis(1250)).await;
                        }
                    }
                    Outcome::Tool(bytes(
                        json!({"content":[{"type":"text", "text":input["word"]}]}),
                    ))
                }
            }
            Operation::ListResources(page) => match page.cursor.as_deref() {
                None => Outcome::Resources(bytes(
                    json!({"resources":[{"uri":uri,"name":name}],"nextCursor":"more"}),
                )),
                Some("more") => Outcome::Resources(bytes(json!({"resources":[]}))),
                _ => unreachable!(),
            },
            Operation::ListTemplates(_) => Outcome::Templates(bytes(json!({
                "resourceTemplates":[{"name":name,"uriTemplate":"fixture://{id}/item"}]
            }))),
            Operation::ReadResource(_) => Outcome::Resource(bytes(json!({
                "contents":[{"uri":uri,"text":name}]
            }))),
        };
        Ok(Some((generation, outcome)))
    }
}

struct Client(BufReader<DuplexStream>);

impl Client {
    async fn send(&mut self, message: Value) {
        self.0
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let mut line = String::new();
        timeout(Duration::from_secs(3), self.0.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    async fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        let message = self.next().await;
        assert_eq!(message["id"], id, "{message}");
        message
    }

    async fn init(&mut self) {
        let reply = self.request(1, "initialize", json!({
            "protocolVersion":"2025-11-25","clientInfo":{"name":"test","version":"1"},"capabilities":{}
        })).await;
        let result = &reply["result"];
        assert_eq!(result["serverInfo"]["version"], VERSION);
        for key in ["resources", "tools"] {
            assert_eq!(result["capabilities"][key]["listChanged"], true);
        }
        assert!(result["capabilities"].get("prompts").is_none());
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        self.request(2, "ping", json!({})).await;
    }

    async fn changed(&mut self) {
        assert_eq!(
            self.next().await["method"],
            "notifications/tools/list_changed"
        );
        assert_eq!(
            self.next().await["method"],
            "notifications/resources/list_changed"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_open_stdio_session_discovers_new_definitions_and_does_not_replay_calls() {
    let app = Fixture::default();
    let mut client = app.client();
    client.init().await;
    for (id, method, key) in [
        (3, "tools/list", "tools"),
        (4, "resources/list", "resources"),
        (5, "resources/templates/list", "resourceTemplates"),
    ] {
        assert_eq!(
            client.request(id, method, json!({})).await["result"][key],
            json!([])
        );
    }
    app.show(1);
    client.changed().await;
    let tools = client.request(6, "tools/list", json!({})).await;
    let tool = &tools["result"]["tools"][0];
    assert_eq!(tool["name"], "fixture_1");
    assert_eq!(tool["inputSchema"]["properties"]["word"]["type"], "string");
    let call = json!({"name":tool["name"],"arguments":{"word":"안녕"}});
    let reply = client.request(7, "tools/call", call.clone()).await;
    assert_eq!(reply["result"]["content"][0]["text"], "안녕");
    let list = client.request(8, "resources/list", json!({})).await;
    let uri = &list["result"]["resources"][0]["uri"];
    let next = client
        .request(
            9,
            "resources/list",
            json!({"cursor":list["result"]["nextCursor"]}),
        )
        .await;
    assert_eq!(next["result"]["resources"], json!([]));
    let templates = client
        .request(10, "resources/templates/list", json!({}))
        .await;
    assert_eq!(
        templates["result"]["resourceTemplates"][0]["uriTemplate"],
        "fixture://{id}/item"
    );
    let read = client
        .request(11, "resources/read", json!({"uri":uri}))
        .await;
    assert_eq!(read["result"]["contents"][0]["text"], "fixture_1");

    app.show(0);
    client.changed().await;
    let empty = client
        .request(18, "resources/read", json!({"uri":uri}))
        .await;
    let missing: Value =
        serde_json::from_str(empty["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        missing,
        json!({"schemaVersion":2,"status":"no_context","reason":"no_window"})
    );
    assert_eq!(
        client.request(12, "tools/list", json!({})).await["result"]["tools"],
        json!([])
    );
    assert!(
        client
            .request(13, "tools/call", call.clone())
            .await
            .get("error")
            .is_some()
    );
    assert_eq!(app.calls.load(Ordering::SeqCst), 1);

    app.show(2);
    client.changed().await;
    let updated = client.request(14, "tools/list", json!({})).await;
    assert_eq!(updated["result"]["tools"][0]["name"], "fixture_2");
    let stale = client.request(15, "tools/call", call).await;
    assert_eq!(stale["error"]["code"], -32602);
    assert_eq!(app.calls.load(Ordering::SeqCst), 2);
    // Even a well-formed response for another URI must not reach the client.
    let mismatched = client
        .request(16, "resources/read", json!({"uri":uri}))
        .await;
    assert!(mismatched.get("result").is_none());
    assert_eq!(mismatched["error"]["code"], -32603);
    let fresh = client
        .request(
            17,
            "tools/call",
            json!({
                "name":updated["result"]["tools"][0]["name"],"arguments":{"word":"ok"}
            }),
        )
        .await;
    assert_eq!(fresh["result"]["content"][0]["text"], "ok");
    assert_eq!(app.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn a_list_received_between_polls_is_invalidated_on_return_to_the_original_window() {
    let app = Fixture::default();
    app.show(1);
    let bridge = Bridge::new(app.clone());
    let mut changes = bridge.changes.subscribe();
    app.show(2);
    bridge
        .request(Operation::ListTools(McpPage::default()))
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    assert_eq!(*changes.borrow_and_update(), Some(2));
    app.show(1);
    timeout(Duration::from_secs(2), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*changes.borrow_and_update(), Some(1));
}

#[tokio::test(start_paused = true)]
async fn staged_upgrades_keep_stdio_alive_without_hiding_verification_errors() {
    for reason in [
        ContextError::UpgradeRequired,
        ContextError::WindowNotFound,
        ContextError::AccessDenied,
        ContextError::TimedOut,
    ] {
        let mut client = Fixture {
            fixed_reply: Some(Err(reason)),
            ..Fixture::default()
        }
        .client();
        client.init().await;
        let list = client.request(3, "tools/list", json!({})).await;
        match reason {
            ContextError::UpgradeRequired | ContextError::WindowNotFound => {
                assert_eq!(list["result"]["tools"], json!([]));
            }
            _ => assert_eq!(list["error"]["data"]["reason"], reason.as_str_name()),
        }
        let read = client
            .request(4, "resources/read", json!({"uri":"fixture://1/item"}))
            .await;
        assert_eq!(read["error"]["data"]["reason"], reason.as_str_name());
        assert!(
            client
                .request(5, "ping", json!({}))
                .await
                .get("result")
                .is_some()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn invalid_and_cross_method_payloads_are_never_returned_as_a_tool_list() {
    for outcome in [
        Outcome::Resources(br#"{"resources":[]}"#.to_vec()),
        Outcome::Tools(b"not JSON".to_vec()),
        Outcome::Error(br#"{"unrecognized":true}"#.to_vec()),
    ] {
        let app = Fixture {
            fixed_reply: Some(Ok(Some((1, outcome)))),
            ..Fixture::default()
        };
        app.show(1);
        let mut client = app.client();
        client.init().await;
        let reply = client.request(3, "tools/list", json!({})).await;
        assert_eq!(reply["error"]["code"], -32603);
        assert!(reply.get("result").is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn modern_clients_receive_only_subscribed_changes_and_private_uncached_results() {
    let app = Fixture::default();
    let mut client = app.client();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},
        "io.modelcontextprotocol/clientCapabilities":{}
    });
    client
        .send(
            json!({"jsonrpc":"2.0","id":1,"method":"subscriptions/listen",
                "params":{"_meta":meta,"notifications":{"resourcesListChanged":true}}
            }),
        )
        .await;
    let ack = client.next().await;
    assert_eq!(
        ack["method"], "notifications/subscriptions/acknowledged",
        "{ack}"
    );
    app.show(1);
    let notification = client.next().await;
    assert_eq!(
        notification["method"],
        "notifications/resources/list_changed"
    );
    assert_eq!(
        notification["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        1
    );
    let reply = client
        .request(2, "resources/list", json!({"_meta":meta}))
        .await;
    assert_eq!(reply["result"]["ttlMs"], 0, "{reply}");
    assert_eq!(reply["result"]["cacheScope"], "private");
}

#[tokio::test(start_paused = true)]
async fn a_single_long_call_can_report_progress_without_delaying_other_reads() {
    let app = Fixture::default();
    app.show(1);
    let mut client = app.client();
    client.init().await;
    let call = json!({"name":"fixture_1","arguments":{"word":"wait"}});
    let mut params = call.clone();
    params["_meta"] = json!({"progressToken":"scan"});
    client
        .send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":params}))
        .await;

    let started = client.next().await;
    assert_eq!(started["method"], "notifications/progress");
    assert_eq!(started["params"]["progressToken"], "scan");
    assert_eq!(started["params"]["progress"], 0.0);
    assert!(started["params"].get("total").is_none());

    let read = client
        .request(4, "resources/read", json!({"uri":"fixture://1/item"}))
        .await;
    assert_eq!(read["result"]["contents"][0]["text"], "fixture_1");
    assert_eq!(app.running.load(Ordering::SeqCst), 1);
    let next = client.next().await;
    assert_eq!(next["params"]["progressToken"], "scan");
    assert_eq!(next["params"]["progress"], 12.0);
    assert_eq!(next["params"]["message"], "12 entries");
    let result = client.next().await;
    assert_eq!(result["id"], 3);
    assert_eq!(result["result"]["content"][0]["text"], "wait");
    assert_eq!(app.calls.load(Ordering::SeqCst), 1);

    // Without a token the only outgoing message must be the terminal result.
    let silent = client.request(5, "tools/call", call).await;
    assert_eq!(silent["result"], result["result"]);
    assert_eq!(app.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn cancelling_one_call_drops_only_its_exchange_and_stops_its_notifications() {
    let app = Fixture::default();
    app.show(1);
    let mut client = app.client();
    client.init().await;
    for id in [3, 4] {
        client.send(json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"fixture_1","arguments":{"word":"wait"},"_meta":{"progressToken":id+100}}
        })).await;
        let start = client.next().await;
        assert_eq!(start["params"]["progressToken"], id + 100);
    }
    assert_eq!(app.running.load(Ordering::SeqCst), 2);
    client
        .send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}))
        .await;
    client.request(5, "ping", json!({})).await;
    assert_eq!(app.running.load(Ordering::SeqCst), 1);
    let update = client.next().await;
    assert_eq!(update["params"]["progressToken"], 104);
    assert_eq!(update["params"]["progress"], 12.0);
    assert_eq!(client.next().await["id"], 4);
    assert_eq!(app.running.load(Ordering::SeqCst), 0);
    client.request(6, "ping", json!({})).await;
    assert_eq!(app.calls.load(Ordering::SeqCst), 2);
}
