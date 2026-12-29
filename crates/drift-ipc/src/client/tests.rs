use super::*;
use crate::Incoming;
use drift_context::v1::McpPage;
use std::{cell::Cell, io::ErrorKind};
use tokio::task::spawn_blocking;

mod desktop;

fn request(endpoint: &Endpoint) -> McpRequest {
    McpRequest {
        request_id: endpoint.nonce as u64,
        activation: 101,
        bridge_version: "test".into(),
        operation: Some(Operation::ListTools(McpPage::default())),
    }
}

#[tokio::test]
async fn a_reply_is_bound_to_its_pipe_process_request_and_activation() {
    let pid = process::id();
    let result = Outcome::Tools(br#"{"tools":[]}"#.to_vec());
    for (owner, corrupt_id, activation, expected) in [
        (pid, false, 101, Ok(result.clone())),
        (0, false, 101, Err(ContextError::AccessDenied)),
        (pid, true, 101, Err(ContextError::Unavailable)),
        (pid, false, 102, Err(ContextError::Unavailable)),
    ] {
        let mut endpoint = Endpoint::new(1).unwrap();
        let req = request(&endpoint);
        let pipe = endpoint.create_pipe().unwrap();
        assert!(endpoint.create_pipe().is_err());
        let mut reply = endpoint.open_reply().unwrap();
        let sent = result.clone();
        let worker = spawn_blocking(move || {
            if owner == 0 || activation != 101 {
                assert!(reply.read_mcp(activation).is_err());
                return;
            }
            let Incoming {
                operation,
                bridge_version,
            } = reply.read_mcp(activation).unwrap();
            assert_eq!(operation, Operation::ListTools(McpPage::default()));
            assert_eq!(bridge_version, "test");
            reply.send_mcp(sent).unwrap();
        });
        if corrupt_id {
            endpoint.nonce ^= 1;
        }
        assert_eq!(
            endpoint
                .receive(pipe, owner, &req, |_| Ok(()), |_| async {})
                .await,
            expected
        );
        worker.await.unwrap();
    }
    let mut endpoint = Endpoint::new(1).unwrap();
    endpoint.pid = 0;
    let _pipe = endpoint.create_pipe().unwrap();
    assert_eq!(
        endpoint.open_reply().err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn simultaneous_calls_to_one_window_keep_their_arguments_and_replies_separate() {
    use drift_context::v1::McpCall;

    let a = Endpoint::new(1).unwrap();
    let b = Endpoint::new(1).unwrap();
    let pipe_a = a.create_pipe().unwrap();
    let pipe_b = b.create_pipe().unwrap();
    let mut first = a.open_reply().unwrap();
    let mut second = b.open_reply().unwrap();
    let call = |endpoint: &Endpoint, word: &str| McpRequest {
        operation: Some(Operation::CallTool(McpCall {
            name: "fixture_echo".into(),
            arguments_json: Some(format!(r#"{{"word":"{word}"}}"#).into_bytes()),
        })),
        ..request(endpoint)
    };
    let request_a = call(&a, "first");
    let long = "second".repeat(8192);
    let request_b = call(&b, &long);
    let worker = spawn_blocking(move || {
        let arguments = |incoming| {
            let Incoming {
                operation: Operation::CallTool(call),
                ..
            } = incoming
            else {
                panic!("expected a tool call");
            };
            assert_eq!(call.name, "fixture_echo");
            call.arguments_json.unwrap()
        };
        let arg_a = arguments(first.read_mcp(101).unwrap());
        let arg_b = arguments(second.read_mcp(101).unwrap());
        second.send_mcp(Outcome::Tool(arg_b)).unwrap();
        first.send_mcp(Outcome::Tool(arg_a)).unwrap();
    });
    let (first, second) = tokio::join!(
        a.receive(pipe_a, process::id(), &request_a, |_| Ok(()), |_| async {}),
        b.receive(pipe_b, process::id(), &request_b, |_| Ok(()), |_| async {}),
    );
    worker.await.unwrap();
    assert_eq!(first, Ok(Outcome::Tool(br#"{"word":"first"}"#.to_vec())));
    assert_eq!(
        second,
        Ok(Outcome::Tool(
            format!(r#"{{"word":"{long}"}}"#).into_bytes()
        ))
    );
}

#[tokio::test]
async fn a_lost_target_blocks_dispatch_or_discards_the_in_flight_reply_without_retry() {
    for before_write in [true, false] {
        let endpoint = Endpoint::new(1).unwrap();
        let pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply().unwrap();
        let worker = spawn_blocking(move || {
            let read = reply.read_mcp(101);
            if before_write {
                assert!(read.is_err());
            } else {
                assert!(read.is_ok());
                reply.send_mcp(Outcome::Tool(b"{}".to_vec())).unwrap();
            }
        });
        let mut call = request(&endpoint);
        call.operation = Some(Operation::CallTool(drift_context::v1::McpCall {
            name: "once".into(),
            arguments_json: None,
        }));
        let checks = Cell::new(0);
        let result = endpoint
            .receive(
                pipe,
                process::id(),
                &call,
                |_| {
                    checks.set(checks.get() + 1);
                    if before_write || checks.get() > 1 {
                        Err(ContextError::WindowNotFound)
                    } else {
                        Ok(())
                    }
                },
                |_| async {},
            )
            .await;
        assert_eq!(result, Err(ContextError::WindowNotFound));
        assert_eq!(checks.get(), if before_write { 1 } else { 2 });
        worker.await.unwrap();
    }
}

#[tokio::test]
async fn malformed_or_oversized_frames_are_rejected_before_allocating_the_payload() {
    for size in [0, MAX_REQUEST as u32 + 1, u32::MAX] {
        let endpoint = Endpoint::new(1).unwrap();
        let mut pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply().unwrap();
        pipe.connect().await.unwrap();
        pipe.write_u32_le(size).await.unwrap();
        assert!(reply.read_mcp(101).is_err());
        assert!(
            reply
                .send_mcp(Outcome::Resource(vec![0; MAX_REPLY]))
                .is_err()
        );
    }
}

fn tool_request(endpoint: &Endpoint) -> McpRequest {
    McpRequest {
        operation: Some(Operation::CallTool(drift_context::v1::McpCall {
            name: "fixture_scan".into(),
            arguments_json: None,
        })),
        ..request(endpoint)
    }
}

fn update(progress: u64) -> McpProgress {
    McpProgress {
        progress,
        message: format!("Visited {progress}"),
    }
}

#[tokio::test]
async fn progress_and_completion_share_one_authenticated_pipe_and_one_request() {
    let endpoint = Endpoint::new(1).unwrap();
    let pipe = endpoint.create_pipe().unwrap();
    let mut reply = endpoint.open_reply().unwrap();
    let worker = spawn_blocking(move || {
        let incoming = reply.read_mcp(101).unwrap();
        assert!(matches!(incoming.operation, Operation::CallTool(_)));
        for n in [0, 10, 17] {
            assert!(reply.connected());
            reply.progress(update(n)).unwrap();
        }
        reply.send_mcp(Outcome::Tool(b"done".to_vec())).unwrap();
    });
    let mut reported = Vec::new();
    let checks = Cell::new(0);
    let result = endpoint
        .receive(
            pipe,
            process::id(),
            &tool_request(&endpoint),
            |scope| {
                assert!(matches!(
                    (checks.get(), scope),
                    (0, Scope::Active) | (1.., Scope::Origin)
                ));
                checks.set(checks.get() + 1);
                Ok(())
            },
            |event| {
                reported.push(event);
                async {}
            },
        )
        .await;
    worker.await.unwrap();
    assert_eq!(reported, [update(0), update(10), update(17)]);
    assert_eq!(checks.get(), 5);
    assert_eq!(result, Ok(Outcome::Tool(b"done".to_vec())));
}

#[tokio::test]
async fn rejects_progress_on_reads_or_with_non_increasing_or_lossy_numbers() {
    for (is_tool, values, accepted) in [
        (false, vec![1], vec![]),
        (true, vec![1, 1], vec![1]),
        (true, vec![9, 2], vec![9]),
        (true, vec![1 << 53], vec![]),
    ] {
        let endpoint = Endpoint::new(1).unwrap();
        let pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply().unwrap();
        let worker = spawn_blocking(move || {
            reply.read_mcp(101).unwrap();
            for n in values {
                reply.progress(update(n)).unwrap();
            }
        });
        let req = if is_tool {
            tool_request(&endpoint)
        } else {
            request(&endpoint)
        };
        let mut reported = Vec::new();
        let result = endpoint
            .receive(
                pipe,
                process::id(),
                &req,
                |_| Ok(()),
                |event| {
                    reported.push(event.progress);
                    async {}
                },
            )
            .await;
        worker.await.unwrap();
        assert_eq!(result, Err(ContextError::Unavailable));
        assert_eq!(reported, accepted);
    }
}

#[tokio::test]
async fn dropping_a_waiting_exchange_disconnects_only_its_own_pipe() {
    let endpoint = Endpoint::new(1).unwrap();
    let pipe = endpoint.create_pipe().unwrap();
    let mut reply = endpoint.open_reply().unwrap();
    let other = Endpoint::new(1).unwrap();
    let other_pipe = other.create_pipe().unwrap();
    let other_reply = other.open_reply().unwrap();
    other_pipe.connect().await.unwrap();
    let (tx, started) = async_channel::bounded(1);
    let worker = spawn_blocking(move || {
        reply.read_mcp(101).unwrap();
        assert!(reply.connected());
        reply.progress(update(0)).unwrap();
        reply
    });
    {
        let req = tool_request(&endpoint);
        let wait = endpoint.receive(
            pipe,
            process::id(),
            &req,
            |_| Ok(()),
            |event| {
                tx.try_send(event).unwrap();
                async {}
            },
        );
        tokio::select! {
            _ = wait => panic!("unexpected completion"),
            event = started.recv() => assert_eq!(event.unwrap(), update(0)),
            _ = tokio::time::sleep(REQUEST_LIMIT) => panic!("no progress"),
        }
    }
    let reply = worker.await.unwrap();
    timeout(REQUEST_LIMIT, async {
        while reply.connected() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bridge cancellation did not reach the app");
    assert!(other_reply.connected());
}
