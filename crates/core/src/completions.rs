//! `POST /chat/completions` for OpenAI-compatible providers (OpenRouter,
//! Inworld, local servers): a [`ResponseRequest`] in and [`StreamEvent`]s
//! out, as for the Messages API (`messages.rs`), translated both ways.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::client::{Client, parse_error_body};
use crate::error::{Error, Result};
use crate::responses::{
    Completion, InputItem, MAX_CALLS, ResponseRequest, StreamEvent, ToolCall, ToolChoice, Usage, read_events,
};

/// Tags some models (Gemma, DeepSeek on some servers) wrap their reasoning
/// in inside the reply's text: opening and closing.
const THOUGHT: [(&str, &str); 2] = [("<thought>", "</thought>"), ("<think>", "</think>")];

/// Streams a reply from `client`'s provider; see [`Client::stream_response`].
pub(crate) fn stream(
    client: &Client,
    request: &ResponseRequest<'_>,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<bool> {
    let response = client.post("/chat/completions", &body(request, (client.google, client.openrouter)))?;
    let mut chunks = Chunks::default();
    let done = read_events(response, cancel, on_event, |data, on_event| chunks.data(data, on_event))?;
    // Some servers close the stream after the last chunk without `[DONE]`.
    if done || (chunks.finish.is_some() && !cancel.load(Ordering::Relaxed)) {
        let held = std::mem::take(&mut chunks.held);
        chunks.emit(&held, on_event);
        on_event(StreamEvent::Completed(chunks.completion()));
        return Ok(true);
    }
    Ok(false)
}

/// What Google's models are sent with a step's first call when it came
/// without a thought signature (one the app wrote, or one cut short): its
/// documented value for skipping the check, which would otherwise refuse the
/// call with a 400. Later calls of a step carry none, as Google sends them.
const NO_SIGNATURE: &str = "skip_thought_signature_validator";

/// The Chat Completions body for `request`: instructions become the system
/// message, and a reply's calls join its assistant message, each with what
/// the provider attached to it (`extra_content`). For `google`, a step's
/// first call without it gets [`NO_SIGNATURE`]. On `openrouter`, Claude's
/// prompt is marked for its cache (see [`cache`]) and an effort is asked for
/// in `OpenRouter`'s own words, which every model that thinks understands.
fn body(request: &ResponseRequest<'_>, (google, openrouter): (bool, bool)) -> Value {
    let mut messages: Vec<Value> =
        request.instructions.map(|text| json!({ "role": "system", "content": text })).into_iter().collect();
    for item in request.input {
        match item {
            InputItem::Message { role, text } => messages.push(json!({ "role": role, "content": text })),
            InputItem::ToolCall(made) => {
                let mut call = json!({ "id": made.call_id, "type": "function", "function": { "name": made.name, "arguments": made.arguments } });
                let first = !messages.last().is_some_and(|m| m["role"] == "assistant" && m["tool_calls"].is_array());
                match serde_json::from_str::<Value>(&made.extra) {
                    Ok(extra) if extra.is_object() => call["extra_content"] = extra,
                    _ if google && first => {
                        call["extra_content"] = json!({ "google": { "thought_signature": NO_SIGNATURE } });
                    }
                    _ => {}
                }
                match messages.last_mut() {
                    Some(last) if last["role"] == "assistant" => {
                        match last.get_mut("tool_calls").and_then(Value::as_array_mut) {
                            Some(calls) => calls.push(call),
                            None => last["tool_calls"] = json!([call]),
                        }
                    }
                    _ => messages.push(json!({ "role": "assistant", "content": null, "tool_calls": [call] })),
                }
            }
            InputItem::ToolOutput { call_id, output } => {
                messages.push(json!({ "role": "tool", "tool_call_id": call_id, "content": output }));
            }
        }
    }
    if openrouter && request.model.contains("anthropic/") {
        cache(&mut messages);
    }
    let mut body = json!({ "model": request.model, "messages": messages, "stream": true, "stream_options": { "include_usage": true } });
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } }))
            .collect();
        body["tools"] = tools.into();
    }
    if let Some(choice) = request.tool_choice {
        // Claude refuses to be made to call a tool while it thinks, there as
        // on its own API (see `messages.rs`).
        let thinks = openrouter
            && request.model.contains("anthropic/")
            && request.reasoning.is_some_and(|effort| effort != "none");
        body["tool_choice"] = match choice {
            ToolChoice::Required | ToolChoice::Function(_) if thinks => "auto".into(),
            ToolChoice::None => "none".into(),
            ToolChoice::Required => "required".into(),
            ToolChoice::Function(name) => json!({ "type": "function", "function": { "name": name } }),
        };
    }
    if let Some(effort) = request.reasoning {
        if openrouter {
            body["reasoning"] = json!({ "effort": effort });
        } else {
            body["reasoning_effort"] = effort.into();
        }
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = temperature.into();
    }
    if let Some(min_p) = request.min_p {
        body["min_p"] = min_p.into();
    }
    body
}

