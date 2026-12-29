//! Third-party wire formats. Inside SayHand, requests and events use the Responses format.
//! Translation happens at the HTTP boundary, including locally retained conversation history.
use anyhow::{Context, Result, bail};
use futures_util::{Stream, StreamExt};
use reqwest::{
    RequestBuilder, StatusCode, Url,
    header::{HeaderMap, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    #[default]
    Responses,
    #[serde(alias = "chat/completions", alias = "chat")]
    ChatCompletions,
    #[serde(alias = "anthropic")]
    Messages,
    #[serde(alias = "gemini", alias = "generateContent")]
    GenerateContent,
}

impl Endpoint {
    pub fn name(self) -> &'static str {
        match self {
            Self::Responses => "responses",
            Self::ChatCompletions => "chat_completions",
            Self::Messages => "messages",
            Self::GenerateContent => "generate_content",
        }
    }

    pub fn authorize(self, request: RequestBuilder, auth: &HeaderValue, key_header: Option<&str>) -> RequestBuilder {
        let request = if let Some(header) = key_header.or(match self {
            Self::Messages => Some("x-api-key"),
            Self::GenerateContent => Some("x-goog-api-key"),
            _ => None,
        }) {
            let mut key = HeaderValue::from_bytes(auth.as_bytes().strip_prefix(b"Bearer ").unwrap_or(auth.as_bytes()))
                .expect("part of a valid header");
            key.set_sensitive(true);
            request.header(header, key)
        } else {
            request.header("authorization", auth.clone())
        };
        if self == Self::Messages {
            request.header("anthropic-version", "2023-06-01")
        } else {
            request
        }
    }

    pub fn from_url(url: &str) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        let path = url.path().trim_end_matches('/');
        if path.ends_with("/chat/completions") {
            Some(Self::ChatCompletions)
        } else if path.ends_with("/responses") {
            Some(Self::Responses)
        } else if path.ends_with("/messages") {
            Some(Self::Messages)
        } else if path.ends_with(":generateContent") || path.ends_with(":streamGenerateContent") {
            Some(Self::GenerateContent)
        } else {
            None
        }
    }

    pub fn url(self, base: &str, model: &str, stream: bool) -> String {
        match self {
            Self::Responses => at(base, "responses"),
            Self::ChatCompletions => at(base, "chat/completions"),
            Self::Messages => at(base, "messages"),
            Self::GenerateContent => {
                let mut url = Url::parse(&at(base, "models")).expect("validated API URL");
                let method = if stream { "streamGenerateContent" } else { "generateContent" };
                // A model name is one URL segment, never a path or query supplied by the model.
                url.path_segments_mut()
                    .expect("HTTP URL")
                    .push(&format!("{}:{method}", model.trim_start_matches("models/")));
                let query: Vec<_> = url
                    .query_pairs()
                    .filter(|(k, _)| k != "alt")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                url.set_query(None);
                url.query_pairs_mut().extend_pairs(query);
                if stream {
                    url.query_pairs_mut().append_pair("alt", "sse");
                }
                url.to_string().trim_end_matches('?').into()
            }
        }
    }
}

/// Accept a base URL or a full endpoint. Keep gateway prefixes and non-secret query parameters.
/// Version prefixes explicitly written by the user are preserved, without appending a second v1.
pub fn at(base: &str, path: &str) -> String {
    let Ok(mut url) = Url::parse(base.trim()) else {
        return format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'));
    };
    let mut root = url.path().trim_end_matches('/').to_string();
    if root.ends_with(":generateContent") || root.ends_with(":streamGenerateContent") {
        if let Some(i) = root.rfind("/models/") {
            root.truncate(i);
        }
    } else {
        for suffix in [
            "/audio/transcriptions",
            "/chat/completions",
            "/realtime/calls",
            "/v1/tools/asr",
            "/responses",
            "/messages",
            "/realtime",
            "/models",
        ] {
            if let Some(prefix) = root.strip_suffix(suffix) {
                root = prefix.into();
                break;
            }
        }
    }
    let mut path = path.trim_start_matches('/');
    if root.ends_with("/v1") && path.starts_with("v1/") {
        path = &path[3..];
    }
    url.set_path(&format!("{root}/{path}"));
    url.set_fragment(None);
    url.to_string()
}

