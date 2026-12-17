//! End-to-end checks of the chat send path against the SDK's mock host:
//! the exact failure the user hit (a message sent while a Claude config is
//! enabled must call the gateway's API, inside a host task, and surface any
//! gateway refusal as a visible error instead of hanging) and the coding
//! loop, where AA GUI itself reads / searches / writes project files.

use cc_gui_oi::Main;
use openidea_plugin::HttpResponse;
use openidea_plugin::host;
use openidea_plugin::mock::{MockHost, MockTask};
use openidea_plugin::views::{ViewEvent, Views};
use openidea_plugin::{Context, Location, Plugin, Position, Range, TextMatch, TextSearch};
use serde_json::{Value, json};

const SETTINGS_KEY: &str = "aa-gui/settings/v1";
const GATEWAY: &str = "http://192.168.11.150:8989";

fn caps() -> Vec<&'static str> {
    vec![
        "storage",
        "secrets",
        "project.read",
        "project.write",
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

fn install_with(model: &str, with_secret: bool, caps: &[&str]) -> MockHost {
    let mock = MockHost::install().with_capabilities(caps);
    mock.declare_secret("anthropic-key");
    host::storage::set(SETTINGS_KEY, &claude_settings(model)).unwrap();
    if with_secret {
        host::secret_set("anthropic-key", "sk-test-token-123").unwrap();
    }
    mock
}

fn install(model: &str, with_secret: bool) -> MockHost {
    install_with(model, with_secret, &caps())
}

/// Default page mode (`auto`): the plugin decides.
fn send(main: &mut Main, mock: &MockHost, text: &str) {
    send_payload(main, mock, json!({ "op": "send", "text": text, "backend": "auto", "provider": "claude" }));
}

/// Route B: plain streaming chat (对话模式).
fn send_chat(main: &mut Main, mock: &MockHost, text: &str) {
    send_payload(main, mock, json!({ "op": "send", "text": text, "backend": "api", "provider": "claude" }));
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

fn deltas(ops: &[Value]) -> String {
    ops.iter()
        .filter(|m| m["op"] == "delta")
        .map(|m| m["text"].as_str().unwrap_or("").to_string())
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

/// A non-streaming Anthropic answer carrying `text` as its only text block.
fn json_answer(text: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".into(), "application/json; charset=utf-8".into())],
        body: json!({ "content": [{ "type": "text", "text": text }], "stop_reason": "end_turn" })
            .to_string()
            .into_bytes(),
    }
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
    send_chat(&mut main, &mock, "ping");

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
    send_chat(&mut main, &mock, "hi");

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
    send_chat(&mut main, &mock, "hi");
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
    send_chat(&mut main, &mock, "hi");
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
    send_chat(&mut main, &mock, "hi");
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
        json!({ "op": "send", "text": "ping", "backend": "api", "model": "deepseek-v4-flash" }),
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

    // 3) the next plain chat send uses the persisted model without any override
    send_chat(&mut main, &mock, "again");
    assert_eq!(mock.requests().len(), 2);

    // 4) an empty pick changes nothing
    op(&mut main, &mock, json!({ "op": "set-active-model", "model": "   " }));
    assert_eq!(stored_settings(&mock)["providers"][0]["model"], "deepseek-v4-flash");
}

#[test]
fn auto_mode_runs_the_coding_loop_itself_and_writes_project_files() {
    // The page's default mode ("auto") with an enabled provider must NOT open
    // a native Agent task: AA GUI calls the model itself, runs the read /
    // search / write tool blocks against the open project and loops until the
    // model gives a final answer.
    let mock = install("deepseek-v4-flash", true);
    mock.add_file("src/app.rs", "fn main() {\n    println!(\"hi\");\n}\n");
    mock.on_search(|q, limit| {
        assert_eq!(q.pattern, "fn main");
        assert!(!q.regex);
        assert_eq!(limit, 60);
        Ok(TextSearch {
            matches: vec![TextMatch {
                location: Location {
                    path: "/project/src/app.rs".into(),
                    range: Range::new(Position::new(0, 0), Position::new(0, 7)),
                },
                line: "fn main() {".into(),
            }],
            limit_hit: false,
        })
    });
    let round = std::cell::Cell::new(0u32);
    mock.on_fetch(move |req| {
        assert_eq!(req.url, format!("{GATEWAY}/v1/messages"));
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["stream"], false, "the coding loop uses plain JSON replies");
        assert_eq!(body["model"], "deepseek-v4-flash");
        let n = round.get();
        round.set(n + 1);
        let text = if n == 0 {
            let system = body["system"].as_str().expect("system prompt is sent");
            assert!(system.contains("/project"), "project root is in the prompt: {system}");
            assert!(system.contains("src/app.rs"), "project files are listed: {system}");
            assert!(system.contains("aa-gui"), "protocol is explained: {system}");
            assert_eq!(body["messages"][0]["content"], "把 app.rs 的问候语改掉");
            concat!(
                "我先看下文件。\n",
                "```aa-gui\nread src/app.rs\n```\n",
                "```aa-gui\nsearch fn main\n```\n",
                "```aa-gui\nwrite src/app.rs\nfn main() {\n    println!(\"hello AA GUI\");\n}\n```\n",
                "```aa-gui\nwrite notes/todo.md\n- done\n```"
            )
        } else {
            assert_eq!(body["messages"].as_array().unwrap().len(), 3, "user → assistant → tool results");
            assert_eq!(body["messages"][1]["role"], "assistant");
            assert_eq!(body["messages"][2]["role"], "user");
            let results = body["messages"][2]["content"].as_str().unwrap();
            assert!(results.contains("--- src/app.rs ---"), "read result fed back: {results}");
            assert!(results.contains("println!(\"hi\")"), "real file content fed back: {results}");
            assert!(results.contains("src/app.rs:1: fn main() {"), "search hit fed back: {results}");
            assert!(results.contains("已写入 src/app.rs"), "{results}");
            assert!(results.contains("已写入 notes/todo.md"), "{results}");
            "已把问候语改成 hello AA GUI，并新增 notes/todo.md。"
        };
        Ok(json_answer(text))
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "把 app.rs 的问候语改掉");

    // Two provider round-trips, no native Agent task.
    assert_eq!(mock.requests().len(), 2);
    assert!(mock.agent_tasks().is_empty(), "AA GUI executed the task itself");

    // The files were really written through Project::write_file.
    let ctx = mock.invocation();
    let project = ctx.project().unwrap();
    assert_eq!(
        project.read_file("src/app.rs").unwrap(),
        "fn main() {\n    println!(\"hello AA GUI\");\n}"
    );
    assert_eq!(project.read_file("notes/todo.md").unwrap(), "- done");
    assert_eq!(project.find_files("notes/*", 10).unwrap(), vec!["/project/notes/todo.md"]);

    // What the user sees: progress per round, tool steps, the final answer,
    // and a clean done — the raw aa-gui blocks never leak into the bubble.
    let ops = view_ops(&mock);
    let statuses: Vec<String> = ops
        .iter()
        .filter(|m| m["op"] == "status")
        .filter_map(|m| m["text"].as_str().map(str::to_string))
        .collect();
    assert!(statuses.iter().any(|s| s.contains("第 1 轮")), "{statuses:?}");
    assert!(statuses.iter().any(|s| s.contains("第 2 轮")), "{statuses:?}");
    let shown = deltas(&ops);
    assert!(shown.contains("已读取 `src/app.rs`"), "{shown}");
    assert!(shown.contains("搜索 `fn main`：1 处"), "{shown}");
    assert!(shown.contains("已写入 `src/app.rs`"), "{shown}");
    assert!(shown.contains("已写入 `notes/todo.md`"), "{shown}");
    assert!(shown.contains("已把问候语改成 hello AA GUI"), "{shown}");
    assert!(!shown.contains("```aa-gui"), "tool blocks are stripped from the bubble: {shown}");
    assert!(ops.iter().any(|m| m["op"] == "done"), "{ops:?}");
    assert!(!ops.iter().any(|m| m["op"] == "error"), "{ops:?}");

    // One host task wrapping the whole loop, closed at the end.
    let tasks = mock.tasks();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].title.contains("执行任务"));
    assert!(tasks[0].ended);
    assert!(tasks[0].reports.len() >= 3, "each round renews the budget");
}

