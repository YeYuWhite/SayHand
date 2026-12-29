use super::*;
use crate::auth::Auth;
use crate::config::{Config, Provider};
use crate::conversation::{self, Line};
use crate::key::Key;
use crate::log::Log;
use reqwest::header::HeaderValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

fn question() -> Value {
    json!({"model": "vision-model", "stream": true, "store": false, "service_tier": "fast", "reasoning": {"effort": "none"},
        "instructions": "Use the tools.", "tool_choice": "required", "parallel_tool_calls": true,
        "tools": [{"type": "function", "name": "click", "description": "Click", "parameters": {"type": "object", "properties": {"x": {"type": "integer"}}, "required": ["x"], "additionalProperties": false}, "strict": true}],
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "点这里", "once": true}, {"type": "input_image", "image_url": "data:image/jpeg;base64,YQ==", "detail": "original"}]}]})
}

#[test]
fn base_and_complete_endpoint_urls_keep_prefixes_and_queries() {
    for path in [
        "",
        "/",
        "/responses",
        "/responses/",
        "/chat/completions",
        "/messages",
        "/audio/transcriptions",
        "/models",
    ] {
        assert_eq!(
            at(
                &format!("https://example.test/gateway/v1{path}?api-version=2026-01-01"),
                "chat/completions"
            ),
            "https://example.test/gateway/v1/chat/completions?api-version=2026-01-01"
        );
    }
    assert_eq!(at("https://example.test/v1/", "v1/tools/asr"), "https://example.test/v1/tools/asr");
    assert_eq!(
        Endpoint::GenerateContent.url("https://example.test/v1beta", "gemini-test", true),
        "https://example.test/v1beta/models/gemini-test:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        Endpoint::GenerateContent.url(
            "https://example.test/v1beta/models/old:streamGenerateContent?alt=sse",
            "models/new",
            false
        ),
        "https://example.test/v1beta/models/new:generateContent"
    );
    for url in [
        "ftp://example.test",
        "https://",
        "https://user:password@example.test",
        "https://example.test?key=secret",
        "https://example.test#fragment",
    ] {
        assert!(validate_url(url).is_err());
    }
}

#[test]
fn multimodal_tools_use_each_endpoints_wire_format() {
    let automatic = request(Endpoint::Responses, json!({"model": "auto-model", "reasoning": {"effort": ""}, "input": "hello"}), None).unwrap();
    assert!(automatic.get("reasoning").is_none(), "service defaults must not send an invalid empty reasoning effort");
    let chat = request(Endpoint::ChatCompletions, question(), Some(2048)).unwrap();
    assert_eq!(chat["messages"][0], json!({"role": "system", "content": "Use the tools."}));
    assert_eq!(
        chat["messages"][1]["content"][1],
        json!({"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,YQ=="}})
    );
    assert_eq!(chat["tools"][0]["function"]["name"], "click");
    assert_eq!(chat["max_tokens"], 2048);
    assert_eq!(chat["stream_options"]["include_usage"], true);
    let messages = request(Endpoint::Messages, question(), Some(2048)).unwrap();
    assert_eq!(messages["system"], "Use the tools.");
    assert_eq!(
        messages["messages"][0]["content"][1],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "YQ=="}})
    );
    assert_eq!(messages["tools"][0]["input_schema"]["required"], json!(["x"]));
    assert_eq!(messages["tool_choice"]["type"], "any");
    let gemini = request(Endpoint::GenerateContent, question(), Some(2048)).unwrap();
    assert_eq!(
        gemini["contents"][0]["parts"][1],
        json!({"inlineData": {"mimeType": "image/jpeg", "data": "YQ=="}})
    );
    assert_eq!(
        gemini["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"],
        "object"
    );
    assert_eq!(gemini["toolConfig"]["functionCallingConfig"]["mode"], "ANY");
    assert_eq!(gemini["generationConfig"]["maxOutputTokens"], 2048);
    // Explicit service tiers are supported for OpenAI-compatible Chat Completions.
    // Other wire protocols must not receive the OpenAI-specific parameter.
    assert_eq!(chat["service_tier"], "fast");
    assert!(messages.get("service_tier").is_none());
    assert!(gemini.get("service_tier").is_none());
    for b in [&chat, &messages, &gemini] {
        for key in [
            "input",
            "instructions",
            "reasoning",
            "store",
            "previous_response_id",
            "parallel_tool_calls",
        ] {
            assert!(b.get(key).is_none(), "{key}: {b}");
        }
        assert!(!b.to_string().contains("once"));
    }
    let mut small = question();
    small["max_output_tokens"] = json!(8);
    for endpoint in [Endpoint::Responses, Endpoint::ChatCompletions, Endpoint::Messages] {
        let out = request(endpoint, small.clone(), Some(2048)).unwrap();
        assert_eq!(
            out[if endpoint == Endpoint::Responses {
                "max_output_tokens"
            } else {
                "max_tokens"
            }],
            8
        );
    }
    small["model"] = json!("gpt-6.1-terra");
    let out = request(Endpoint::ChatCompletions, small, Some(2048)).unwrap();
    assert_eq!(out["max_completion_tokens"], 8);
    assert!(out.get("max_tokens").is_none());
}