pub fn validate_url(url: &str) -> Result<(), String> {
    let url = Url::parse(url).map_err(|_| "url 应为有效的 http:// 或 https:// 地址".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("url 应以 https:// 或 http:// 开头并包含主机名".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query_pairs().any(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "key" | "api_key" | "api-key" | "token" | "access_token"
            )
        })
    {
        return Err("url 不能包含凭据；请用 key_env 指定 API key 的环境变量".into());
    }
    if url.fragment().is_some() {
        return Err("url 不能包含 # 片段".into());
    }
    Ok(())
}

/// Group Responses items into chat turns before choosing a wire format.
fn turns(body: &Value) -> Vec<Value> {
    let mut out = vec![];
    if let Some(text) = body["input"].as_str() {
        return vec![json!({"role": "user", "content": [{"type": "input_text", "text": text}]})];
    }
    for item in body["input"].as_array().into_iter().flatten() {
        match item["type"].as_str().unwrap_or("message") {
            "configuration_update" | "reasoning" => {}
            "function_call" => {
                if !out.last().is_some_and(|v: &Value| v["role"] == "assistant") {
                    out.push(json!({"role": "assistant", "content": []}));
                }
                let turn = out.last_mut().unwrap();
                if turn.get("tool_calls").is_none() {
                    turn["tool_calls"] = json!([]);
                }
                turn["tool_calls"].as_array_mut().unwrap().push(item.clone());
            }
            "function_call_output" => out.push(json!({"role": "tool", "call_id": item["call_id"], "content": item["output"]})),
            _ if item["role"].is_string() => {
                let mut item = item.clone();
                if let Some(text) = item["content"].as_str() {
                    item["content"] = json!([{"type": "input_text", "text": text}]);
                }
                out.push(item);
            }
            _ => {}
        }
    }
    out
}

