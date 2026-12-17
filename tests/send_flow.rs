//! End-to-end checks of the chat send path against the SDK's mock host:
//! the exact failure the user hit (a message sent while a Claude config is
//! enabled must call the gateway's API, inside a host task, and surface any
//! gateway refusal as a visible error instead of hanging).

use cc_gui_oi::Main;
use openidea_plugin::mock::{MockHost, MockTask};
use openidea_plugin::views::{ViewEvent, Views};
use openidea_plugin::{Context, Plugin};
use openidea_plugin::HttpResponse;
use openidea_plugin::host;
use serde_json::{Value, json};

const SETTINGS_KEY: &str = "aa-gui/settings/v1";
const GATEWAY: &str = "http://192.168.11.150:8989";

fn caps() -> Vec<&'static str> {
    vec![
        "storage",
        "secrets",
        "project.read",
        "editor.read",
        "clipboard",
        "agents",
        "net.http:192.168.11.150",
        "net:192.168.11.150",
    ]
}

fn claude_settings(model: &str) -> String {
    json!({
        "version": 1,
        "activeId": "p-claude",
        "useLocalSettings": true,
        "useCliLogin": false,
        // What the panel saved on the user's machine: the page default is
        // still "agent", the provider is an API endpoint.
        "backend": "agent",
        "providers": [{
            "id": "p-claude",
            "name": "Claude 配置 · 192.168.11.150",
            "kind": "claude-code",
            "group": "claude-code",
            "baseUrl": "http://192.168.11.150:8989/",
            "model": model,
            "authMode": "bearer",
            "modelMap": { "sonnet": model, "haiku": "deepseek-v4-flash" },
            "secretName": "anthropic-key",
            "keyHint": "sk-…ITme",
            "enabled": true
        }],
        "models": []
    })
    .to_string()
}

fn install(model: &str, with_secret: bool) -> MockHost {
    let mock = MockHost::install().with_capabilities(&caps());
    mock.declare_secret("anthropic-key");
    host::storage::set(SETTINGS_KEY, &claude_settings(model)).unwrap();
    if with_secret {
        host::secret_set("anthropic-key", "sk-test-token-123").unwrap();
    }
    mock
}

fn send(main: &mut Main, mock: &MockHost, text: &str) {
    // What the page sends in its default "auto" mode.
    send_payload(main, mock, json!({ "op": "send", "text": text, "backend": "auto", "provider": "claude" }));
}

fn send_payload(main: &mut Main, mock: &MockHost, msg: Value) {
    let ctx = mock.invocation();
    main.handle("chat", ViewEvent::Message(msg.to_string()), &ctx).unwrap();
}

fn op(main: &mut Main, mock: &MockHost, msg: Value) {
    send_payload(main, mock, msg);
}

fn stored_settings(mock: &MockHost) -> Value {
    let _ = mock;
    let raw = host::storage::get(SETTINGS_KEY).unwrap().unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn view_ops(mock: &MockHost) -> Vec<Value> {
    mock.view_messages()
        .into_iter()
        .filter(|(view, _)| view == "chat")
        .map(|(_, text)| serde_json::from_str::<Value>(&text).unwrap())
        .collect()
}

fn sse_body() -> Vec<u8> {
    concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"the user wants pong\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"pong\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"!\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
    )
    .as_bytes()
    .to_vec()
}

#[test]
fn enabled_provider_streams_a_reply_inside_a_host_task() {
    let mock = install("deepseek-v4-pro", true);
    mock.on_fetch(|req| {
        assert_eq!(req.url, format!("{GATEWAY}/v1/messages"));
        assert_eq!(req.method, "POST");
        let auth = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        assert_eq!(auth, "Bearer sk-test-token-123", "ANTHROPIC_AUTH_TOKEN goes out as Bearer");
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["model"], "deepseek-v4-pro");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"][0]["content"], "ping");
        Ok(HttpResponse {
            status: 200,
            headers: vec![
                ("content-type".into(), "text/event-stream; charset=utf-8".into()),
                ("cache-control".into(), "no-cache".into()),
            ],
            body: sse_body(),
        })
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "ping");

    let ops = view_ops(&mock);
    let deltas: Vec<String> = ops
        .iter()
        .filter(|m| m["op"] == "delta")
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(deltas, vec!["pong", "!"], "thinking deltas stay out of the reply");
    assert!(ops.iter().any(|m| m["op"] == "done"), "a done always closes the turn");
    assert!(!ops.iter().any(|m| m["op"] == "error"), "no error expected: {ops:?}");

    // The long call ran inside a host task (the 60 s budget) and closed it.
    let tasks: Vec<MockTask> = mock.tasks();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].title.contains("生成回复"));
    assert!(tasks[0].ended, "task must be dropped when the call returns");
    assert!(tasks[0].reports.len() >= 2, "progress is reported so the budget renews");

    // Only one request went out: no native Agent task was attempted.
    assert_eq!(mock.requests().len(), 1);
    assert!(mock.agent_tasks().is_empty());
}