#[test]
fn coding_answer_without_tools_is_a_single_round_and_honours_the_model_pick() {
    // A provider with an OpenAI-compatible kind: system goes in messages[0],
    // the picked model overrides the provider's, and a plain answer with no
    // tool block is a single-round success.
    let mock = install("deepseek-v4-pro", true);
    mock.on_fetch(|req| {
        assert_eq!(req.url, format!("{GATEWAY}/v1/messages"));
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["model"], "deepseek-v4-flash", "composer model wins in coding mode");
        assert_eq!(body["stream"], false);
        assert!(body["system"].as_str().unwrap().contains("aa-gui"));
        Ok(json_answer("好了，不需要改文件。"))
    });
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send_payload(
        &mut main,
        &mock,
        json!({ "op": "send", "text": "解释一下这个项目", "backend": "coding", "model": "deepseek-v4-flash" }),
    );
    let ops = view_ops(&mock);
    assert_eq!(mock.requests().len(), 1);
    assert!(deltas(&ops).contains("好了，不需要改文件。"));
    assert!(ops.iter().any(|m| m["op"] == "done"));
    assert!(!ops.iter().any(|m| m["op"] == "error"));
    assert!(mock.agent_tasks().is_empty());
    assert!(mock.tasks().iter().all(|t| t.ended));
}