fn text_parts(turn: &Value) -> String {
    turn["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["text"].as_str())
        .collect()
}

fn arguments(call: &Value) -> Result<Value> {
    match call["arguments"].as_str() {
        Some(s) => serde_json::from_str(s).context("工具调用参数不是有效 JSON"),
        None => Ok(json!({})),
    }
}

fn image(part: &Value) -> Result<(&str, &str)> {
    let url = part["image_url"].as_str().context("截图缺少 image_url")?;
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .context("该端点需要 base64 图片")?;
    Ok((mime, data))
}

pub fn request(endpoint: Endpoint, mut body: Value, max_tokens: Option<u32>) -> Result<Value> {
    if endpoint == Endpoint::Responses {
        if body["reasoning"]["effort"] == "" {
            body.as_object_mut().unwrap().remove("reasoning");
        }
        if body.get("max_output_tokens").is_none()
            && let Some(n) = max_tokens
        {
            body["max_output_tokens"] = json!(n);
        }
        return Ok(body);
    }
    let turns = turns(&body);
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    let max = body["max_output_tokens"].as_u64().or(max_tokens.map(u64::from));
    let mut out = json!({"model": body["model"], "stream": body["stream"].as_bool().unwrap_or(false)});
    match endpoint {
        Endpoint::ChatCompletions => {
            if let Some(tier) = body["service_tier"].as_str().filter(|s| !s.is_empty()) {
                out["service_tier"] = json!(tier);
            }
            let mut messages = vec![];
            if let Some(s) = body["instructions"].as_str().filter(|s| !s.is_empty()) {
                messages.push(json!({"role": "system", "content": s}));
            }
            for turn in turns {
                if turn["role"] == "tool" {
                    messages.push(json!({"role": "tool", "tool_call_id": turn["call_id"], "content": turn["content"]}));
                    continue;
                }
                let content: Vec<_> = turn["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| match p["type"].as_str() {
                        Some("input_text" | "output_text" | "text") => Some(json!({"type": "text", "text": p["text"]})),
                        Some("input_image") => Some(json!({"type": "image_url", "image_url": {"url": p["image_url"]}})),
                        _ => None,
                    })
                    .collect();
                let mut message = json!({"role": turn["role"], "content": content});
                // Assistant text is a string on older compatible servers.
                if turn["role"] == "assistant" {
                    message["content"] = json!(text_parts(&turn));
                }
                if let Some(calls) = turn["tool_calls"].as_array() {
                    message["tool_calls"] = json!(calls.iter().map(|c| json!({"id": c["call_id"], "type": "function", "function": {"name": c["name"], "arguments": c["arguments"]}})).collect::<Vec<_>>());
                }
                if let Some(r) = turn["provider_data"]["reasoning_content"].as_str() {
                    message["reasoning_content"] = json!(r);
                }
                messages.push(message);
            }
            out["messages"] = json!(messages);
            if !tools.is_empty() {
                out["tools"] = json!(tools.iter().map(|t| json!({"type": "function", "function": {"name": t["name"], "description": t["description"], "parameters": t["parameters"]}})).collect::<Vec<_>>());
                if !body["tool_choice"].is_null() {
                    out["tool_choice"] = body["tool_choice"].clone();
                }
            }
            if let Some(n) = max {
                let model = body["model"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("");
                let reasoning_model = ["o1", "o3", "o4"]
                    .iter()
                    .any(|p| model == *p || model.starts_with(&format!("{p}-")))
                    || model
                        .strip_prefix("gpt-")
                        .and_then(|m| m.split(['-', '.']).next()?.parse::<u32>().ok())
                        .is_some_and(|major| major >= 5);
                out[if reasoning_model { "max_completion_tokens" } else { "max_tokens" }] = json!(n);
            }
            if out["stream"] == true {
                out["stream_options"] = json!({"include_usage": true});
            }
            if let Some(n) = body["top_logprobs"].as_u64() {
                out["logprobs"] = json!(true);
                out["top_logprobs"] = json!(n);
            }
            if let Some(e) = body["reasoning"]["effort"].as_str().filter(|s| !matches!(*s, "" | "none")) {
                out["reasoning_effort"] = json!(e);
            }
        }
        Endpoint::Messages => {
            out["max_tokens"] = json!(max.unwrap_or(8192));
            if !body["instructions"].is_null() {
                out["system"] = body["instructions"].clone();
            }
            let mut messages: Vec<Value> = vec![];
            for turn in turns {
                let role = if turn["role"] == "assistant" { "assistant" } else { "user" };
                let mut content = vec![];
                if turn["role"] == "tool" {
                    content.push(json!({"type": "tool_result", "tool_use_id": turn["call_id"], "content": turn["content"]}));
                } else {
                    content.extend(turn["provider_data"]["anthropic"].as_array().into_iter().flatten().cloned());
                    for p in turn["content"].as_array().into_iter().flatten() {
                        if let Some(s) = p["text"].as_str().filter(|s| !s.is_empty()) {
                            content.push(json!({"type": "text", "text": s}));
                        } else if p["type"] == "input_image" {
                            let (mime, data) = image(p)?;
                            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}));
                        }
                    }
                    for c in turn["tool_calls"].as_array().into_iter().flatten() {
                        content.push(json!({"type": "tool_use", "id": c["call_id"], "name": c["name"], "input": arguments(c)?}));
                    }
                }
                if content.is_empty() {
                    continue;
                }
                if let Some(last) = messages.last_mut().filter(|last| last["role"] == role) {
                    last["content"].as_array_mut().unwrap().extend(content);
                } else {
                    messages.push(json!({"role": role, "content": content}));
                }
            }
            out["messages"] = json!(messages);
            if !tools.is_empty() {
                out["tools"] = json!(
                    tools
                        .iter()
                        .map(|t| json!({"name": t["name"], "description": t["description"], "input_schema": t["parameters"]}))
                        .collect::<Vec<_>>()
                );
                out["tool_choice"] = json!({"type": if body["tool_choice"] == "required" { "any" } else { "auto" }});
            }
        }
        Endpoint::GenerateContent => {
            out = json!({});
            if let Some(s) = body["instructions"].as_str() {
                out["systemInstruction"] = json!({"parts": [{"text": s}]});
            }
            let mut contents: Vec<Value> = vec![];
            let mut names = BTreeMap::new();
            for turn in turns {
                let role = if turn["role"] == "assistant" { "model" } else { "user" };
                let mut parts = vec![];
                if turn["role"] == "tool" {
                    let name = names
                        .get(turn["call_id"].as_str().unwrap_or(""))
                        .context("工具结果没有对应的函数调用")?;
                    parts.push(json!({"functionResponse": {"id": turn["call_id"], "name": name, "response": {"result": turn["content"]}}}));
                } else {
                    parts.extend(turn["provider_data"]["gemini"].as_array().into_iter().flatten().cloned());
                    for p in turn["content"].as_array().into_iter().flatten() {
                        if let Some(s) = p["text"].as_str().filter(|s| !s.is_empty()) {
                            parts.push(json!({"text": s}));
                        } else if p["type"] == "input_image" {
                            let (mime, data) = image(p)?;
                            parts.push(json!({"inlineData": {"mimeType": mime, "data": data}}));
                        }
                    }
                    for c in turn["tool_calls"].as_array().into_iter().flatten() {
                        names.insert(c["call_id"].as_str().unwrap_or("").to_string(), c["name"].clone());
                        let mut part = json!({"functionCall": {"id": c["call_id"], "name": c["name"], "args": arguments(c)?}});
                        if let Some(s) = c["provider_data"]["thoughtSignature"].as_str() {
                            part["thoughtSignature"] = json!(s);
                        }
                        parts.push(part);
                    }
                }
                if parts.is_empty() {
                    continue;
                }
                if let Some(last) = contents.last_mut().filter(|last| last["role"] == role) {
                    last["parts"].as_array_mut().unwrap().extend(parts);
                } else {
                    contents.push(json!({"role": role, "parts": parts}));
                }
            }
            out["contents"] = json!(contents);
            if let Some(n) = max {
                out["generationConfig"] = json!({"maxOutputTokens": n});
            }
            if !tools.is_empty() {
                out["tools"] = json!([{"functionDeclarations": tools.iter().map(|t| json!({"name": t["name"], "description": t["description"], "parametersJsonSchema": t["parameters"]})).collect::<Vec<_>>()}]);
                out["toolConfig"] =
                    json!({"functionCallingConfig": {"mode": if body["tool_choice"] == "required" { "ANY" } else { "AUTO" }}});
            }
        }
        Endpoint::Responses => unreachable!(),
    }
    Ok(out)
}

