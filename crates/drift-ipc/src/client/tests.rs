use super::*;
use crate::Incoming;
use drift_context::v1::{
    ContextResult, CurrentContextReply, McpPage, ReadResource, read_resource::Query,
};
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
        let mut reply = endpoint.open_reply(false).unwrap();
        let sent = result.clone();
        let worker = spawn_blocking(move || {
            if owner == 0 || activation != 101 {
                assert!(reply.read_mcp(activation).is_err());
                return;
            }
            let Incoming::Mcp {
                operation,
                bridge_version,
            } = reply.read_mcp(activation).unwrap()
            else {
                panic!()
            };
            assert_eq!(operation, Operation::ListTools(McpPage::default()));
            assert_eq!(bridge_version, "test");
            reply.send_mcp(sent).unwrap();
        });
        if corrupt_id {
            endpoint.nonce ^= 1;
        }
        assert_eq!(
            endpoint.receive(pipe, owner, &req, || Ok(())).await,
            expected
        );
        worker.await.unwrap();
    }
    let mut endpoint = Endpoint::new(1).unwrap();
    endpoint.pid = 0;
    let _pipe = endpoint.create_pipe().unwrap();
    assert_eq!(
        endpoint.open_reply(false).err().unwrap().kind(),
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
    let mut first = a.open_reply(false).unwrap();
    let mut second = b.open_reply(false).unwrap();
    let call = |endpoint: &Endpoint, word: &str| McpRequest {
        operation: Some(Operation::CallTool(McpCall {
            name: "fixture_echo".into(),
            arguments_json: Some(format!(r#"{{"word":"{word}"}}"#).into_bytes()),
        })),
        ..request(endpoint)
    };
    let request_a = call(&a, "first");
    let request_b = call(&b, "second");
    let worker = spawn_blocking(move || {
        let arguments = |incoming| {
            let Incoming::Mcp {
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
        a.receive(pipe_a, process::id(), &request_a, || Ok(())),
        b.receive(pipe_b, process::id(), &request_b, || Ok(())),
    );
    worker.await.unwrap();
    assert_eq!(first, Ok(Outcome::Tool(br#"{"word":"first"}"#.to_vec())));
    assert_eq!(second, Ok(Outcome::Tool(br#"{"word":"second"}"#.to_vec())));
}

#[tokio::test]
async fn a_lost_target_blocks_dispatch_or_discards_the_in_flight_reply_without_retry() {
    for before_write in [true, false] {
        let endpoint = Endpoint::new(1).unwrap();
        let pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply(false).unwrap();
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
            .receive(pipe, process::id(), &call, || {
                checks.set(checks.get() + 1);
                if before_write || checks.get() > 1 {
                    Err(ContextError::WindowNotFound)
                } else {
                    Ok(())
                }
            })
            .await;
        assert_eq!(result, Err(ContextError::WindowNotFound));
        assert_eq!(checks.get(), if before_write { 1 } else { 2 });
        worker.await.unwrap();
    }
}

#[tokio::test]
async fn old_plugins_keep_their_original_messages_and_wire_formats() {
    use drift_context::v1::{NoContextReason, ReadCurrentContext, context_result::Outcome};
    let old = crate::legacy_message::<ReadCurrentContext>().unwrap();
    let typed = crate::legacy_message::<ReadResource>().unwrap();
    assert_ne!(old, typed);
    assert!(![old, typed].contains(&mcp_message().unwrap()));
    for legacy in [true, false] {
        let endpoint = Endpoint::new(1).unwrap();
        let mut pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply(legacy).unwrap();
        let expected = ContextResult {
            outcome: Some(Outcome::NoContext(NoContextReason::Settings.into())),
        };
        let sent = expected.clone();
        let worker = spawn_blocking(move || {
            if !legacy {
                assert_eq!(reply.read_query().unwrap(), Query::Tabs(Default::default()));
            }
            reply.send(sent).unwrap();
        });
        pipe.connect().await.unwrap();
        if !legacy {
            // 0.4 ReadResource.tabs, deliberately independent of the new encoder.
            pipe.write_all(&[2, 0, 0, 0, 0x12, 0]).await.unwrap();
        }
        let size = pipe.read_u32_le().await.unwrap() as usize;
        let mut bytes = vec![0; size];
        pipe.read_exact(&mut bytes).await.unwrap();
        let received = CurrentContextReply::decode(bytes.as_slice()).unwrap();
        assert_eq!(received.request_id, endpoint.nonce as u64);
        assert_eq!(received.result, Some(expected));
        worker.await.unwrap();
    }
}

#[tokio::test]
async fn malformed_or_oversized_frames_are_rejected_before_allocating_the_payload() {
    for size in [0, MAX_REQUEST as u32 + 1, u32::MAX] {
        let endpoint = Endpoint::new(1).unwrap();
        let mut pipe = endpoint.create_pipe().unwrap();
        let mut reply = endpoint.open_reply(false).unwrap();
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