fn chat_tool() -> Value {
    json!({"choices": [{"message": {"role": "assistant", "content": null, "reasoning_content": "Look first.", "tool_calls": [{"id": "call-1", "type": "function", "function": {"name": "click", "arguments": "{\"x\":3}"}}]}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 100, "completion_tokens": 20, "prompt_tokens_details": {"cached_tokens": 50}}})
}

#[test]
fn parallel_chat_tool_calls_stream_and_usage_arrives_after_the_finish_reason() {
    let mut n = Normalizer::new(Endpoint::ChatCompletions);
    n.feed(json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "click", "arguments": "{\"x\":"}}, {"index": 1, "id": "b", "function": {"name": "done", "arguments": "{"}}]}}]})).unwrap();
    let events = n.feed(json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "function": {"arguments": "}"}}, {"index": 0, "function": {"arguments": "3}"}}]}, "finish_reason": "tool_calls"}]})).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|v| v["type"] == "response.function_call_arguments.done")
            .count(),
        2
    );
    n.feed(json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 20, "prompt_tokens_details": {"cached_tokens": 50}, "completion_tokens_details": {"reasoning_tokens": 4}}})).unwrap();
    let r = n.finish().unwrap();
    assert_eq!(r["status"], "completed");
    assert_eq!(r["output"][1]["arguments"], "{\"x\":3}");
    assert_eq!(r["output"][2]["arguments"], "{}");
    assert_eq!(r["usage"]["input_tokens_details"]["cached_tokens"], 50);
    assert_eq!(r["usage"]["output_tokens_details"]["reasoning_tokens"], 4);
}