/// Marks what `messages` repeat from one request to the next, for a model
/// that caches only what it is told to: the system prompt, for an hour (see
/// `messages.rs`), and the conversation up to the user's message before the
/// latest, which is never followed by anything that changes.
fn cache(messages: &mut [Value]) {
    let mark = |message: &mut Value, kept: Value| {
        if let Some(text) = message["content"].as_str().filter(|text| !text.trim().is_empty()) {
            message["content"] = json!([{ "type": "text", "text": text, "cache_control": kept }]);
        }
    };
    if let Some(system) = messages.first_mut().filter(|m| m["role"] == "system") {
        mark(system, json!({ "type": "ephemeral", "ttl": "1h" }));
    }
    if let Some(before) = messages.iter_mut().rev().filter(|m| m["role"] == "user").nth(1) {
        mark(before, json!({ "type": "ephemeral" }));
    }
}

/// What the chunks of one streamed reply added up to.
#[derive(Default)]
struct Chunks {
    /// Calls by their `index` in the chunks.
    calls: Vec<(u64, ToolCall)>,
    usage: Usage,
    /// The choice's `finish_reason`, once sent.
    finish: Option<String>,
    /// Whether the text is inside a thought tag.
    thinking: bool,
    /// The end of the text so far that may begin a tag, held until the next chunk.
    held: String,
}