#[test]
fn coding_write_without_the_project_write_grant_asks_for_it_and_writes_nothing() {
    let caps_no_write: Vec<&str> = caps().into_iter().filter(|c| *c != "project.write").collect();
    let mock = install_with("deepseek-v4-flash", true, &caps_no_write);
    mock.on_fetch(|_| {
        Ok(json_answer(
            "我要写文件：\n```aa-gui\nwrite src/new.rs\nfn x() {}\n```",
        ))
    });
    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "新建 src/new.rs");

    let ops = view_ops(&mock);
    let err = ops.iter().find(|m| m["op"] == "error").expect("denied write surfaces as an error");
    assert_eq!(err["capability"], "project.write", "{err:?}");
    assert!(err["message"].as_str().unwrap().contains("project.write"), "{err:?}");
    assert!(!ops.iter().any(|m| m["op"] == "done"));
    assert!(!deltas(&ops).contains("已写入"), "a denied write is never shown as written");
    let ctx = mock.invocation();
    assert!(ctx.project().unwrap().read_file("src/new.rs").is_err(), "nothing was written");
    assert!(mock.tasks().iter().all(|t| t.ended), "the task is closed on the denied path");
}

#[test]
fn plain_fenced_commands_are_executed_instead_of_shown_as_the_answer() {
    // Exactly what the IDE screenshot showed: two untagged code fences with
    // `search` / `list` commands. They must become tool calls, not a reply.
    let mock = install("deepseek-v4-flash", true);
    mock.add_file(
        "src/main/java/CommonController.java",
        "public class CommonController {}\n",
    );
    let round = std::cell::Cell::new(0u32);
    mock.on_fetch(move |_| {
        let n = round.get();
        round.set(n + 1);
        let text = match n {
            0 => "```\nsearch CommonController\n```\n```\nlist **/CommonController.java\n```",
            1 => "```aa-gui\nwrite src/main/java/CommonController.java\npublic class CommonController {\n  @Test void t() {}\n}\n```",
            _ => "已在 CommonController 里加了一个测试方法。",
        };
        Ok(json_answer(text))
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "CommonController写一个测试方法到这里");

    assert_eq!(mock.requests().len(), 3);
    let ctx = mock.invocation();
    assert!(ctx
        .project()
        .unwrap()
        .read_file("src/main/java/CommonController.java")
        .unwrap()
        .contains("@Test void t()"));

    let ops = view_ops(&mock);
    let shown = deltas(&ops);
    assert!(shown.contains("搜索 `CommonController`"), "{shown}");
    assert!(shown.contains("列出 `**/CommonController.java`"), "{shown}");
    assert!(shown.contains("已写入 `src/main/java/CommonController.java`"), "{shown}");
    assert!(shown.contains("已在 CommonController 里加了一个测试方法"), "{shown}");
    assert!(!shown.contains("```"), "no code fences leak into the bubble: {shown}");
    assert!(!shown.contains("search CommonController"), "{shown}");
    assert!(ops.iter().any(|m| m["op"] == "done"));
    assert!(!ops.iter().any(|m| m["op"] == "error"), "{ops:?}");
    assert!(mock.agent_tasks().is_empty());
}

#[test]
fn bare_command_text_gets_a_format_repair_round() {
    let mock = install("deepseek-v4-flash", true);
    mock.add_file("a.rs", "fn a() {}\n");
    let round = std::cell::Cell::new(0u32);
    mock.on_fetch(move |req| {
        let n = round.get();
        round.set(n + 1);
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        let text = match n {
            0 => "read a.rs\nsearch fn a",
            1 => {
                let msgs = body["messages"].as_array().unwrap();
                assert!(msgs.len() >= 3, "the bad turn plus a corrective user message: {msgs:?}");
                let repair = msgs[msgs.len() - 1]["content"].as_str().unwrap();
                assert!(repair.contains("aa-gui"), "asks for the right fence: {repair}");
                "```aa-gui\nread a.rs\n```"
            }
            _ => "已读 a.rs，没有需要改的地方。",
        };
        Ok(json_answer(text))
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "看看 a.rs");

    assert_eq!(mock.requests().len(), 3);
    let ops = view_ops(&mock);
    let statuses: Vec<String> = ops
        .iter()
        .filter(|m| m["op"] == "status")
        .filter_map(|m| m["text"].as_str().map(str::to_string))
        .collect();
    assert!(statuses.iter().any(|s| s.contains("格式") && s.contains("重试")), "{statuses:?}");
    let shown = deltas(&ops);
    assert!(!shown.contains("read a.rs"), "raw commands are never the answer: {shown}");
    assert!(shown.contains("已读取 `a.rs`"), "{shown}");
    assert!(shown.contains("已读 a.rs，没有需要改的地方"), "{shown}");
    assert!(ops.iter().any(|m| m["op"] == "done"));
    assert!(!ops.iter().any(|m| m["op"] == "error"), "{ops:?}");
}

#[test]
fn follow_up_messages_carry_the_chat_history_in_coding_mode() {
    // The IDE failure: "我刚刚让 ai 写了一个方法，后面让他撤回，他竟然没有
    // 上下文" — the model answered "我们的对话上下文里没有记录". Both routes
    // must send the stored turns, not just the current message.
    let mock = install("deepseek-v4-flash", true);
    let round = std::cell::Cell::new(0u32);
    mock.on_fetch(move |req| {
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["stream"], false);
        let msgs = body["messages"].as_array().unwrap();
        let n = round.get();
        round.set(n + 1);
        match n {
            0 => {
                assert_eq!(msgs.len(), 1, "first turn has no history");
                assert_eq!(msgs[0]["content"], "给 A.java 加一个方法");
                Ok(json_answer("已在 A.java 里加了一个测试方法。"))
            }
            1 => {
                assert_eq!(msgs.len(), 3, "user → assistant → new user: {msgs:?}");
                assert_eq!(msgs[0]["role"], "user");
                assert_eq!(msgs[0]["content"], "给 A.java 加一个方法");
                assert_eq!(msgs[1]["role"], "assistant");
                assert!(msgs[1]["content"].as_str().unwrap().contains("已在 A.java 里加了一个测试方法"));
                assert_eq!(msgs[2]["role"], "user");
                assert_eq!(msgs[2]["content"], "这个方法不要了 还原一下");
                Ok(json_answer("已把 A.java 里新加的方法去掉了。"))
            }
            _ => panic!("unexpected extra round: {msgs:?}"),
        }
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send(&mut main, &mock, "给 A.java 加一个方法");
    send(&mut main, &mock, "这个方法不要了 还原一下");

    assert_eq!(mock.requests().len(), 2);
    let ops = view_ops(&mock);
    assert!(deltas(&ops).contains("已把 A.java 里新加的方法去掉了"), "{ops:?}");
    assert_eq!(ops.iter().filter(|m| m["op"] == "done").count(), 2);
    assert!(!ops.iter().any(|m| m["op"] == "error"), "{ops:?}");
}

#[test]
fn chat_mode_also_sends_the_previous_turns() {
    let mock = install("deepseek-v4-flash", true);
    let round = std::cell::Cell::new(0u32);
    mock.on_fetch(move |req| {
        let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        let msgs = body["messages"].as_array().unwrap();
        let n = round.get();
        round.set(n + 1);
        if n == 1 {
            assert_eq!(msgs.len(), 3, "chat history is sent on the second turn: {msgs:?}");
            assert_eq!(msgs[0]["content"], "第一句");
            assert_eq!(msgs[1]["content"], "pong!");
            assert_eq!(msgs[2]["content"], "第二句");
        }
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream; charset=utf-8".into())],
            body: sse_body(),
        })
    });

    let mut main = Main::default();
    main.activate(&Context::default()).unwrap();
    send_chat(&mut main, &mock, "第一句");
    send_chat(&mut main, &mock, "第二句");
    assert_eq!(mock.requests().len(), 2);
    assert!(!view_ops(&mock).iter().any(|m| m["op"] == "error"));
}