pub type Events = Pin<Box<dyn Stream<Item = Result<Value>> + Send>>;

pub struct Response {
    raw: reqwest::Response,
    endpoint: Endpoint,
}

impl Response {
    pub fn new(raw: reqwest::Response, endpoint: Endpoint) -> Self {
        Self { raw, endpoint }
    }
    pub fn status(&self) -> StatusCode {
        self.raw.status()
    }
    pub fn headers(&self) -> &HeaderMap {
        self.raw.headers()
    }
    pub async fn text(self) -> reqwest::Result<String> {
        self.raw.text().await
    }
    pub async fn json(self) -> Result<Value> {
        let value: Value = self.raw.json().await?;
        if self.endpoint == Endpoint::Responses {
            return Ok(value);
        }
        let mut normal = Normalizer::new(self.endpoint);
        normal.whole(value)?;
        normal.done_calls();
        let answer = normal.finish()?;
        if answer["status"] != "completed" {
            bail!("{}", answer["error"]);
        }
        Ok(answer)
    }
    pub fn events(self) -> Events {
        let json = self
            .raw
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
        let state = EventState {
            stream: Box::pin(self.raw.bytes_stream()),
            sse: Sse::default(),
            normal: Normalizer::new(self.endpoint),
            queue: VecDeque::new(),
            eof: false,
            ended: false,
            json,
        };
        Box::pin(futures_util::stream::try_unfold(state, |mut s| async move {
            loop {
                if let Some(v) = s.queue.pop_front() {
                    return Ok(Some((v, s)));
                }
                if s.ended {
                    return Ok(None);
                }
                if !s.json {
                    if let Some(data) = s.sse.next(s.eof)? {
                        if data.trim() == "[DONE]" {
                            s.eof = true;
                        } else {
                            let v = serde_json::from_str(&data).context("无法读取流式 API 响应")?;
                            s.queue.extend(s.normal.feed(v)?);
                            continue;
                        }
                    }
                }
                if s.eof {
                    if s.json {
                        let v = serde_json::from_slice(&s.sse.buf).context("无法读取 API 响应")?;
                        if s.normal.endpoint == Endpoint::Responses {
                            s.queue.extend(response_events(&v));
                            s.ended = true;
                            continue;
                        }
                        s.queue.extend(s.normal.whole(v)?);
                    }
                    if s.normal.endpoint != Endpoint::Responses {
                        s.queue.extend(s.normal.done_calls());
                        let answer = s.normal.finish()?;
                        let kind = match answer["status"].as_str() {
                            Some("completed") => "response.completed",
                            Some("incomplete") => "response.incomplete",
                            _ => "response.failed",
                        };
                        s.queue.push_back(json!({"type": kind, "response": answer}));
                    }
                    s.ended = true;
                    continue;
                }
                match s.stream.next().await {
                    Some(chunk) => {
                        s.sse.buf.extend_from_slice(&chunk?);
                        if s.sse.buf.len() > 16 * 1024 * 1024 {
                            bail!("API 响应片段过大");
                        }
                    }
                    None => s.eof = true,
                }
            }
        }))
    }
}