impl Chunks {
    /// Takes one event's data, passing on what it adds. `Ok(true)` at `[DONE]`.
    fn data(&mut self, data: &str, on_event: &mut dyn FnMut(StreamEvent)) -> Result<bool> {
        if data == "[DONE]" {
            return Ok(true);
        }
        let value: Value = serde_json::from_str(data)?;
        // OpenRouter reports failures mid-stream as a chunk holding `error`.
        if value.get("error").is_some() {
            let (code, message) = parse_error_body(data);
            return Err(Error::Response {
                code,
                message: message.unwrap_or_else(|| "The provider reported an error.".into()),
            });
        }
        if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
            let count = |path: &str| usage.pointer(path).and_then(Value::as_u64).unwrap_or(0);
            self.usage = Usage {
                input_tokens: count("/prompt_tokens"),
                output_tokens: count("/completion_tokens"),
                cached_tokens: count("/prompt_tokens_details/cached_tokens"),
                cache_write_tokens: count("/prompt_tokens_details/cache_write_tokens"),
            };
        }
        let Some(choice) = value.pointer("/choices/0") else {
            return Ok(false);
        };
        let delta = &choice["delta"];
        let text = |key: &str| delta.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        // `reasoning` is OpenRouter's name, `reasoning_content` DeepSeek's and vLLM's.
        if let Some(reasoning) = text("reasoning").or_else(|| text("reasoning_content")) {
            on_event(StreamEvent::Reasoning(reasoning));
        }
        if let Some(content) = text("content") {
            self.content(&content, on_event);
        }
        for (position, call) in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(position as u64);
            let field = |path: &str| call.pointer(path).and_then(Value::as_str).unwrap_or_default();
            // Google numbers every call of a reply 0: a new id is a new call.
            let id = field("/id");
            let same = |made: &ToolCall| id.is_empty() || made.call_id.is_empty() || made.call_id == id;
            let slot = match self.calls.iter().rposition(|(i, _)| *i == index) {
                Some(slot) if same(&self.calls[slot].1) => slot,
                _ if self.calls.len() < MAX_CALLS => {
                    self.calls.push((index, ToolCall::default()));
                    let name = field("/function/name").to_owned();
                    on_event(StreamEvent::ToolCallStarted { index: (self.calls.len() - 1) as u64, name });
                    self.calls.len() - 1
                }
                _ => continue,
            };
            let made = &mut self.calls[slot].1;
            // The id and name come once, usually in the first chunk; some servers repeat them.
            if made.call_id.is_empty() {
                field("/id").clone_into(&mut made.call_id);
            }
            // Google's thought signature, which must go back with the call.
            if let Some(extra) = call.get("extra_content").filter(|e| e.is_object() && made.extra.is_empty()) {
                made.extra = extra.to_string();
            }
            if made.name.is_empty() {
                field("/function/name").clone_into(&mut made.name);
            }
            let arguments = field("/function/arguments");
            if !arguments.is_empty() {
                made.arguments.push_str(arguments);
                on_event(StreamEvent::ToolCallDelta { index: slot as u64, delta: arguments.to_owned() });
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(reason.to_owned());
        }
        Ok(false)
    }

    /// Passes on `content` as text, and what it says inside thought tags as
    /// reasoning; a tag may be split across chunks.
    fn content(&mut self, content: &str, on_event: &mut dyn FnMut(StreamEvent)) {
        let mut rest = std::mem::take(&mut self.held) + content;
        loop {
            let tags = THOUGHT.map(|(open, close)| if self.thinking { close } else { open });
            let Some((at, len)) = tags.iter().filter_map(|tag| rest.find(tag).map(|at| (at, tag.len()))).min() else {
                // Hold back a `<` that may begin a tag; it is ASCII, so `at` is a char boundary.
                let at = rest.rfind('<').filter(|&at| tags.iter().any(|tag| tag.starts_with(&rest[at..])));
                self.held = rest.split_off(at.unwrap_or(rest.len()));
                self.emit(&rest, on_event);
                return;
            };
            self.emit(&rest[..at], on_event);
            self.thinking = !self.thinking;
            rest.drain(..at + len);
        }
    }

    /// Passes on `text` as reasoning inside a thought tag, else as text.
    fn emit(&self, text: &str, on_event: &mut dyn FnMut(StreamEvent)) {
        if !text.is_empty() {
            let text = text.to_owned();
            on_event(if self.thinking { StreamEvent::Reasoning(text) } else { StreamEvent::Text(text) });
        }
    }

    /// The finished reply.
    fn completion(&mut self) -> Completion {
        let tool_calls = std::mem::take(&mut self.calls)
            .into_iter()
            .filter(|(_, call)| !call.name.is_empty())
            .enumerate()
            .map(|(index, (_, mut call))| {
                // A result must name its call; servers that send no id get
                // one, unique in the conversation so no result is misread.
                if call.call_id.is_empty() {
                    call.call_id = format!("call_{index}_{}", crate::new_id());
                }
                call
            })
            .collect();
        let incomplete = match self.finish.as_deref() {
            Some("length") => Some("max_output_tokens".to_owned()),
            Some("content_filter") => Some("content_filter".to_owned()),
            _ => None,
        };
        Completion { usage: self.usage, tool_calls, incomplete }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::responses::{Role, ToolSpec};

    #[test]
    fn requests_translate() {
        let call = |id: &str| {
            InputItem::ToolCall(ToolCall {
                call_id: id.into(),
                name: "speak".into(),
                arguments: "{}".into(),
                extra: String::new(),
            })
        };
        let input = [
            InputItem::text(Role::User, "hi"),
            InputItem::text(Role::Assistant, "Hello."),
            call("a"),
            call("b"),
            InputItem::ToolOutput { call_id: "a".into(), output: "ok".into() },
            InputItem::ToolOutput { call_id: "b".into(), output: "ok".into() },
            call("c"),
        ];
        let schema = json!({ "type": "object" });
        let tools = [ToolSpec { name: "speak", description: "d", parameters: &schema }];
        let request = ResponseRequest {
            model: "m",
            instructions: Some("rules"),
            reasoning: Some("high"),
            input: &input,
            tools: &tools,
            tool_choice: Some(ToolChoice::Function("speak")),
            temperature: Some(1.2),
            min_p: Some(0.05),
        };
        let body = body(&request, (false, false));
        let messages = body["messages"].as_array().unwrap();
        assert!(messages[2]["tool_calls"][0].get("extra_content").is_none(), "nothing added for others");
        let roles: Vec<&str> = messages.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "tool", "assistant"]);
        assert_eq!(messages[2]["content"], "Hello.", "calls join the reply's text");
        assert_eq!(messages[2]["tool_calls"][1]["id"], "b");
        assert_eq!(messages[3]["tool_call_id"], "a");
        assert!(messages[5]["content"].is_null());
        assert_eq!(body["tools"][0]["function"]["name"], "speak");
        assert_eq!(body["tool_choice"], json!({ "type": "function", "function": { "name": "speak" } }));
        assert_eq!(body["reasoning_effort"], "high");
        assert!((body["temperature"].as_f64().unwrap() - 1.2).abs() < 1e-6);
        assert!((body["min_p"].as_f64().unwrap() - 0.05).abs() < 1e-6);
    }

    #[test]
    fn claude_on_openrouter_caches_what_repeats() {
        let input = [
            InputItem::text(Role::User, "one"),
            InputItem::text(Role::Assistant, "a"),
            InputItem::text(Role::User, "two"),
            InputItem::text(Role::Assistant, "b"),
            InputItem::text(Role::User, "three, and the notes"),
        ];
        let request = ResponseRequest {
            model: "anthropic/claude",
            instructions: Some("rules"),
            reasoning: Some("high"),
            input: &input,
            tools: &[],
            tool_choice: None,
            temperature: None,
            min_p: None,
        };
        let sent = body(&request, (false, true));
        assert_eq!(sent["messages"][0]["content"][0]["cache_control"]["ttl"], "1h");
        assert_eq!(sent["messages"][3]["content"][0]["text"], "two");
        assert_eq!(sent["messages"][3]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(sent["messages"][5]["content"], "three, and the notes", "what changes is not cached");
        assert_eq!((&sent["reasoning"]["effort"], sent.get("reasoning_effort")), (&json!("high"), None));
        // It is never made to call a tool while it thinks; others may be.
        let forced = ResponseRequest { tool_choice: Some(ToolChoice::Required), ..request };
        assert_eq!(body(&forced, (false, true))["tool_choice"], "auto");
        let calm = ResponseRequest { reasoning: None, ..forced };
        assert_eq!(body(&calm, (false, true))["tool_choice"], "required");
        let gemini = ResponseRequest { model: "google/gemini", ..forced };
        assert_eq!(body(&gemini, (false, true))["tool_choice"], "required");
        // Other models cache by themselves, and other providers know no breakpoints.
        let other = body(&ResponseRequest { model: "google/gemini", ..request }, (false, true));
        assert_eq!(other["messages"][0]["content"], "rules");
        assert_eq!(body(&request, (false, false))["messages"][0]["content"], "rules");
    }

    #[test]
    fn chunks_become_events() {
        let mut chunks = Chunks::default();
        let mut events = Vec::new();
        let mut feed = |data: &str| chunks.data(data, &mut |e| events.push(e)).unwrap();
        feed(r#"{"choices":[{"delta":{"role":"assistant","reasoning":"Hm."}}]}"#);
        feed(r#"{"choices":[{"delta":{"content":"Hi"}}]}"#);
        feed(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"speak","arguments":"{\"a\""}}]}}]}"#,
        );
        feed(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]}}]}"#);
        feed(r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"remember","arguments":"{}"}}]}}]}"#);
        feed(r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#);
        feed(
            r#"{"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":5}}}"#,
        );
        assert!(feed("[DONE]"));
        assert_eq!(events[..2], [StreamEvent::Reasoning("Hm.".into()), StreamEvent::Text("Hi".into())]);
        assert_eq!(events[2], StreamEvent::ToolCallStarted { index: 0, name: "speak".into() });
        assert_eq!(events[4], StreamEvent::ToolCallDelta { index: 0, delta: ":1}".into() });

        let done = chunks.completion();
        assert_eq!(done.usage, Usage { input_tokens: 9, output_tokens: 4, cached_tokens: 5, cache_write_tokens: 0 });
        assert_eq!(done.incomplete.as_deref(), Some("max_output_tokens"));
        assert_eq!(
            done.tool_calls[0],
            ToolCall {
                call_id: "c1".into(),
                name: "speak".into(),
                arguments: r#"{"a":1}"#.into(),
                extra: String::new()
            }
        );
        assert!(done.tool_calls[1].call_id.starts_with("call_1_"), "a call without an id gets one");
    }

    #[test]
    fn google_signatures_go_back_with_their_calls() {
        let mut chunks = Chunks::default();
        let first = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","extra_content":{"google":{"thought_signature":"SIG"}},"function":{"name":"speak","arguments":"{}"}}]}}]}"#;
        chunks.data(first, &mut |_| {}).unwrap();
        let second = r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"remember","arguments":"{}"}}]}}]}"#;
        chunks.data(second, &mut |_| {}).unwrap();
        let calls = chunks.completion().tool_calls;
        assert_eq!(calls[0].extra, r#"{"google":{"thought_signature":"SIG"}}"#);
        assert!(calls[1].extra.is_empty(), "only the first call of a step carries one");
        assert_eq!(calls[1].name, "remember");

        let input: Vec<InputItem> = calls.into_iter().map(InputItem::ToolCall).collect();
        let request = ResponseRequest {
            model: "m",
            instructions: None,
            reasoning: None,
            input: &input,
            tools: &[],
            tool_choice: None,
            temperature: None,
            min_p: None,
        };
        let sent = body(&request, (true, false));
        let sent = &sent["messages"][0]["tool_calls"];
        assert_eq!(sent[0]["extra_content"]["google"]["thought_signature"], "SIG", "sent back as received");
        assert!(sent[1].get("extra_content").is_none(), "a later call of the step: none, as Google sent it");

        // A step whose first call has none (the app wrote it) is told to skip.
        let bare = |id: &str| {
            InputItem::ToolCall(ToolCall { call_id: id.into(), name: "speak".into(), ..ToolCall::default() })
        };
        let input =
            [bare("a"), bare("b"), InputItem::ToolOutput { call_id: "a".into(), output: String::new() }, bare("c")];
        let steps = body(&ResponseRequest { input: &input, ..request }, (true, false));
        let skips = |m: usize, c: usize| {
            steps["messages"][m]["tool_calls"][c]
                .pointer("/extra_content/google/thought_signature")
                .and_then(Value::as_str)
                == Some(NO_SIGNATURE)
        };
        assert!(skips(0, 0) && !skips(0, 1) && skips(2, 0), "{steps}");
    }

    #[test]
    fn calls_sharing_an_index_stay_apart() {
        // Google numbers each call of a reply 0, telling them apart by id.
        let mut chunks = Chunks::default();
        let mut events = Vec::new();
        for (id, name, arguments) in [("a", "remember", "{\"m\""), ("", "", ":1}"), ("b", "speak", "{}")] {
            let call = json!({ "index": 0, "id": id, "function": { "name": name, "arguments": arguments } });
            let data = json!({ "choices": [{ "delta": { "tool_calls": [call] } }] }).to_string();
            chunks.data(&data, &mut |e| events.push(e)).unwrap();
        }
        let calls = chunks.completion().tool_calls;
        assert_eq!(calls.len(), 2);
        assert_eq!((calls[0].name.as_str(), calls[0].arguments.as_str()), ("remember", r#"{"m":1}"#));
        assert_eq!((calls[1].name.as_str(), calls[1].call_id.as_str()), ("speak", "b"));
        assert_eq!(events[3], StreamEvent::ToolCallStarted { index: 1, name: "speak".into() }, "{events:?}");
    }

    #[test]
    fn thought_tags_become_reasoning() {
        let mut chunks = Chunks::default();
        let mut events = Vec::new();
        for content in ["<thou", "ght>Plan.</th", "ought>Hi <b> 2<3 <", "think>x</think>!<"] {
            let data = json!({ "choices": [{ "delta": { "content": content } }] }).to_string();
            chunks.data(&data, &mut |e| events.push(e)).unwrap();
        }
        assert_eq!(chunks.held, "<", "a trailing `<` waits for the next chunk");
        let text: String =
            events.iter().filter_map(|e| if let StreamEvent::Text(t) = e { Some(t.as_str()) } else { None }).collect();
        let reasoning: String = events
            .iter()
            .filter_map(|e| if let StreamEvent::Reasoning(t) = e { Some(t.as_str()) } else { None })
            .collect();
        assert_eq!((text.as_str(), reasoning.as_str()), ("Hi <b> 2<3 !", "Plan.x"));
    }

    #[test]
    fn hostile_chunks_are_bounded() {
        let mut chunks = Chunks::default();
        let error =
            chunks.data(r#"{"error":{"code":"rate_limit_exceeded","message":"Slow down."}}"#, &mut |_| {}).unwrap_err();
        assert!(error.is_retryable() && error.to_string() == "Slow down.");
        assert!(chunks.data("{", &mut |_| {}).is_err());
        let many: Vec<String> = (0..100).map(|i| format!(r#"{{"index":{i},"function":{{"name":"x"}}}}"#)).collect();
        let data = format!(r#"{{"choices":[{{"delta":{{"tool_calls":[{}]}}}}]}}"#, many.join(","));
        chunks.data(&data, &mut |_| {}).unwrap();
        assert_eq!(chunks.calls.len(), MAX_CALLS);
        let huge = r#"{"choices":[{"delta":{"tool_calls":[{"index":18446744073709551615,"function":{"name":"x"}}]}}]}"#;
        assert!(chunks.data(huge, &mut |_| {}).is_ok(), "an absurd index allocates nothing");
    }
}