#[test]
fn conversation_results_and_vendor_reasoning_survive_the_next_request() {
    for endpoint in [Endpoint::ChatCompletions, Endpoint::Messages, Endpoint::GenerateContent] {
        let mut n = Normalizer::new(endpoint);
        let value = match endpoint {
            Endpoint::ChatCompletions => chat_tool(),
            Endpoint::Messages => {
                json!({"type": "message", "content": [{"type": "thinking", "thinking": "Look first.", "signature": "signed-thought"}, {"type": "tool_use", "id": "call-1", "name": "click", "input": {"x": 3}}], "stop_reason": "tool_use", "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 50, "cache_creation_input_tokens": 10}})
            }
            _ => {
                json!({"candidates": [{"content": {"parts": [{"functionCall": {"id": "call-1", "name": "click", "args": {"x": 3}}, "thoughtSignature": "signed-thought"}]}, "finishReason": "STOP"}], "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20, "thoughtsTokenCount": 4}})
            }
        };
        n.whole(value).unwrap();
        let answer = n.finish().unwrap();
        let mut body = question();
        body["input"]
            .as_array_mut()
            .unwrap()
            .extend(answer["output"].as_array().unwrap().iter().cloned());
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "function_call_output", "call_id": "call-1", "output": "clicked"}));
        let wire = request(endpoint, body, None).unwrap();
        match endpoint {
            Endpoint::ChatCompletions => {
                assert_eq!(wire["messages"][2]["reasoning_content"], "Look first.");
                assert_eq!(wire["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"x\":3}");
                assert_eq!(
                    wire["messages"][3],
                    json!({"role": "tool", "tool_call_id": "call-1", "content": "clicked"})
                );
            }
            Endpoint::Messages => {
                assert_eq!(wire["messages"][1]["content"][0]["signature"], "signed-thought");
                assert_eq!(wire["messages"][2]["content"][0]["tool_use_id"], "call-1");
                assert_eq!(answer["usage"]["input_tokens"], 160);
            }
            _ => {
                assert_eq!(wire["contents"][1]["parts"][0]["thoughtSignature"], "signed-thought");
                assert_eq!(wire["contents"][2]["parts"][0]["functionResponse"]["name"], "click");
                assert_eq!(answer["usage"]["output_tokens"], 24);
            }
        }
    }
}

#[test]
fn refusals_truncation_and_missing_finish_are_never_successful() {
    for (endpoint, stop, status) in [
        (Endpoint::ChatCompletions, "length", "incomplete"),
        (Endpoint::ChatCompletions, "content_filter", "failed"),
        (Endpoint::Messages, "max_tokens", "incomplete"),
        (Endpoint::GenerateContent, "SAFETY", "failed"),
    ] {
        let mut n = Normalizer::new(endpoint);
        assert!(n.finish().is_err());
        n.stop = Some(stop.into());
        assert_eq!(n.finish().unwrap()["status"], status);
        assert!(n.feed(json!({"error": {"message": "refused"}})).is_err());
    }
}

#[test]
fn sse_handles_crlf_comments_multiline_data_and_an_unterminated_last_event() {
    let mut s = Sse::default();
    s.buf.extend_from_slice(b": ping\r\nevent: message\r\ndata:{\r\ndata: \"text\":\"");
    assert!(s.next(false).unwrap().is_none());
    s.buf.extend_from_slice("你好\"}\r\n\r\ndata: [DONE]".as_bytes());
    let value: Value = serde_json::from_str(&s.next(false).unwrap().unwrap()).unwrap();
    assert_eq!(value["text"], "你好");
    assert_eq!(s.next(true).unwrap().as_deref(), Some("[DONE]"));
    assert!(s.next(true).unwrap().is_none());
}

#[test]
fn native_tool_answers_reach_the_existing_action_reader() {
    use crate::action::Action;
    use crate::vision::{ModelEv, Reader};
    for endpoint in [Endpoint::ChatCompletions, Endpoint::Messages, Endpoint::GenerateContent] {
        let args = json!({"steps": [{"do": "click", "x": 42, "y": 24}]});
        let value = match endpoint {
            Endpoint::ChatCompletions => {
                json!({"choices": [{"message": {"tool_calls": [{"id": "call", "function": {"name": "act", "arguments": args.to_string()}}]}, "finish_reason": "tool_calls"}]})
            }
            Endpoint::Messages => {
                json!({"content": [{"type": "tool_use", "id": "call", "name": "act", "input": args}], "stop_reason": "tool_use"})
            }
            _ => json!({"candidates": [{"content": {"parts": [{"functionCall": {"name": "act", "args": args}}]}, "finishReason": "STOP"}]}),
        };
        let mut n = Normalizer::new(endpoint);
        let mut events = n.whole(value).unwrap();
        events.extend(n.done_calls());
        let (mut reader, mut actions) = (Reader::default(), vec![]);
        for event in events {
            reader
                .feed(&event, &mut |e| {
                    if let ModelEv::Call { action, .. } = e {
                        actions.push(action);
                    }
                })
                .unwrap();
        }
        assert_eq!(actions, [Action::Click { x: 42, y: 24 }]);
    }
}

#[test]
fn anthropic_stream_retains_signed_thinking_and_fragmented_tool_input() {
    let mut n = Normalizer::new(Endpoint::Messages);
    let script = [
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 100, "cache_read_input_tokens": 40}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Look first."}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "signed"}}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "call", "name": "click", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"x\":"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "3}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 20}}),
        json!({"type": "message_stop"}),
    ];
    let events: Vec<_> = script.into_iter().flat_map(|v| n.feed(v).unwrap()).collect();
    assert!(
        events
            .iter()
            .any(|v| v["type"] == "response.function_call_arguments.done" && v["arguments"] == "{\"x\":3}")
    );
    let r = n.finish().unwrap();
    assert_eq!(r["output"][0]["provider_data"]["anthropic"][0]["signature"], "signed");
    assert_eq!(r["usage"]["input_tokens"], 140);
    assert_eq!(r["usage"]["output_tokens"], 20);
    assert!(
        Normalizer::new(Endpoint::ChatCompletions)
            .whole(json!({"error": {"message": "refused"}}))
            .is_err()
    );
    assert!(Normalizer::new(Endpoint::ChatCompletions).whole(json!({})).is_err());
}

/// A real HTTP boundary, without external requests or billed inference.
async fn server(replies: Vec<(&'static str, String)>) -> (String, mpsc::UnboundedReceiver<(String, Value)>) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for (content_type, reply) in replies {
            let (mut s, _) = server.accept().await.unwrap();
            let mut bytes = vec![];
            let end = loop {
                s.read_buf(&mut bytes).await.unwrap();
                if let Some(i) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            while bytes.len() < end + length {
                s.read_buf(&mut bytes).await.unwrap();
            }
            let body: Value = serde_json::from_slice(&bytes[end..end + length]).unwrap();
            let _ = tx.send((head, body));
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            s.write_all(head.as_bytes()).await.unwrap();
            for chunk in reply.as_bytes().chunks(7) {
                if s.write_all(chunk).await.is_err() {
                    break;
                }
            }
        }
    });
    (url, rx)
}