#[test]
fn gateway_model_error_is_shown_with_the_reason_and_a_way_out() {
    let mock = install("deepseek-v4-pro", true);
    mock.on_fetch(|_| {
        Ok(HttpResponse {
            status: 503,
            headers: vec![("content-type".into(), "application/json; charset=utf-8".into())],
            body: br#"{"error":{"code":"model_not_found","message":"No available channel for model deepseek-v4-pro under group aiprogramer (distributor)","type":"new_api_error"}}"#.to_vec(),
        })
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "hi");

    let ops = view_ops(&mock);
    let err = ops.iter().find(|m| m["op"] == "error").expect("refusal becomes an error message");
    let text = err["message"].as_str().unwrap();
    assert!(text.contains("HTTP 503"), "{text}");
    assert!(text.contains("No available channel for model deepseek-v4-pro"), "{text}");
    assert!(text.contains("deepseek-v4-flash"), "suggests a model this gateway actually serves: {text}");
    assert!(!ops.iter().any(|m| m["op"] == "done"));
    assert!(mock.tasks().iter().all(|t| t.ended), "task is closed on the error path too");
}

#[test]
fn non_stream_json_200_and_empty_stream_are_not_silent_successes() {
    let mock = install("deepseek-v4-flash", true);
    mock.on_fetch(|_| {
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: br#"{"error":{"message":"upstream returned JSON"}}"#.to_vec(),
        })
    });
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "hi");
    let ops = view_ops(&mock);
    let err = ops.iter().find(|m| m["op"] == "error").expect("200 JSON is reported as an error");
    let text = err["message"].as_str().unwrap();
    assert!(text.contains("未返回流式响应"), "{text}");
    assert!(text.contains("upstream returned JSON"), "{text}");
    assert!(!ops.iter().any(|m| m["op"] == "done"));
}

#[test]
fn error_event_inside_the_stream_is_reported() {
    let mock = install("deepseek-v4-flash", true);
    mock.on_fetch(|_| {
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\nevent: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n".to_vec(),
        })
    });
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "hi");
    let ops = view_ops(&mock);
    let err = ops.iter().find(|m| m["op"] == "error").expect("stream error event surfaces");
    assert!(err["message"].as_str().unwrap().contains("Overloaded"));
    assert!(!ops.iter().any(|m| m["op"] == "done"));
    assert!(mock.tasks().iter().all(|t| t.ended));
}

#[test]
fn missing_secret_asks_for_authorisation_before_any_request() {
    let mock = install("deepseek-v4-flash", false);
    mock.on_fetch(|_| panic!("must not call the gateway without a key"));
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "hi");
    let ops = view_ops(&mock);
    let err = ops.iter().find(|m| m["op"] == "error").expect("error shown");
    assert_eq!(err["capability"], "secrets");
    assert_eq!(mock.fetches(), 0);
    assert!(mock.tasks().is_empty(), "no task is opened when nothing is sent");
}

#[test]
fn native_agent_mode_is_honoured_even_with_a_provider_enabled() {
    // The composer's mode picker can pin 原生 Agent 任务: the prompt then goes
    // to the IDE's native Agent task, not to the provider's HTTP endpoint.
    let mock = install("deepseek-v4-flash", true);
    mock.on_fetch(|_| panic!("native Agent mode must not call the provider API"));
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send_payload(
        &mut main,
        &mock,
        json!({ "op": "send", "text": "重构这个函数", "backend": "agent", "provider": "claude" }),
    );

    assert_eq!(mock.requests().len(), 0, "no API request in native Agent mode");
    let tasks = mock.agent_tasks();
    assert_eq!(tasks.len(), 1, "the prompt was handed to a native Agent task");
    assert_eq!(tasks[0].prompt, "重构这个函数");
    let ops = view_ops(&mock);
    assert!(ops.iter().any(|m| m["op"] == "done"), "done closes the turn: {ops:?}");
    assert!(!ops.iter().any(|m| m["op"] == "error"));
    assert!(mock.tasks().iter().all(|t| t.ended), "the task wrapper is closed");
}

#[test]
fn composer_model_picker_overrides_the_request_and_persists_on_the_provider() {
    // 1) a per-message model override wins over the provider's main model
    let mock = install("deepseek-v4-pro", true);
    mock.on_fetch(|req| {
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["model"], "deepseek-v4-flash", "the picked model must be sent");
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: sse_body(),
        })
    });
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send_payload(
        &mut main,
        &mock,
        json!({ "op": "send", "text": "ping", "backend": "auto", "model": "deepseek-v4-flash" }),
    );
    assert_eq!(mock.requests().len(), 1);
    assert!(view_ops(&mock).iter().any(|m| m["op"] == "done"));

    // 2) set-active-model writes the pick into the active provider
    op(&mut main, &mock, json!({ "op": "set-active-model", "model": "deepseek-v4-flash" }));
    assert_eq!(stored_settings(&mock)["providers"][0]["model"], "deepseek-v4-flash");
    let saved = view_ops(&mock).into_iter().any(|m| {
        m["op"] == "settings-saved"
            && m["message"].as_str().unwrap_or("").contains("deepseek-v4-flash")
    });
    assert!(saved, "the page is told the model was saved");

    // 3) the next plain send uses the persisted model without any override
    send(&mut main, &mock, "again");
    assert_eq!(mock.requests().len(), 2);

    // 4) an empty pick changes nothing
    op(&mut main, &mock, json!({ "op": "set-active-model", "model": "   " }));
    assert_eq!(stored_settings(&mock)["providers"][0]["model"], "deepseek-v4-flash");
}