struct EventState {
    stream: Pin<Box<dyn Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    sse: Sse,
    normal: Normalizer,
    queue: VecDeque<Value>,
    eof: bool,
    ended: bool,
    json: bool,
}

#[derive(Default)]
struct Sse {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl Sse {
    fn next(&mut self, eof: bool) -> Result<Option<String>> {
        loop {
            let end = match self.buf.iter().position(|&b| b == b'\n') {
                Some(i) => i + 1,
                None if eof && !self.buf.is_empty() => self.buf.len(),
                _ => {
                    return Ok(if eof && !self.data.is_empty() {
                        Some(std::mem::take(&mut self.data).join("\n"))
                    } else {
                        None
                    });
                }
            };
            let line: Vec<_> = self.buf.drain(..end).collect();
            let line = std::str::from_utf8(&line)
                .context("流式 API 响应不是 UTF-8")?
                .trim_end_matches(['\r', '\n'])
                .trim_start_matches('\u{feff}');
            if line.is_empty() {
                if !self.data.is_empty() {
                    return Ok(Some(std::mem::take(&mut self.data).join("\n")));
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data.push(data.strip_prefix(' ').unwrap_or(data).into());
            }
        }
    }
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    args: String,
    started: bool,
    done: bool,
    signature: Option<String>,
}

struct Normalizer {
    endpoint: Endpoint,
    id: String,
    calls: BTreeMap<u64, Call>,
    text: String,
    logprobs: Value,
    reasoning: String,
    anthropic: BTreeMap<u64, Value>,
    gemini: Vec<Value>,
    usage: Value,
    service_tier: Option<String>,
    stop: Option<String>,
}

impl Normalizer {
    fn new(endpoint: Endpoint) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            endpoint,
            id: format!("sayhand-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            calls: BTreeMap::new(),
            text: String::new(),
            logprobs: json!([]),
            reasoning: String::new(),
            anthropic: BTreeMap::new(),
            gemini: vec![],
            usage: json!({}),
            service_tier: None,
            stop: None,
        }
    }
    fn call(&mut self, index: u64, id: Option<&str>, name: Option<&str>, args: &str) -> Vec<Value> {
        let c = self.calls.entry(index).or_default();
        if let Some(id) = id.filter(|id| *id != c.id) {
            c.id.push_str(id);
        }
        if let Some(name) = name {
            c.name.push_str(name);
        }
        let mut events = vec![];
        c.args.push_str(args);
        if !c.started && !c.name.is_empty() && !c.args.is_empty() {
            if c.id.is_empty() {
                c.id = format!("{}-call-{index}", self.id);
            }
            c.started = true;
            events.push(json!({"type": "response.output_item.added", "item": {"type": "function_call", "id": c.id, "call_id": c.id, "name": c.name, "arguments": ""}}));
            events.push(json!({"type": "response.function_call_arguments.delta", "item_id": c.id, "delta": c.args}));
        } else if c.started && !args.is_empty() {
            events.push(json!({"type": "response.function_call_arguments.delta", "item_id": c.id, "delta": args}));
        }
        events
    }
    fn done_calls(&mut self) -> Vec<Value> {
        let mut events = vec![];
        for (index, c) in &mut self.calls {
            if c.done {
                continue;
            }
            if c.id.is_empty() {
                c.id = format!("{}-call-{index}", self.id);
            }
            if !c.started {
                events.push(json!({"type": "response.output_item.added", "item": {"type": "function_call", "id": c.id, "call_id": c.id, "name": c.name, "arguments": ""}}));
            }
            if c.args.is_empty() {
                c.args = "{}".into();
            }
            events.push(json!({"type": "response.function_call_arguments.done", "item_id": c.id, "arguments": c.args}));
            c.done = true;
        }
        events
    }
    fn feed(&mut self, value: Value) -> Result<Vec<Value>> {
        if self.endpoint == Endpoint::Responses {
            return Ok(vec![value]);
        }
        if !value["error"].is_null() {
            bail!("API: {}", value["error"].to_string().chars().take(300).collect::<String>());
        }
        let mut events = vec![];
        match self.endpoint {
            Endpoint::ChatCompletions => {
                // Billing/status must report the provider's observed tier, not just the requested tier.
                if let Some(tier) = value["service_tier"].as_str().filter(|s| !s.is_empty()) {
                    self.service_tier = Some(tier.to_string());
                }
                let choice = &value["choices"][0];
                let delta = &choice["delta"];
                if let Some(s) = delta["content"].as_str() {
                    self.text.push_str(s);
                    events.push(json!({"type": "response.output_text.delta", "delta": s}));
                }
                if let Some(s) = delta["reasoning_content"].as_str() {
                    self.reasoning.push_str(s);
                    events.push(json!({"type": "response.reasoning_text.delta", "delta": s}));
                }
                for c in delta["tool_calls"].as_array().into_iter().flatten() {
                    events.extend(self.call(
                        c["index"].as_u64().unwrap_or(0),
                        c["id"].as_str(),
                        c["function"]["name"].as_str(),
                        c["function"]["arguments"].as_str().unwrap_or(""),
                    ));
                }
                if let Some(probs) = choice["logprobs"]["content"].as_array() {
                    self.logprobs.as_array_mut().unwrap().extend(probs.iter().cloned());
                }
                if let Some(s) = choice["finish_reason"].as_str() {
                    self.stop = Some(s.into());
                    events.extend(self.done_calls());
                }
                if value["usage"].is_object() {
                    let u = &value["usage"];
                    self.usage = json!({"input_tokens": u["prompt_tokens"], "output_tokens": u["completion_tokens"], "input_tokens_details": {"cached_tokens": u["prompt_tokens_details"]["cached_tokens"].as_u64().or(u["prompt_cache_hit_tokens"].as_u64()).unwrap_or(0)}, "output_tokens_details": {"reasoning_tokens": u["completion_tokens_details"]["reasoning_tokens"]}});
                }
            }
            Endpoint::Messages => {
                match value["type"].as_str().unwrap_or("") {
                    "message_start" => self.anthropic_usage(&value["message"]["usage"]),
                    "content_block_start" => {
                        let (i, block) = (value["index"].as_u64().unwrap_or(0), &value["content_block"]);
                        match block["type"].as_str().unwrap_or("") {
                            "tool_use" => {
                                let args = block["input"]
                                    .as_object()
                                    .filter(|v| !v.is_empty())
                                    .map(|_| block["input"].to_string())
                                    .unwrap_or_default();
                                events.extend(self.call(i, block["id"].as_str(), block["name"].as_str(), &args));
                            }
                            "thinking" | "redacted_thinking" => {
                                self.anthropic.insert(i, block.clone());
                            }
                            "text" => {
                                if let Some(s) = block["text"].as_str() {
                                    self.text.push_str(s);
                                }
                            }
                            _ => {}
                        }
                    }
                    "content_block_delta" => {
                        let (i, delta) = (value["index"].as_u64().unwrap_or(0), &value["delta"]);
                        match delta["type"].as_str().unwrap_or("") {
                            "input_json_delta" => events.extend(self.call(i, None, None, delta["partial_json"].as_str().unwrap_or(""))),
                            "text_delta" => {
                                let s = delta["text"].as_str().unwrap_or("");
                                self.text.push_str(s);
                                events.push(json!({"type": "response.output_text.delta", "delta": s}));
                            }
                            "thinking_delta" | "signature_delta" => {
                                let key = if delta["type"] == "thinking_delta" {
                                    "thinking"
                                } else {
                                    "signature"
                                };
                                let block = self
                                    .anthropic
                                    .entry(i)
                                    .or_insert_with(|| json!({"type": "thinking", "thinking": "", "signature": ""}));
                                let text = format!("{}{}", block[key].as_str().unwrap_or(""), delta[key].as_str().unwrap_or(""));
                                block[key] = json!(text);
                                if key == "thinking" {
                                    events.push(json!({"type": "response.reasoning_text.delta", "delta": delta[key]}));
                                }
                            }
                            _ => {}
                        }
                    }
                    "content_block_stop" => {
                        // One tool block is complete; later tools may still be streaming.
                        let i = value["index"].as_u64().unwrap_or(0);
                        if self.calls.contains_key(&i) {
                            events.extend(self.done_calls());
                        }
                    }
                    "message_delta" => {
                        self.stop = value["delta"]["stop_reason"].as_str().map(String::from);
                        self.anthropic_usage(&value["usage"]);
                    }
                    _ => {}
                }
            }
            Endpoint::GenerateContent => {
                let candidate = &value["candidates"][0];
                for p in candidate["content"]["parts"].as_array().into_iter().flatten() {
                    if let Some(c) = p.get("functionCall") {
                        let index = self.calls.len() as u64;
                        events.extend(self.call(
                            index,
                            c["id"].as_str(),
                            c["name"].as_str(),
                            &c.get("args").cloned().unwrap_or(json!({})).to_string(),
                        ));
                        self.calls.get_mut(&index).unwrap().signature = p["thoughtSignature"].as_str().map(String::from);
                        events.extend(self.done_calls());
                    } else if p["thought"] == true || p.get("thoughtSignature").is_some() {
                        self.gemini.push(p.clone());
                        if let Some(s) = p["text"].as_str() {
                            events.push(json!({"type": "response.reasoning_text.delta", "delta": s}));
                        }
                    } else if let Some(s) = p["text"].as_str() {
                        self.text.push_str(s);
                        events.push(json!({"type": "response.output_text.delta", "delta": s}));
                    }
                }
                if let Some(s) = candidate["finishReason"].as_str() {
                    self.stop = Some(s.into());
                }
                if let Some(reason) = value["promptFeedback"]["blockReason"].as_str() {
                    self.stop = Some(reason.into());
                }
                if value["usageMetadata"].is_object() {
                    let u = &value["usageMetadata"];
                    self.usage = json!({"input_tokens": u["promptTokenCount"], "output_tokens": u["candidatesTokenCount"].as_u64().unwrap_or(0) + u["thoughtsTokenCount"].as_u64().unwrap_or(0), "input_tokens_details": {"cached_tokens": u["cachedContentTokenCount"]}, "output_tokens_details": {"reasoning_tokens": u["thoughtsTokenCount"]}});
                }
            }
            Endpoint::Responses => unreachable!(),
        }
        Ok(events)
    }
    fn anthropic_usage(&mut self, u: &Value) {
        if !u.is_object() {
            return;
        }
        for key in [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ] {
            if let Some(n) = u[key].as_u64() {
                self.usage[key] = json!(n);
            }
        }
    }
    fn whole(&mut self, value: Value) -> Result<Vec<Value>> {
        if !value["error"].is_null() {
            bail!("API: {}", value["error"].to_string().chars().take(300).collect::<String>());
        }
        match self.endpoint {
            Endpoint::ChatCompletions => {
                if !value["choices"].as_array().is_some_and(|c| !c.is_empty()) {
                    bail!("Chat Completions 响应缺少 choices");
                }
                let mut value = value;
                value["choices"][0]["delta"] = value["choices"][0]["message"].clone();
                if let Some(calls) = value["choices"][0]["delta"]["tool_calls"].as_array_mut() {
                    for (i, c) in calls.iter_mut().enumerate() {
                        c["index"] = json!(i);
                    }
                }
                self.feed(value)
            }
            Endpoint::Messages => {
                if !value["error"].is_null() {
                    bail!("API: {}", value["error"]);
                }
                self.anthropic_usage(&value["usage"]);
                self.stop = value["stop_reason"].as_str().map(String::from);
                let mut events = vec![];
                for (i, block) in value["content"].as_array().into_iter().flatten().enumerate() {
                    events.extend(self.feed(json!({"type": "content_block_start", "index": i, "content_block": block}))?);
                }
                Ok(events)
            }
            Endpoint::GenerateContent => self.feed(value),
            Endpoint::Responses => Ok(response_events(&value)),
        }
    }
    fn finish(&self) -> Result<Value> {
        let stop = self.stop.as_deref().context("连接提前结束：API 未返回完成原因")?;
        let status = match (self.endpoint, stop) {
            (Endpoint::ChatCompletions, "stop" | "tool_calls" | "function_call")
            | (Endpoint::Messages, "end_turn" | "tool_use" | "stop_sequence")
            | (Endpoint::GenerateContent, "STOP") => "completed",
            (_, "length" | "max_tokens" | "MAX_TOKENS" | "model_context_window_exceeded") => "incomplete",
            _ => "failed",
        };
        let mut usage = self.usage.clone();
        if self.endpoint == Endpoint::Messages {
            let n = |k: &str| self.usage[k].as_u64().unwrap_or(0);
            usage = json!({"input_tokens": n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"), "output_tokens": n("output_tokens"), "input_tokens_details": {"cached_tokens": n("cache_read_input_tokens"), "cache_write_tokens": n("cache_creation_input_tokens")}});
        }
        let mut output = vec![
            json!({"type": "message", "role": "assistant", "content": if self.text.is_empty() { vec![] } else { vec![json!({"type": "output_text", "text": self.text, "logprobs": self.logprobs})] },
            "provider_data": {"reasoning_content": self.reasoning, "anthropic": self.anthropic.values().collect::<Vec<_>>(), "gemini": self.gemini}}),
        ];
        output.extend(self.calls.values().map(|c| json!({"type": "function_call", "id": c.id, "call_id": c.id, "name": c.name, "arguments": if c.args.is_empty() { "{}" } else { &c.args }, "provider_data": {"thoughtSignature": c.signature}})));
        let mut answer = json!({"id": self.id, "status": status, "output": output, "usage": usage, "error": if status == "completed" { Value::Null } else { json!({"message": format!("API completion: {stop}")}) }});
        if let Some(tier) = &self.service_tier {
            answer["service_tier"] = json!(tier);
        }
        Ok(answer)
    }
}

/// Some proxies return JSON even though a stream was requested.
fn response_events(value: &Value) -> Vec<Value> {
    let mut events = vec![];
    for item in value["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "function_call")
    {
        events.push(json!({"type": "response.output_item.added", "item": item}));
        events.push(json!({"type": "response.function_call_arguments.done", "item_id": item["id"], "arguments": item["arguments"]}));
    }
    let kind = match value["status"].as_str() {
        Some("completed") => "response.completed",
        Some("incomplete") => "response.incomplete",
        _ => "response.failed",
    };
    events.push(json!({"type": kind, "response": value}));
    events
}

#[cfg(test)]
mod tests;