#[tokio::test]
async fn real_http_requests_use_native_auth_paths_json_and_sse() {
    for endpoint in [
        Endpoint::Responses,
        Endpoint::ChatCompletions,
        Endpoint::Messages,
        Endpoint::GenerateContent,
    ] {
        let reply = match endpoint {
            Endpoint::Responses => {
                json!({"type": "response.completed", "response": {"id": "r", "status": "completed", "output": [], "usage": {}}})
            }
            Endpoint::ChatCompletions => {
                json!({"choices": [{"delta": {"content": "你好"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 10, "completion_tokens": 2}})
            }
            Endpoint::Messages => json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
            Endpoint::GenerateContent => json!({"candidates": [{"content": {"parts": [{"text": "你好"}]}, "finishReason": "STOP"}]}),
        };
        let (url, mut got) = server(vec![("text/event-stream", format!("data:{reply}\r\n\r\n"))]).await;
        let to = Provider {
            endpoint,
            model: "test-model".into(),
            url: format!("{url}/gateway/v1"),
            ..Provider::default()
        };
        let response = conversation::post(
            &crate::vision::client().unwrap(),
            &to,
            &HeaderValue::from_static("Bearer test-key"),
            question().to_string().into(),
        )
        .await
        .unwrap();
        let events: Vec<_> = response.events().collect().await;
        let values: Vec<_> = events.into_iter().collect::<Result<_>>().unwrap();
        assert_eq!(values.last().unwrap()["type"], "response.completed");
        let (head, body) = got.recv().await.unwrap();
        match endpoint {
            Endpoint::Responses => {
                assert!(head.starts_with("post /gateway/v1/responses ") && head.contains("authorization: bearer test-key"))
            }
            Endpoint::ChatCompletions => assert!(head.starts_with("post /gateway/v1/chat/completions ") && body["messages"].is_array()),
            Endpoint::Messages => assert!(
                head.starts_with("post /gateway/v1/messages ")
                    && head.contains("x-api-key: test-key")
                    && head.contains("anthropic-version:")
                    && !head.contains("authorization:")
            ),
            Endpoint::GenerateContent => assert!(
                head.starts_with("post /gateway/v1/models/test-model:streamgeneratecontent?alt=sse ")
                    && head.contains("x-goog-api-key: test-key")
                    && !head.contains("authorization:")
                    && body.get("stream").is_none()
            ),
        }
    }
    let (url, _) = server(vec![("application/json", chat_tool().to_string())]).await;
    let to = Provider {
        endpoint: Endpoint::ChatCompletions,
        url,
        ..Provider::default()
    };
    let response = conversation::post(
        &crate::vision::client().unwrap(),
        &to,
        &HeaderValue::from_static("Bearer test"),
        question().to_string().into(),
    )
    .await
    .unwrap();
    let values: Vec<_> = response
        .events()
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<_>>()
        .unwrap();
    assert_eq!(values.last().unwrap()["response"]["usage"]["input_tokens"], 100);
}

#[tokio::test]
async fn http_conversation_replays_tool_calls_and_results_without_a_websocket() {
    let (url, mut got) = server(vec![
        ("application/json", chat_tool().to_string()),
        ("application/json", chat_tool().to_string()),
    ])
    .await;
    let to = Provider {
        endpoint: Endpoint::ChatCompletions,
        url,
        ..Provider::default()
    };
    let dir = std::env::temp_dir().join(format!("sayhand-endpoint-history-{}", std::process::id()));
    let line = Line::telling_all(
        to,
        Auth::Key(Key::fake("test")),
        Log::open(&dir, false).unwrap(),
        crate::vision::client().unwrap(),
    );
    let number = line.number().unwrap();
    let mut body = question();
    let mut first = line.ask(number, body.clone(), None).unwrap();
    let id = loop {
        let value = first.events.recv().await.unwrap();
        if value["type"] == "response.completed" {
            break value["response"]["id"].clone();
        }
        assert_ne!(value["type"], "error", "{value}");
    };
    body["previous_response_id"] = id;
    body["input"] =
        json!([{"type": "function_call_output", "call_id": "call-1", "output": "clicked"}, {"role": "user", "content": "Next"}]);
    let mut second = line.ask(number, body, None).unwrap();
    while let Some(value) = second.events.recv().await {
        assert_ne!(value["type"], "error", "{value}");
        if value["type"] == "response.completed" {
            break;
        }
    }
    got.recv().await.unwrap();
    let (_, wire) = got.recv().await.unwrap();
    assert_eq!(wire["messages"][2]["tool_calls"][0]["id"], "call-1");
    assert_eq!(wire["messages"][3]["tool_call_id"], "call-1");
    assert_eq!(wire["messages"][4]["content"][0]["text"], "Next");
    assert!(wire.get("previous_response_id").is_none());
}

#[test]
fn configuration_infers_full_endpoints_and_keeps_plan_tokens_off_third_parties() {
    let dir = std::env::temp_dir().join(format!("sayhand-endpoint-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    for (suffix, endpoint) in [
        ("responses", Endpoint::Responses),
        ("chat/completions", Endpoint::ChatCompletions),
        ("messages", Endpoint::Messages),
        ("models/test:generateContent", Endpoint::GenerateContent),
    ] {
        std::fs::write(&path, format!("[model]\nprovider = 'proxy'\n[provider.proxy]\napi = 'openai'\nurl = 'https://example.test/v1/{suffix}'\nkey_env = 'PROXY_API_KEY'\n")).unwrap();
        let cfg = Config::load(&path, None, None).unwrap();
        assert_eq!(cfg.provider.endpoint, endpoint);
        assert!(!cfg.provider.websocket && cfg.provider.tier.is_empty());
        if matches!(endpoint, Endpoint::Messages | Endpoint::GenerateContent) {
            assert_eq!(cfg.transcriber().unwrap().key_env, "OPENAI_API_KEY");
        }
    }
    for lines in [
        "auth = 'chatgpt'",
        "endpoint = 'chat_completions'\nwebsocket = true",
        "max_output_tokens = 0",
        "url = 'https://example.test?key=do-not-log-this'",
        "key_header = 'content-length'",
        "key_header = 'invalid header'",
    ] {
        let url = if lines.starts_with("url =") {
            ""
        } else {
            "url = 'https://example.test/v1'\n"
        };
        std::fs::write(
            &path,
            format!("[model]\nprovider = 'proxy'\n[provider.proxy]\napi = 'openai'\n{url}{lines}"),
        )
        .unwrap();
        let error = Config::load(&path, None, None).unwrap_err().to_string();
        assert!(!error.contains("do-not-log-this"), "{error}");
    }
    std::fs::write(&path, "[transcribe.openai]\nurl = 'https://speech.example/v1'").unwrap();
    assert!(
        Config::load(&path, None, None)
            .unwrap()
            .transcriber()
            .unwrap()
            .streaming_model
            .is_empty()
    );
}

#[tokio::test]
async fn azure_key_headers_and_query_versions_reach_the_http_server() {
    let (url, mut got) = server(vec![("application/json", chat_tool().to_string())]).await;
    let to = Provider {
        endpoint: Endpoint::ChatCompletions,
        url: format!("{url}/openai/deployments/test/chat/completions?api-version=test-version"),
        key_header: Some("api-key".into()),
        ..Provider::default()
    };
    let response = conversation::post(
        &crate::vision::client().unwrap(),
        &to,
        &HeaderValue::from_static("Bearer test-key"),
        question().to_string().into(),
    )
    .await
    .unwrap();
    assert_eq!(response.json().await.unwrap()["output"][1]["name"], "click");
    let (head, _) = got.recv().await.unwrap();
    assert!(head.starts_with("post /openai/deployments/test/chat/completions?api-version=test-version "));
    assert!(head.contains("api-key: test-key") && !head.contains("authorization:"));
}

#[test]
fn explicit_service_tier_survives_openai_wire_conversion() {
    for ep in [Endpoint::Responses, Endpoint::ChatCompletions] {
        let body = request(ep, json!({"model":"fixture","input":"hello","service_tier":"priority"}), None).unwrap();
        assert_eq!(body["service_tier"], "priority");
        let body = request(ep, json!({"model":"fixture","input":"hello"}), None).unwrap();
        assert!(body.get("service_tier").is_none());
    }
}

#[test]
fn observed_chat_tier_survives_late_usage_without_inventing_missing_tiers() {
    let mut n = Normalizer::new(Endpoint::ChatCompletions);
    n.feed(json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],"service_tier":"default"})).unwrap();
    n.feed(json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":2}})).unwrap();
    assert_eq!(n.finish().unwrap()["service_tier"], "default");
    let mut n = Normalizer::new(Endpoint::ChatCompletions);
    n.whole(json!({"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]})).unwrap();
    assert!(n.finish().unwrap().get("service_tier").is_none());
}
