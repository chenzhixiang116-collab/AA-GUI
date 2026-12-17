//! AA GUI (All Agent GUI) for OpenIDEA — control layer.
//!
//! The GUI itself is `web/index.html` (sandboxed iframe). This WASM component
//! owns sessions, context assembly, backend dispatch and the JSON message
//! protocol documented in the tech design. Verified against the Rust SDK
//! `openidea-plugin` (API 1.23 / main 1.24):
//!   register_plugin!(Main, views), Views::{render, handle},
//!   host::post_view_message / refresh_view / reveal_view / storage::{get,set} /
//!   start_agent_task / fetch_stream / setting_string /
//!   open_settings / open_permissions / copy_to_clipboard / notify.

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    Context, Error, HttpRequest, Invocation, LogLevel, NewTask, NotificationLevel, Plugin,
    Position, Range, TextEdit, TextQuery, host, register_plugin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

const VIEW: &str = "chat";
const STORAGE_KEY: &str = "cc-gui/sessions/v1";
const SETTINGS_KEY: &str = "aa-gui/settings/v1";
const MAX_SETTINGS_ITEMS: usize = 64;
const MAX_MESSAGES: usize = 100;
const MAX_FILE_CHARS: usize = 4000;
const MAX_CONTEXT_FILES: usize = 16;
/// Route D (编码模式): provider round-trips inside one task before giving up.
const MAX_CODING_ROUNDS: usize = 8;
const MAX_TOOL_CALLS_PER_ROUND: usize = 8;
const MAX_TOOL_READ_CHARS: usize = 12_000;
const MAX_TOOL_LIST: u32 = 100;
const MAX_TOOL_SEARCH: u32 = 60;
const MAX_TOOL_WRITE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    text: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Session {
    id: String,
    title: String,
    messages: Vec<ChatMessage>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Store {
    active: usize,
    sessions: Vec<Session>,
}

#[derive(Default)]
pub struct Main {
    store: Store,
    /// Best-effort UI snapshots keyed by (project root, view id). Instance
    /// memory only — never host::storage, files or network.
    snapshots: HashMap<(String, String), Value>,
    streaming: bool,
    cancel_requested: bool,
}

/* ------------------------------ helpers ------------------------------ */

fn push(view: &str, msg: Value) -> Result<(), Error> {
    host::post_view_message(view, &msg.to_string())
}

fn capability(err: &Error) -> Option<String> {
    match err {
        Error::Denied(c) => Some(c.clone()),
        _ => None,
    }
}

fn error_text(err: &Error) -> String {
    match err {
        Error::Denied(c) => format!("缺少能力 {c}，请授权后重试"),
        Error::Stale => "文档已变更，请重试".into(),
        Error::NotFound(m) => format!("未找到：{m}"),
        Error::Invalid(m) => format!("参数无效：{m}"),
        Error::Cancelled => "已取消".into(),
        Error::Failed(m) => m.clone(),
    }
}

fn report_error(view: &str, err: &Error) {
    let _ = push(view, json!({
        "op": "error",
        "message": error_text(err),
        "capability": capability(err)
    }));
}

/// Only a tiny, non-sensitive, versioned snapshot is kept. Anything the page
/// sends that isn't one of these keys is dropped, so no draft text or secret
/// can end up in instance memory.
fn sanitize_snapshot(value: &Value) -> Option<Value> {
    if value.get("version")?.as_u64() != Some(1) {
        return None;
    }
    let provider = value.get("provider").and_then(Value::as_str).unwrap_or("claude");
    let backend = value.get("backend").and_then(Value::as_str).unwrap_or("agent");
    // The run mode picked in the composer: "auto" (decide on send), "coding"
    // (AA GUI runs the tools itself), "api" (plain chat), "agent" (native
    // Agent task) or "cli". Kept in its own key so snapshots written by older
    // builds (which only had the default "agent" backend) restore as auto.
    let mode = value.get("mode").and_then(Value::as_str).unwrap_or("auto");
    let mode = if matches!(mode, "auto" | "coding" | "api" | "agent" | "cli") { mode } else { "auto" };
    let chips: Vec<Value> = value
        .get("chips")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| c.get("path").and_then(Value::as_str))
                .take(MAX_CONTEXT_FILES)
                .map(|p| json!({ "path": p }))
                .collect()
        })
        .unwrap_or_default();
    Some(json!({
        "version": 1,
        "provider": provider,
        "backend": backend,
        "mode": mode,
        "chips": chips
    }))
}

fn snapshot_key(view: &str, ctx: &Invocation) -> (String, String) {
    let root = ctx
        .project()
        .and_then(|p| p.root().ok())
        .unwrap_or_else(|| "no-project".into());
    (root, view.to_owned())
}

fn project_files(ctx: &Invocation) -> Vec<String> {
    ctx.project()
        .and_then(|p| p.find_files("**/*", 200).ok())
        .unwrap_or_default()
}

/// WIT positions are 0-based lines with UTF-16 columns.
fn line_byte_offset(line: &str, column: u32) -> usize {
    let target = column as usize;
    let mut units = 0usize;
    let mut bytes = 0usize;
    for ch in line.chars() {
        if units >= target {
            break;
        }
        units += ch.len_utf16();
        bytes += ch.len_utf8();
    }
    bytes
}

fn slice_range(text: &str, range: &Range) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut prefix = 0usize;
    for line in lines.iter().take(range.start.line as usize) {
        prefix += line.len() + 1;
    }
    let start_line = lines.get(range.start.line as usize).copied().unwrap_or("");
    let end_line = lines.get(range.end.line as usize).copied().unwrap_or("");
    let mut end_prefix = 0usize;
    for line in lines.iter().take(range.end.line as usize) {
        end_prefix += line.len() + 1;
    }
    let start = prefix + line_byte_offset(start_line, range.start.character);
    let end = end_prefix + line_byte_offset(end_line, range.end.character);
    text.get(start..end).unwrap_or("").to_string()
}

fn extract_delta(provider: &str, event: &Value) -> String {
    if provider == "openai" {
        event["choices"][0]["delta"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string()
    } else {
        if event.get("type").and_then(Value::as_str) == Some("content_block_delta") {
            return event["delta"]["text"].as_str().unwrap_or("").to_string();
        }
        event["delta"]["text"].as_str().unwrap_or("").to_string()
    }
}

/// Decide which backend a `send` actually uses.
///
/// The mode picker in the composer sends what the user chose: `coding`
/// (AA GUI executes the task itself: reads / searches / writes project files
/// in a tool loop), `api` (plain chat with the enabled provider's endpoint),
/// `agent` (hand the prompt to a native Agent task) or `cli`. Anything else
/// (`auto`, or a missing field) means "decide for me": a provider enabled in
/// the AA GUI settings panel *is* an API endpoint (Base URL / model / key),
/// so it wins over the IDE setting's default `agent` and runs the coding
/// loop — that is the whole point of AA GUI. Without one the native Agent
/// route is used, unless the IDE setting itself says `api` (then coding too).
fn decide_backend(has_active_provider: bool, requested: &str, ide_backend: &str) -> &'static str {
    match requested {
        "cli" => "cli",
        "api" => "api",
        "coding" => "coding",
        "agent" => "agent",
        _ => {
            if has_active_provider || ide_backend == "api" {
                "coding"
            } else {
                "agent"
            }
        }
    }
}

/// Pull a human-readable message out of an API error body: Anthropic / OpenAI
/// / one-api gateways all use `{ "error": { "message": ... } }`; anything else
/// is passed through as trimmed text. Never longer than 400 chars.
fn api_error_detail(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        for ptr in ["/error/message", "/message", "/error/msg", "/msg"] {
            if let Some(s) = v.pointer(ptr).and_then(Value::as_str) {
                let s = s.trim();
                if !s.is_empty() {
                    return s.chars().take(400).collect();
                }
            }
        }
    }
    trimmed.chars().take(400).collect()
}

/// Turn an HTTP error or a gateway's plain-JSON reply into an actionable
/// message: what was called, the status, the gateway's reason, and what to do
/// about the two failures seen most often (unknown model, bad token).
fn api_failure_text(status: u16, model: &str, detail: &str) -> String {
    let mut out = format!("模型接口返回 HTTP {status}（模型 {model}）：{detail}");
    let lower = detail.to_lowercase();
    if lower.contains("no available channel") || lower.contains("model_not_found") {
        out.push_str("。该模型在当前网关令牌的分组下没有可用通道：请在 AA GUI 设置里把主模型换成网关支持的模型（例如 deepseek-v4-flash），或让网关管理员为这个分组开通该模型。");
    } else if status == 401 || status == 403 {
        out.push_str("。令牌被拒绝：请重新粘贴 Claude 配置导入，把有效的令牌写入系统钥匙串。");
    }
    out
}

/// Whether the response headers announce an SSE stream. A missing
/// content-type is tolerated (some gateways omit it); a different one means
/// the gateway answered with plain JSON, usually an error.
fn looks_like_event_stream(headers: &[(String, String)]) -> bool {
    match headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        Some((_, v)) => v.to_ascii_lowercase().contains("text/event-stream"),
        None => true,
    }
}

/// Drain up to 16 KiB of an error / non-stream body and extract its message.
fn read_error_body(res: &host::ResponseStream) -> String {
    const LIMIT: usize = 16 * 1024;
    let mut buf: Vec<u8> = Vec::new();
    for _ in 0..8 {
        match res.read(16 * 1024, 2_000) {
            Ok(chunk) => {
                let room = LIMIT.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk.bytes[..chunk.bytes.len().min(room)]);
                if chunk.done || buf.len() >= LIMIT {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    api_error_detail(&buf)
}

fn setting_or(key: &str, default: &str) -> String {
    host::setting_string(key).unwrap_or_else(|| default.to_string())
}

/// Page id the "open-settings" op lands on. Only pages declared in
/// `[[contributes.settings.pages]]` are accepted; anything else (or no page at
/// all) falls back to `general`, where the API Base URL / host-approval field
/// lives. Before this existed the op always opened `providers`, which is why
/// the "未获授权 … 请到 General 的 API Base URL" hint pointed at a page the
/// user was never taken to, while the field itself was hidden behind
/// `when = backend: api` (the native Backend defaults to `agent`).
fn settings_page(m: &Value) -> &'static str {
    match m["page"].as_str().unwrap_or("").trim() {
        "providers" => "providers",
        "models" => "models",
        "general" => "general",
        _ => "general",
    }
}

fn field_str(v: &Value, key: &str, max: usize) -> String {
    v[key].as_str().unwrap_or("").chars().take(max).collect()
}

/// The web view cannot be trusted with arbitrary JSON: whitelist every field,
/// cap string lengths and item counts, and restrict secret names to the two
/// declared in plugin.toml. This is what actually lands in host::storage.
fn sanitize_settings(raw: &Value) -> Value {
    let providers: Vec<Value> = raw["providers"]
        .as_array()
        .map(|a| {
            a.iter()
                .take(MAX_SETTINGS_ITEMS)
                .map(|p| {
                    let kind = field_str(p, "kind", 40);
                    let kind = if matches!(kind.as_str(), "claude-code" | "codex" | "cli" | "openai-compatible") {
                        kind
                    } else {
                        "openai-compatible".into()
                    };
                    let group = field_str(p, "group", 40);
                    let group = if matches!(group.as_str(), "claude-code" | "codex" | "cli") {
                        group
                    } else {
                        "claude-code".into()
                    };
                    let secret = field_str(p, "secretName", 80);
                    let secret = if matches!(secret.as_str(), "anthropic-key" | "openai-key") {
                        secret
                    } else {
                        String::new()
                    };
                    let auth = field_str(p, "authMode", 20);
                    let auth = if matches!(auth.as_str(), "x-api-key" | "bearer") {
                        auth
                    } else {
                        String::new()
                    };
                    let base = field_str(p, "baseUrl", 300);
                    let base = if base.starts_with("https://") || base.starts_with("http://") {
                        base
                    } else {
                        String::new()
                    };
                    let map = &p["modelMap"];
                    let model_map = json!({
                        "fable": field_str(map, "fable", 120),
                        "sonnet": field_str(map, "sonnet", 120),
                        "opus": field_str(map, "opus", 120),
                        "haiku": field_str(map, "haiku", 120),
                        "reasoning": field_str(map, "reasoning", 120)
                    });
                    json!({
                        "id": field_str(p, "id", 64),
                        "name": field_str(p, "name", 80),
                        "kind": kind,
                        "group": group,
                        "baseUrl": base,
                        "model": field_str(p, "model", 120),
                        "authMode": auth,
                        "modelMap": model_map,
                        "secretName": secret,
                        "keyHint": field_str(p, "keyHint", 80),
                        "note": field_str(p, "note", 120),
                        "enabled": p["enabled"].as_bool().unwrap_or(true)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let models: Vec<Value> = raw["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .take(MAX_SETTINGS_ITEMS)
                .map(|m| {
                    let provider = field_str(m, "provider", 40);
                    let provider = if matches!(provider.as_str(), "claude" | "openai" | "other") {
                        provider
                    } else {
                        "other".into()
                    };
                    let window = m["contextWindow"].as_u64().unwrap_or(200_000).min(10_000_000);
                    json!({
                        "id": field_str(m, "id", 64),
                        "name": field_str(m, "name", 80),
                        "provider": provider,
                        "modelId": field_str(m, "modelId", 120),
                        "contextWindow": window,
                        "isDefault": m["isDefault"].as_bool().unwrap_or(false)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let active = field_str(raw, "activeId", 64);
    let active = if providers.iter().any(|p| p["id"].as_str() == Some(active.as_str())) {
        active
    } else {
        String::new()
    };
    let backend = field_str(raw, "backend", 40);
    let backend = if matches!(backend.as_str(), "agent" | "api" | "cli") { backend } else { "agent".into() };
    json!({
        "version": 1,
        "activeId": active,
        "useLocalSettings": raw["useLocalSettings"].as_bool().unwrap_or(false),
        "useCliLogin": raw["useCliLogin"].as_bool().unwrap_or(false),
        "backend": backend,
        "providers": providers,
        "models": models
    })
}

fn active_provider(cfg: &Value) -> Option<Value> {
    let id = cfg["activeId"].as_str()?;
    // A provider whose "启用此供应商" switch is off is not active, even if a
    // stale activeId still points at it.
    cfg["providers"]
        .as_array()?
        .iter()
        .find(|p| p["id"].as_str() == Some(id) && p["enabled"].as_bool() != Some(false))
        .cloned()
}

/// Map a provider configured in the settings panel to the API provider name
/// used by route_api / route_agent.
fn api_provider_of(p: &Value) -> &str {
    match p["kind"].as_str().unwrap_or("claude-code") {
        "codex" | "openai-compatible" => "openai",
        _ => "claude",
    }
}

/// Join a user-supplied base URL (ANTHROPIC_BASE_URL / OPENAI_BASE_URL style
/// prefix) with the API path. Tolerates a trailing slash and a leading `/v1`.
fn join_base(base: &str, path: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.ends_with(path) {
        return b.to_string();
    }
    let suffix = path.strip_prefix("/v1").unwrap_or(path);
    if b.ends_with("/v1") {
        format!("{b}{suffix}")
    } else {
        format!("{b}{path}")
    }
}

/* --------------------- route D: coding tool loop --------------------- */

/// Everything needed to call one provider: resolved model, secret name,
/// gateway URL and auth header. Shared by route_api (streaming chat) and
/// route_coding (autonomous tool loop).
struct ApiEndpoint {
    model: String,
    secret: String,
    custom_base: Option<String>,
    url: String,
    header_name: String,
    header_value: String,
    api_timeout: u64,
}

impl ApiEndpoint {
    fn request(&self, body: &Value, timeout_ms: u64) -> HttpRequest {
        let mut req = HttpRequest::post(&self.url, serde_json::to_vec(body).unwrap_or_default());
        req.headers = vec![
            ("content-type".into(), "application/json".into()),
            (self.header_name.clone(), self.header_value.clone()),
            ("anthropic-version".into(), "2023-06-01".into()),
        ];
        req.timeout_ms = Some(timeout_ms.min(u32::MAX as u64) as u32);
        req
    }
}

/// One tool call the model asked for in an ```aa-gui block.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ToolCall {
    Read { path: String },
    List { glob: String },
    Search { pattern: String },
    Write { path: String, content: String },
}

struct ToolOutcome {
    /// One short line shown in the chat bubble.
    step: String,
    /// Full text fed back to the model as the tool result.
    result: String,
}

/// Turn an absolute path inside `root` into the root-relative form shown to
/// the model (always with `/` separators).
fn relativize(root: &str, path: &str) -> String {
    let r = root.trim_end_matches(['/', '\\']);
    if r.is_empty() {
        return path.replace('\\', "/");
    }
    match path.strip_prefix(r) {
        Some(rest) => {
            let rel = rest.trim_start_matches(['/', '\\']);
            if rel.is_empty() { path.replace('\\', "/") } else { rel.replace('\\', "/") }
        }
        None => path.replace('\\', "/"),
    }
}

fn clean_tool_path(s: &str) -> String {
    s.trim()
        .trim_matches(|c| c == '`' || c == '"' || c == '\'')
        .trim()
        .to_string()
}

fn tool_call_from_block(block: &str) -> Option<ToolCall> {
    let (head, body) = match block.split_once('\n') {
        Some((h, b)) => (h.trim(), b),
        None => (block.trim(), ""),
    };
    let mut parts = head.splitn(2, char::is_whitespace);
    let cmd = parts.next()?.to_ascii_lowercase();
    let arg = parts.next().unwrap_or("").trim();
    match cmd.as_str() {
        "read" => {
            let path = clean_tool_path(arg);
            if path.is_empty() { None } else { Some(ToolCall::Read { path }) }
        }
        "list" => {
            let glob = clean_tool_path(arg);
            Some(ToolCall::List { glob: if glob.is_empty() { "**/*".into() } else { glob } })
        }
        "search" => {
            if arg.is_empty() { None } else { Some(ToolCall::Search { pattern: arg.to_string() }) }
        }
        "write" => {
            let path = clean_tool_path(arg);
            if path.is_empty() { None } else { Some(ToolCall::Write { path, content: body.to_string() }) }
        }
        _ => None,
    }
}

/// A fenced block buffered until its closing fence arrives. Some models drop
/// the `aa-gui` language tag (or use `tool`), so we decide what to do with the
/// block only once we can see all of its lines.
struct Fence {
    lang: String,
    open: String,
    lines: Vec<String>,
}

/// Keep a block verbatim in the user-visible text (including its fences).
fn keep_fence(f: &Fence, display: &mut Vec<String>) {
    display.push(f.open.clone());
    display.extend(f.lines.iter().cloned());
    display.push("```".to_string());
}

fn is_aa_gui_lang(lang: &str) -> bool {
    matches!(lang, "aa-gui" | "aa_gui" | "aagui" | "aa gui" | "tool" | "tools")
}

/// Turn a buffered block into tool calls, or leave it visible. `aa-gui` blocks
/// use "first line = command, rest = write payload"; untagged (plain) blocks
/// are accepted too, but only when every line is a command (or the first line
/// is `write` and the rest is its payload) — normal code samples stay intact.
fn finish_fence(f: &Fence, display: &mut Vec<String>, calls: &mut Vec<ToolCall>) {
    let aa = is_aa_gui_lang(&f.lang);
    if !aa && !f.lang.is_empty() {
        keep_fence(f, display);
        return;
    }
    if aa {
        // A malformed `aa-gui` block is not user-facing prose: drop it rather
        // than printing a half-formed command into the chat.
        if let Some(call) = tool_call_from_block(&f.lines.join("\n")) {
            calls.push(call);
        }
        return;
    }
    let meaningful: Vec<&str> = f
        .lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if meaningful.is_empty() {
        keep_fence(f, display);
        return;
    }
    let first_cmd = meaningful[0]
        .splitn(2, char::is_whitespace)
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if first_cmd == "write" {
        if let Some(call) = tool_call_from_block(&f.lines.join("\n")) {
            calls.push(call);
        } else {
            keep_fence(f, display);
        }
        return;
    }
    let all_commands = meaningful
        .iter()
        .all(|l| tool_call_from_block(l).is_some());
    if all_commands {
        for l in &meaningful {
            if let Some(call) = tool_call_from_block(l) {
                calls.push(call);
            }
        }
    } else {
        keep_fence(f, display);
    }
}

/// Split a model reply into the text meant for the user and the ```aa-gui
/// tool blocks. Works with any chat model — no provider-side function calling
/// needed (the gateway's support for Anthropic tools is unverified). The
/// content of a block, minus its first command line, is the write payload, so
/// code inside it is never JSON-escaped.
fn parse_tool_blocks(reply: &str) -> (String, Vec<ToolCall>) {
    let mut display: Vec<String> = Vec::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    let mut fence: Option<Fence> = None;
    for line in reply.lines() {
        let t = line.trim();
        if let Some(f) = fence.as_mut() {
            if t.starts_with("```") {
                finish_fence(f, &mut display, &mut calls);
                fence = None;
            } else {
                f.lines.push(line.to_string());
            }
        } else if t.starts_with("```") {
            fence = Some(Fence {
                lang: t[3..].trim().to_ascii_lowercase(),
                open: line.to_string(),
                lines: Vec::new(),
            });
        } else {
            display.push(line.to_string());
        }
    }
    if let Some(f) = fence {
        // Unterminated block (the reply got cut off): keep it visible instead
        // of silently dropping it, and do not execute a half-written write.
        display.push(f.open);
        display.extend(f.lines);
    }
    (display.join("\n").trim().to_string(), calls)
}

/// A reply made only of bare command lines (often inside plain code fences)
/// means the model understood the protocol but forgot the format. Detect it so
/// the loop can ask for a properly tagged block instead of showing raw commands.
fn looks_like_tool_commands(s: &str) -> bool {
    let mut found = 0;
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("```") || t.starts_with("~~~") {
            continue;
        }
        let mut it = t.splitn(2, char::is_whitespace);
        let cmd = it.next().unwrap_or("").to_ascii_lowercase();
        if matches!(cmd.as_str(), "read" | "list" | "search" | "write")
            && it.next().is_some_and(|a| !a.trim().is_empty())
        {
            found += 1;
        } else {
            return false;
        }
    }
    found > 0
}

const FORMAT_REPAIR: &str = "你上一轮把工具命令写成了普通文本/普通代码块，没有用语言标记为 aa-gui 的代码块，因此 AA GUI 无法执行。请重新输出，只使用形如：\n\
```aa-gui\n\
search 关键词\n\
```\n\
或 ```aa-gui 后第一行写 write 路径、其余行为完整文件内容。不要写普通代码块或解释文字，不要只列命令；完成后再输出不带代码块的中文总结。";

fn coding_system_prompt(root: &str, files: &[String]) -> String {
    let listing = if files.is_empty() {
        "（还没有列出文件，可用 list 查看）".to_string()
    } else {
        files.iter().take(200).cloned().collect::<Vec<_>>().join("\n")
    };
    format!(
        "你是 AA GUI（All Agent GUI）的编码助手，运行在 OpenIDEA 编辑器里，可以直接读取和写入当前项目里的文件。\n\
\n\
项目根目录：{root}\n\
项目文件（相对路径，最多 200 个）：\n\
{listing}\n\
\n\
要调用工具，必须在回复里输出语言标记为 aa-gui 的代码块，块的第一行写命令：\n\
- read 路径：读取文件全文。\n\
- list [glob]：列出匹配 glob 的文件，默认 **/*。\n\
- search 文本 或 search /正则/：在项目里搜索，返回 路径:行号: 该行内容。\n\
- write 路径：代码块第一行之后的所有内容会整体写入（覆盖或新建）该文件。\n\
\n\
示例（三个反引号后面必须紧跟 aa-gui；不要用普通代码块，也不要把命令写成普通文本）：\n\
```aa-gui\n\
list **/CommonController.java\n\
```\n\
```aa-gui\n\
read src/main/java/com/example/CommonController.java\n\
```\n\
\n\
规则：\n\
1. 改代码前先用 read 或 search 了解真实内容，不要猜。\n\
2. write 是整文件覆盖：必须输出修改后的完整文件内容，不能写「其余不变」或省略号。\n\
3. 一次回复可以放多个 aa-gui 代码块，会按顺序执行；执行结果会在下一条消息里返回给你。\n\
4. 拿到工具结果后继续，直到完成用户的任务；完成后不要再输出 aa-gui 代码块，直接用中文总结改了哪些文件、做了什么。\n\
5. 不能运行终端命令、构建或测试，不要声称已经运行过。\n\
6. 会话历史会一起发给你，用户可能引用之前的操作（例如「撤回」「还原一下」「刚才那个方法不要了」）。这类请求要先根据历史弄清改了哪个文件，再用 read 查看当前内容，然后 write 回不含该改动的完整文件，不要说「上下文里没有记录」。"
    )
}

/// Some gateways ignore `stream: false` and still answer with SSE. Pull the
/// text deltas out of that body so the coding loop keeps working.
fn text_from_sse(raw: &str) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else { continue };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
        if v["type"].as_str() == Some("content_block_delta") {
            if let Some(t) = v["delta"]["text"].as_str() {
                out.push_str(t);
            }
        } else if let Some(t) = v["choices"][0]["delta"]["content"].as_str() {
            out.push_str(t);
        }
    }
    out
}

/// Text of a non-streaming completion: Anthropic `content[]` or OpenAI
/// `choices[0].message.content` (string or parts). An error envelope or an
/// unparseable body comes back as the human-readable reason.
fn completion_text(provider: &str, body: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(body);
    let value: Value = match serde_json::from_str(text.trim()) {
        Ok(v) => v,
        Err(_) => {
            // Tolerate a gateway that answers SSE even though stream=false.
            let sse = text_from_sse(&text);
            if !sse.is_empty() {
                return Ok(sse);
            }
            return Err(format!(
                "模型接口返回了无法解析的内容：{}",
                text.trim().chars().take(200).collect::<String>()
            ));
        }
    };
    let has_content = value.get("content").is_some() || value.get("choices").is_some();
    if !has_content {
        let detail = api_error_detail(body);
        return Err(if detail.is_empty() { "模型接口返回里没有回复内容".into() } else { detail });
    }
    let out = if provider == "openai" {
        let msg = &value["choices"][0]["message"]["content"];
        match msg {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str().or_else(|| p["content"].as_str()))
                .collect::<Vec<_>>()
                .join(""),
            _ => value["choices"][0]["text"].as_str().unwrap_or("").to_string(),
        }
    } else {
        value["content"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter(|p| p["type"].is_null() || p["type"].as_str() == Some("text"))
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default()
    };
    Ok(out)
}

fn tool_failure(step_action: &str, rel: &str, reason: &str) -> ToolOutcome {
    ToolOutcome {
        step: format!("{step_action} `{rel}` 失败：{reason}"),
        result: format!("错误：{step_action} {rel} 失败：{reason}"),
    }
}

/// Run one tool call against the open project. A missing capability is
/// propagated (so the page shows the authorise button); ordinary failures
/// (file not found, unsaved editor buffer, ...) become a tool result the model
/// can react to.
fn execute_tool(ctx: &Invocation, root: &str, call: &ToolCall) -> Result<ToolOutcome, Error> {
    let Some(project) = ctx.project() else {
        return Ok(ToolOutcome {
            step: "没有打开的项目".into(),
            result: "错误：当前没有打开的项目，无法读写文件".into(),
        });
    };
    match call {
        ToolCall::Read { path } => {
            let rel = relativize(root, path);
            match project.read_file(path) {
                Ok(text) => {
                    let total = text.chars().count();
                    let cut = total > MAX_TOOL_READ_CHARS;
                    let body: String = if cut { text.chars().take(MAX_TOOL_READ_CHARS).collect() } else { text };
                    let lines = body.lines().count();
                    let result = if cut {
                        format!("--- {rel} ---\n{body}\n…（文件共 {total} 字符，只显示前 {MAX_TOOL_READ_CHARS} 字符）\n")
                    } else {
                        format!("--- {rel} ---\n{body}\n")
                    };
                    Ok(ToolOutcome { step: format!("已读取 `{rel}`（{lines} 行）"), result })
                }
                Err(err) if capability(&err).is_some() => Err(err),
                Err(err) => Ok(tool_failure("读取", &rel, &error_text(&err))),
            }
        }
        ToolCall::List { glob } => match project.find_files(glob, MAX_TOOL_LIST) {
            Ok(paths) => {
                let rels: Vec<String> = paths.iter().map(|p| relativize(root, p)).collect();
                let n = rels.len();
                let result = if rels.is_empty() {
                    format!("（没有匹配 {glob} 的文件）")
                } else {
                    rels.join("\n")
                };
                Ok(ToolOutcome { step: format!("列出 `{glob}`：{n} 个文件"), result })
            }
            Err(err) if capability(&err).is_some() => Err(err),
            Err(err) => Ok(tool_failure("列出", glob, &error_text(&err))),
        },
        ToolCall::Search { pattern } => {
            let (pat, regex) = if pattern.len() >= 2 && pattern.starts_with('/') && pattern.ends_with('/') {
                (pattern[1..pattern.len() - 1].to_string(), true)
            } else {
                (pattern.clone(), false)
            };
            let query = TextQuery {
                pattern: pat,
                regex,
                case_sensitive: false,
                whole_word: false,
                include: Vec::new(),
                exclude: Vec::new(),
            };
            match project.search_text(&query, MAX_TOOL_SEARCH) {
                Ok(found) => {
                    let n = found.matches.len();
                    let mut out = String::new();
                    for m in found.matches.iter() {
                        let rel = relativize(root, &m.location.path);
                        let line = m.location.range.start.line + 1;
                        let text: String = m.line.trim().chars().take(200).collect();
                        out.push_str(&format!("{rel}:{line}: {text}\n"));
                    }
                    if found.limit_hit {
                        out.push_str("（结果过多，只显示前若干条，请缩小搜索范围）\n");
                    }
                    let result = if out.is_empty() { format!("（没有找到 {pattern}）") } else { out };
                    Ok(ToolOutcome { step: format!("搜索 `{pattern}`：{n} 处"), result })
                }
                Err(err) if capability(&err).is_some() => Err(err),
                Err(err) => Ok(tool_failure("搜索", pattern, &error_text(&err))),
            }
        }
        ToolCall::Write { path, content } => {
            let rel = relativize(root, path);
            if content.len() > MAX_TOOL_WRITE_BYTES {
                let reason = format!("内容过大（{} 字节），单次写入上限 {MAX_TOOL_WRITE_BYTES} 字节", content.len());
                return Ok(tool_failure("写入", &rel, &reason));
            }
            match project.write_file(path, content) {
                Ok(()) => {
                    let chars = content.chars().count();
                    let lines = content.lines().count();
                    Ok(ToolOutcome {
                        step: format!("已写入 `{rel}`（{chars} 字符，{lines} 行）"),
                        result: format!("已写入 {rel}（{chars} 字符，{lines} 行）"),
                    })
                }
                Err(err) if capability(&err).is_some() => Err(err),
                Err(err) => {
                    let reason = match &err {
                        Error::Invalid(m) if m.contains("unsaved") => {
                            "该文件在编辑器里有未保存的改动，请先在编辑器保存（Ctrl+S）后再试".to_string()
                        }
                        _ => error_text(&err),
                    };
                    Ok(tool_failure("写入", &rel, &reason))
                }
            }
        }
    }
}

/* ------------------------- conversation history ------------------------- */

/// Turns are capped so a long chat cannot blow the request budget or the 5 s
/// host task. Consecutive same-role turns are merged: both Anthropic and
/// OpenAI require alternating roles starting with `user`.
const MAX_HISTORY_TURNS: usize = 24;
const MAX_HISTORY_TURN_CHARS: usize = 6_000;

fn append_turn(turns: &mut Vec<(String, String)>, role: &str, text: &str) {
    let mut text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    if text.chars().count() > MAX_HISTORY_TURN_CHARS {
        text = text.chars().take(MAX_HISTORY_TURN_CHARS).collect();
    }
    if let Some(last) = turns.last_mut() {
        if last.0 == role {
            last.1.push_str("\n\n");
            last.1.push_str(&text);
            let over = last.1.chars().count().saturating_sub(MAX_HISTORY_TURN_CHARS * 2);
            if over > 0 {
                last.1 = last.1.chars().skip(over).collect();
            }
            return;
        }
    }
    turns.push((role.to_string(), text));
}

/// The messages sent to the model: the stored chat history plus the current
/// prompt. `send` records the user text before dispatch, so that final stored
/// user turn is replaced by `prompt` (which also carries @ referenced files).
/// Without this, every message starts a brand-new conversation and the model
/// cannot answer "撤回刚才那个改动" — the exact failure seen in the IDE.
fn conversation_messages(history: &[ChatMessage], prompt: &str) -> Vec<Value> {
    let mut end = history.len();
    if history.last().is_some_and(|m| m.role == "user") {
        end -= 1;
    }
    let mut turns: Vec<(String, String)> = Vec::new();
    for m in history.iter().take(end) {
        let role = if m.role == "assistant" { "assistant" } else { "user" };
        append_turn(&mut turns, role, &m.text);
    }
    append_turn(&mut turns, "user", prompt);
    if turns.len() > MAX_HISTORY_TURNS {
        turns.drain(0..turns.len() - MAX_HISTORY_TURNS);
    }
    while turns.first().is_some_and(|t| t.0 == "assistant") {
        turns.remove(0);
    }
    turns
        .into_iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect()
}

/* ------------------------------ plugin ------------------------------ */

impl Main {
    fn load(&mut self) {
        if let Ok(Some(raw)) = host::storage::get(STORAGE_KEY) {
            if let Ok(store) = serde_json::from_str::<Store>(&raw) {
                self.store = store;
            }
        }
        if self.store.sessions.is_empty() {
            self.new_session();
        }
        if self.store.active >= self.store.sessions.len() {
            self.store.active = 0;
        }
    }

    fn persist(&self) {
        if let Ok(raw) = serde_json::to_string(&self.store) {
            let _ = host::storage::set(STORAGE_KEY, &raw);
        }
    }

    /// Custom settings live in the plugin's own storage, not in the IDE-owned
    /// settings schema (a plugin can read host::setting but never write it).
    fn settings(&self) -> Value {
        let raw = host::storage::get(SETTINGS_KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        sanitize_settings(&raw)
    }

    fn write_settings(&self, raw: &Value) -> Result<(), Error> {
        let clean = sanitize_settings(raw);
        let text = serde_json::to_string(&clean).unwrap_or_default();
        host::storage::set(SETTINGS_KEY, &text)
    }

    fn new_session(&mut self) {
        let id = format!("session-{}", self.store.sessions.len() + 1);
        self.store.sessions.push(Session {
            id: id.clone(),
            title: "新会话".into(),
            messages: Vec::new(),
        });
        self.store.active = self.store.sessions.len() - 1;
        self.cancel_requested = false;
    }

    fn active(&self) -> &Session {
        &self.store.sessions[self.store.active]
    }

    fn record(&mut self, role: &str, text: &str) {
        let idx = self.store.active;
        self.store.sessions[idx].messages.push(ChatMessage {
            role: role.into(),
            text: text.into(),
        });
        let len = self.store.sessions[idx].messages.len();
        if len > MAX_MESSAGES {
            self.store.sessions[idx].messages.drain(0..len - MAX_MESSAGES);
        }
        self.persist();
    }

    fn session_message(&self) -> Value {
        let s = self.active();
        json!({
            "op": "session",
            "sessionId": s.id,
            "messages": s.messages
        })
    }

    /// Build the prompt sent to the backend: the user's text plus the contents
    /// of the @ referenced files, capped so a click can't blow the budget.
    fn build_prompt(&self, text: &str, context: &[String], ctx: &Invocation) -> String {
        let mut out = String::from(text);
        let project = ctx.project();
        let max = host::setting_number("maxContextFiles")
            .map(|n| (n as usize).clamp(1, MAX_CONTEXT_FILES))
            .unwrap_or(6);
        for path in context.iter().take(max) {
            let body = project
                .as_ref()
                .and_then(|p| p.read_file(path).ok())
                .unwrap_or_default();
            if body.is_empty() {
                continue;
            }
            let mut body = body;
            let mut end = MAX_FILE_CHARS.min(body.len());
            while end > 0 && !body.is_char_boundary(end) {
                end -= 1;
            }
            body.truncate(end);
            out.push_str(&format!("\n\n--- {path} ---\n{body}\n"));
        }
        out
    }

    /// Route A: derive a native Agent task. The host opens it unsent in the
    /// Agents window with the prompt prefilled; permissions, worktrees and
    /// Diff are entirely the IDE's.
    ///
    /// `start_agent_task` blocks until the host has created the task, which
    /// can take longer than the 5 s plugin-call budget (the host then kills
    /// and restarts the instance, and the page never hears back). An open task
    /// lifts the budget to 60 s.
    fn route_agent(&self, view: &str, provider: &str, prompt: &str) -> Result<(), Error> {
        let _ = host::log(LogLevel::Info, &format!("route_agent: provider={provider}"));
        let task = host::begin_task("AA GUI: 创建 Agent 任务", true);
        task.report(0, None, Some("正在创建原生 Agent 任务…"));
        let _ = push(view, json!({ "op": "status", "text": "正在创建原生 Agent 任务…" }));
        let created = host::start_agent_task(&NewTask {
            provider: provider.into(),
            prompt: prompt.into(),
            fork: None,
        });
        drop(task);
        match created {
            Ok(task_id) => {
                host::notify(
                    NotificationLevel::Info,
                    "AA GUI",
                    &format!("已创建 Agent 任务 {task_id}，请在 Agents 窗口审阅后发送"),
                );
                push(view, json!({ "op": "done", "sessionId": task_id }))?;
                push(view, json!({ "op": "status", "text": "任务已在 Agents 窗口打开（未发送）" }))
            }
            Err(err) => {
                if capability(&err).as_deref() == Some("agents") {
                    // Graceful degradation: the page shows an actionable
                    // error with a "去授权" button; never crash the instance.
                    let _ = host::copy_to_clipboard(prompt);
                }
                report_error(view, &err);
                Ok(())
            }
        }
    }

    /// Resolve the endpoint both API routes share: a model picked in the
    /// composer wins, then the active provider's main model, then the
    /// IDE-owned setting; a provider enabled in the custom settings panel also
    /// wins for base URL, secret name and auth mode.
    fn resolve_endpoint(&self, provider: &str, model_override: Option<&str>) -> ApiEndpoint {
        let cfg = self.settings();
        let active = active_provider(&cfg);
        let model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                active
                    .as_ref()
                    .and_then(|p| p["model"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| {
                setting_or(
                    "model",
                    if provider == "openai" { "gpt-4o-mini" } else { "claude-sonnet-4-5" },
                )
            });
        let secret = active
            .as_ref()
            .and_then(|p| p["secretName"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                (if provider == "openai" { "openai-key" } else { "anthropic-key" }).to_string()
            });
        // A custom gateway base URL: the active provider's Base URL first, then
        // the API Base URL setting. net:setting:apiBaseUrl /
        // net.http:setting:apiBaseUrl only grant the host the user approved in
        // Settings; anything else comes back as Denied and is reported by the
        // callers.
        let custom_base = active
            .as_ref()
            .and_then(|p| p["baseUrl"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                host::setting_string("apiBaseUrl")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
        let path = if provider == "openai" { "/v1/chat/completions" } else { "/v1/messages" };
        let url = match &custom_base {
            Some(base) => join_base(base, path),
            None => {
                if provider == "openai" {
                    "https://api.openai.com/v1/chat/completions".to_string()
                } else {
                    "https://api.anthropic.com/v1/messages".to_string()
                }
            }
        };
        // Claude Code sends ANTHROPIC_AUTH_TOKEN as `Authorization: Bearer`.
        // A custom gateway keeps that behaviour by default; authMode can pin
        // x-api-key or bearer explicitly for a provider.
        let auth_mode = active.as_ref().and_then(|p| p["authMode"].as_str()).unwrap_or("");
        let bearer = match auth_mode {
            "bearer" => true,
            "x-api-key" => false,
            _ => provider != "openai" && custom_base.is_some(),
        };
        let use_auth_header = provider == "openai" || bearer;
        let header_name = if use_auth_header { "authorization" } else { "x-api-key" };
        let header_value = if use_auth_header {
            format!("Bearer {{{{secret:{secret}}}}}")
        } else {
            format!("{{{{secret:{secret}}}}}")
        };
        let api_timeout = host::setting_number("apiTimeoutMs")
            .unwrap_or(30_000.0)
            .clamp(5_000.0, 120_000.0) as u64;
        ApiEndpoint {
            model,
            secret,
            custom_base,
            url,
            header_name: header_name.to_string(),
            header_value,
            api_timeout,
        }
    }

    /// Route B: HTTPS API with SSE streaming (fetch_stream, API 1.19).
    /// The key never reaches this process: {{secret:...}} is expanded by the
    /// host on the way out.
    ///
    /// Everything here happens inside a host task: the 5 s plugin-call budget
    /// would otherwise kill the instance on any reply slower than 5 s. Each
    /// `report` / `is_cancelled` renews the 60 s task budget, so a stream that
    /// keeps producing tokens (or is still being polled) is never cut off.
    fn route_api(
        &mut self,
        view: &str,
        provider: &str,
        prompt: &str,
        model_override: Option<&str>,
    ) -> Result<(), Error> {
        let ep = self.resolve_endpoint(provider, model_override);
        let model = ep.model.clone();
        let url = ep.url.clone();
        let custom_base = ep.custom_base.clone();
        let api_timeout = ep.api_timeout;
        // Chat mode is a conversation too: without the stored history the
        // model has no idea what "还原一下" refers to.
        let messages = conversation_messages(&self.active().messages, prompt);
        let body = if provider == "openai" {
            json!({
                "model": model,
                "stream": true,
                "messages": messages
            })
        } else {
            json!({
                "model": model,
                "max_tokens": 2048,
                "stream": true,
                "messages": messages
            })
        };
        if !host::secret_is_set(&ep.secret) {
            report_error(view, &Error::Denied("secrets".into()));
            return Ok(());
        }
        let _ = host::log(
            LogLevel::Info,
            &format!("route_api: provider={provider} model={model} url={url} secret={}", ep.secret),
        );
        let req = ep.request(&body, api_timeout);

        let task = host::begin_task("AA GUI: 生成回复", true);
        task.report(0, None, Some(&format!("正在请求 {model}…")));
        let res = match host::fetch_stream(&req) {
            Ok(res) => res,
            Err(err) if capability(&err).is_some() && custom_base.is_some() => {
                drop(task);
                let _ = push(view, json!({
                    "op": "error",
                    "capability": capability(&err),
                    "page": "general",
                    "message": format!(
                        "自定义请求地址 {url} 未获授权（{}）。该主机尚未在 IDE 里获得批准：请点下方「打开通用设置」，在 设置 › 插件 › AA GUI › 通用（General）的「API Base URL（自定义网关）」填入同一地址并保存/应用，在弹出的对话框里点「允许」；也可以在 设置 › 插件 › AA GUI 的权限列表里对显示为「待批准」的主机点「允许」。授权后该主机的所有端口都可用。",
                        error_text(&err)
                    )
                }));
                return Ok(());
            }
            Err(err) => {
                drop(task);
                return Err(err);
            }
        };
        let status = res.status();
        if !(200..300).contains(&status) {
            let detail = read_error_body(&res);
            drop(task);
            let _ = host::log(LogLevel::Warn, &format!("route_api: HTTP {status} {detail}"));
            push(view, json!({
                "op": "error",
                "message": api_failure_text(status, &model, &detail)
            }))?;
            return Ok(());
        }
        if !looks_like_event_stream(&res.headers()) {
            // Some gateways answer 200 with a JSON error or a non-stream body.
            let detail = read_error_body(&res);
            drop(task);
            push(view, json!({
                "op": "error",
                "message": format!("模型接口未返回流式响应（HTTP {status}，模型 {model}）：{detail}")
            }))?;
            return Ok(());
        }
        let mut events = res.events();
        // Alive signal for the page watchdog and the status line.
        push(view, json!({ "op": "status", "text": format!("已连接 {model}，等待回复…") }))?;

        let mut reply = String::new();
        let mut chunks: u32 = 0;
        let mut idle_ms: u64 = 0;
        let mut cancelled = false;
        let mut stream_error: Option<String> = None;
        // `send` already cleared cancel_requested; a `cancel` message that
        // arrives while the stream is running sets it and is honoured here
        // (the IDE's own task cancel is honoured through `task.is_cancelled`).
        loop {
            if self.cancel_requested || task.is_cancelled() {
                cancelled = true;
                break;
            }
            match events.next(2_000)? {
                Some(event) => {
                    idle_ms = 0;
                    if event.data == "[DONE]" {
                        break;
                    }
                    let value: Value = serde_json::from_str(&event.data).unwrap_or_default();
                    if value["type"].as_str() == Some("error") {
                        let detail = api_error_detail(event.data.as_bytes());
                        stream_error = Some(api_failure_text(status, &model, &detail));
                        break;
                    }
                    let text = extract_delta(provider, &value);
                    if !text.is_empty() {
                        reply.push_str(&text);
                        chunks += 1;
                        task.report(chunks, None, Some("正在接收回复…"));
                        push(view, json!({ "op": "delta", "text": text }))?;
                    }
                }
                None => {
                    // `None` means either the body ended or this read brought
                    // nothing within 2 s — `is_done` tells which. An idle read
                    // is not the end of the stream.
                    if events.is_done() {
                        break;
                    }
                    idle_ms += 2_000;
                    if idle_ms > api_timeout {
                        stream_error = Some(format!(
                            "模型接口在 {api_timeout} ms 内没有返回新数据，已停止等待（模型 {model}）"
                        ));
                        break;
                    }
                }
            }
        }
        drop(task);
        if let Some(message) = stream_error {
            let _ = host::log(LogLevel::Warn, &format!("route_api: stream error: {message}"));
            push(view, json!({ "op": "error", "message": message }))?;
            return Ok(());
        }
        if !reply.is_empty() {
            self.record("assistant", &reply);
        }
        if cancelled {
            push(view, json!({ "op": "done" }))?;
            push(view, json!({ "op": "status", "text": "已停止生成" }))?;
            return Ok(());
        }
        push(view, json!({ "op": "done" }))
    }

    /// Route D: AA GUI executes the task itself. Inside one host task the
    /// plugin loops: call the provider (non-streaming, so any model works and
    /// the whole reply is easy to parse), read the ```aa-gui tool blocks, run
    /// them against the open project (read / list / search / write) and feed
    /// the results back, until the model answers without a tool block or
    /// MAX_CODING_ROUNDS is hit. No native Agent task is created and no shell
    /// command is run; writing files needs `project.write`.
    fn route_coding(
        &mut self,
        view: &str,
        provider: &str,
        prompt: &str,
        model_override: Option<&str>,
        ctx: &Invocation,
    ) -> Result<(), Error> {
        let ep = self.resolve_endpoint(provider, model_override);
        let model = ep.model.clone();
        let url = ep.url.clone();
        let custom_base = ep.custom_base.clone();
        if !host::secret_is_set(&ep.secret) {
            report_error(view, &Error::Denied("secrets".into()));
            return Ok(());
        }
        let root = ctx.project().and_then(|p| p.root().ok()).unwrap_or_default();
        let files: Vec<String> = project_files(ctx).iter().map(|p| relativize(&root, p)).collect();
        let system = coding_system_prompt(&root, &files);
        // Seed the tool loop with the chat history: follow-ups like "撤回" /
        // "还原一下" must see what was asked and what AA GUI did last turn.
        let mut messages = conversation_messages(&self.active().messages, prompt);
        let _ = host::log(
            LogLevel::Info,
            &format!("route_coding: provider={provider} model={model} url={url}"),
        );

        let task = host::begin_task("AA GUI: 执行任务", true);
        let mut shown = String::new();
        let mut cancelled = false;
        let mut repairs = 0u32;

        for round in 0..MAX_CODING_ROUNDS {
            if self.cancel_requested || task.is_cancelled() {
                cancelled = true;
                break;
            }
            let progress = format!("第 {} 轮：正在请求 {model}…", round + 1);
            task.report(round as u32, Some(MAX_CODING_ROUNDS as u32), Some(&progress));
            push(view, json!({ "op": "status", "text": progress }))?;

            let body = if provider == "openai" {
                let mut msgs: Vec<Value> = vec![json!({ "role": "system", "content": system })];
                msgs.extend(messages.iter().cloned());
                json!({ "model": model, "stream": false, "messages": msgs })
            } else {
                json!({
                    "model": model,
                    "max_tokens": 4096,
                    "stream": false,
                    "system": system,
                    "messages": messages
                })
            };
            let timeout = (ep.api_timeout * 2).clamp(30_000, 120_000);
            let req = ep.request(&body, timeout);
            let res = match host::fetch(&req) {
                Ok(res) => res,
                Err(err) if capability(&err).is_some() && custom_base.is_some() => {
                    drop(task);
                    let _ = push(view, json!({
                        "op": "error",
                        "capability": capability(&err),
                        "page": "general",
                        "message": format!(
                            "自定义请求地址 {url} 未获授权（{}）。该主机尚未在 IDE 里获得批准：请点下方「打开通用设置」，在 设置 › 插件 › AA GUI › 通用（General）的「API Base URL（自定义网关）」填入同一地址并保存/应用，在弹出的对话框里点「允许」；也可以在 设置 › 插件 › AA GUI 的权限列表里对显示为「待批准」的主机点「允许」。授权后该主机的所有端口都可用。",
                            error_text(&err)
                        )
                    }));
                    return Ok(());
                }
                Err(err) => {
                    drop(task);
                    return Err(err);
                }
            };
            let status = res.status;
            if !(200..300).contains(&status) {
                let detail = api_error_detail(&res.body);
                drop(task);
                let _ = host::log(LogLevel::Warn, &format!("route_coding: HTTP {status} {detail}"));
                push(view, json!({
                    "op": "error",
                    "message": api_failure_text(status, &model, &detail)
                }))?;
                return Ok(());
            }
            let reply = match completion_text(provider, &res.body) {
                Ok(reply) => reply,
                Err(detail) => {
                    drop(task);
                    push(view, json!({
                        "op": "error",
                        "message": api_failure_text(status, &model, &detail)
                    }))?;
                    return Ok(());
                }
            };
            let (display, calls) = parse_tool_blocks(&reply);
            // The model sometimes drops the `aa-gui` language tag and writes
            // the commands in plain code blocks. That text is not a result for
            // the user: ask once for the right format and keep the loop alive.
            if calls.is_empty() && looks_like_tool_commands(&display) && repairs < 2
                && round + 1 < MAX_CODING_ROUNDS
            {
                repairs += 1;
                let note = format!("第 {} 轮：模型用了错误的工具格式，正在要求它按 aa-gui 代码块重试…", round + 1);
                push(view, json!({ "op": "status", "text": note }))?;
                messages.push(json!({ "role": "assistant", "content": reply }));
                messages.push(json!({ "role": "user", "content": FORMAT_REPAIR }));
                task.report(round as u32, Some(MAX_CODING_ROUNDS as u32), Some(&note));
                continue;
            }
            if !display.is_empty() {
                push(view, json!({ "op": "delta", "text": format!("{display}\n\n") }))?;
                shown.push_str(&display);
                shown.push_str("\n\n");
            }
            if calls.is_empty() {
                if shown.trim().is_empty() {
                    drop(task);
                    push(view, json!({ "op": "error", "message": format!("模型返回了空回复（模型 {model}）") }))?;
                    return Ok(());
                }
                break;
            }
            // Feed the assistant's raw turn (tool blocks included) back, then
            // the ordered results of every block as the next user message.
            messages.push(json!({ "role": "assistant", "content": reply }));
            let mut results = String::new();
            let mut steps = String::new();
            let mut denied: Option<Error> = None;
            for call in calls.into_iter().take(MAX_TOOL_CALLS_PER_ROUND) {
                if self.cancel_requested || task.is_cancelled() {
                    cancelled = true;
                    break;
                }
                match execute_tool(ctx, &root, &call) {
                    Ok(out) => {
                        steps.push_str(&format!("- {}\n", out.step));
                        results.push_str(&out.result);
                        if !out.result.ends_with('\n') {
                            results.push('\n');
                        }
                    }
                    Err(err) => {
                        denied = Some(err);
                        break;
                    }
                }
            }
            if !steps.is_empty() {
                push(view, json!({ "op": "delta", "text": format!("{steps}\n") }))?;
                shown.push_str(&steps);
                shown.push('\n');
            }
            task.report((round as u32 + 1).min(MAX_CODING_ROUNDS as u32), Some(MAX_CODING_ROUNDS as u32), Some("正在执行工具…"));
            if let Some(err) = denied {
                drop(task);
                if !shown.trim().is_empty() {
                    self.record("assistant", shown.trim());
                }
                report_error(view, &err);
                return Ok(());
            }
            if cancelled {
                break;
            }
            if round + 1 == MAX_CODING_ROUNDS {
                let note = format!("（已达到最大工具轮数 {MAX_CODING_ROUNDS}，任务暂停：可以再发一条消息让它继续）\n");
                push(view, json!({ "op": "delta", "text": note }))?;
                shown.push_str(&note);
                break;
            }
            messages.push(json!({
                "role": "user",
                "content": format!("工具执行结果：\n{results}\n请根据结果继续；完成后再用中文总结，不要再输出 aa-gui 代码块。")
            }));
        }
        drop(task);
        if !shown.trim().is_empty() {
            self.record("assistant", shown.trim());
        }
        if cancelled {
            push(view, json!({ "op": "done" }))?;
            push(view, json!({ "op": "status", "text": "已停止执行" }))?;
            return Ok(());
        }
        push(view, json!({ "op": "done" }))
    }

    fn send(&mut self, view: &str, m: &Value, ctx: &Invocation) -> Result<(), Error> {
        if self.streaming {
            push(view, json!({ "op": "error", "message": "正在生成中，请先停止" }))?;
            return Ok(());
        }
        let text = m["text"].as_str().unwrap_or("").trim().to_string();
        if text.is_empty() {
            push(view, json!({ "op": "error", "message": "请输入内容" }))?;
            return Ok(());
        }
        let context: Vec<String> = m["context"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["path"].as_str().map(str::to_string))
                    .take(MAX_CONTEXT_FILES)
                    .collect()
            })
            .unwrap_or_default();
        let cfg = self.settings();
        let active = active_provider(&cfg);
        let provider = active
            .as_ref()
            .map(api_provider_of)
            .map(str::to_string)
            .unwrap_or_else(|| {
                m["provider"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| setting_or("provider", "claude"))
            });
        let ide_backend = setting_or("backend", "agent");
        let requested = m["backend"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| ide_backend.clone());
        let backend = decide_backend(active.is_some(), &requested, &ide_backend).to_string();
        // Optional per-message model override from the composer's model picker.
        let model_override: Option<String> = m["model"]
            .as_str()
            .map(|s| s.trim().chars().take(120).collect::<String>())
            .filter(|s| !s.is_empty());
        let prompt = self.build_prompt(&text, &context, ctx);
        self.record("user", &text);
        self.streaming = true;
        self.cancel_requested = false;
        let result = match backend.as_str() {
            "coding" => self.route_coding(view, &provider, &prompt, model_override.as_deref(), ctx),
            "api" => self.route_api(view, &provider, &prompt, model_override.as_deref()),
            "cli" => push(view, json!({
                "op": "error",
                "message": "路线 C（本机 CLI）尚未实现，请在设置中切换后端"
            })),
            _ => self.route_agent(view, &provider, &prompt),
        };
        self.streaming = false;
        if let Err(err) = result {
            report_error(view, &err);
        }
        Ok(())
    }

    fn ask_selection(&self, view: &str, ctx: &Invocation) -> Result<(), Error> {
        let editor = ctx.editor().ok_or("当前没有打开的编辑器")?;
        let doc = editor.document()?;
        let selections = editor.selections()?;
        let picked = selections.iter().find(|r| {
            r.start.line != r.end.line || r.start.character != r.end.character
        });
        let text = picked.map(|r| slice_range(&doc.text, r)).unwrap_or_default();
        let prompt = if text.is_empty() {
            "请解释当前文件的作用".to_string()
        } else {
            format!("请解释以下代码：\n```\n{text}\n```")
        };
        let path = editor.path();
        push(view, json!({ "op": "prompt", "text": prompt }))?;
        push(view, json!({
            "op": "context",
            "files": project_files(ctx),
            "chips": [{ "path": path }]
        }))
    }

    fn insert_file(&self, view: &str, m: &Value, ctx: &Invocation) -> Result<(), Error> {
        let path = m["path"].as_str().unwrap_or("").to_string();
        if path.is_empty() {
            return Ok(());
        }
        let exists = ctx
            .project()
            .and_then(|p| p.read_file(&path).ok())
            .is_some();
        if !exists {
            push(view, json!({ "op": "status", "text": format!("{path} 无法读取") }))?;
            return Ok(());
        }
        push(view, json!({
            "op": "context",
            "files": project_files(ctx),
            "chips": [{ "path": path }]
        }))
    }

    /// Apply AI-suggested edits into the focused editor (editor.write).
    fn apply_edit(&self, view: &str, m: &Value, ctx: &Invocation) -> Result<(), Error> {
        let editor = ctx.editor().ok_or("当前没有打开的编辑器")?;
        let doc = editor.document()?;
        let edits: Vec<TextEdit> = m["edits"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        Some(TextEdit {
                            range: Range::new(
                                Position::new(
                                    e["startLine"].as_u64().unwrap_or(0) as u32,
                                    e["startCharacter"].as_u64().unwrap_or(0) as u32,
                                ),
                                Position::new(
                                    e["endLine"].as_u64().unwrap_or(0) as u32,
                                    e["endCharacter"].as_u64().unwrap_or(0) as u32,
                                ),
                            ),
                            text: e["text"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if edits.is_empty() {
            return Ok(());
        }
        editor.apply_edits(doc.version, &edits)?;
        push(view, json!({ "op": "status", "text": "改动已应用到编辑器" }))
    }

    /* ---------------------- settings page actions ---------------------- */

    /// Settings pages are owned by the IDE: `host::setting` reads the user's
    /// value (or the schema default) as JSON, but a plugin never writes them.
    fn provider_rows(&self) -> Vec<Value> {
        host::setting("providers")
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    }

    /// "Test provider": report what is configured and whether credentials are
    /// available, without sending anything over the network.
    fn test_provider(&self) {
        let cfg = self.settings();
        let custom = cfg["providers"].as_array().cloned().unwrap_or_default();
        let rows = if custom.is_empty() { self.provider_rows() } else { custom };
        let active: Vec<&Value> = rows
            .iter()
            .filter(|r| r["enabled"].as_bool().unwrap_or(true))
            .collect();
        let cli_login = cfg["useCliLogin"].as_bool().unwrap_or(false)
            || host::setting_bool("useCliLogin").unwrap_or(false);
        let secret_ready =
            host::secret_is_set("anthropic-key") || host::secret_is_set("openai-key") || cli_login;
        if active.is_empty() {
            host::notify(
                NotificationLevel::Warning,
                "AA GUI",
                "没有启用的供应商：请在 AA GUI 设置面板里点「添加」",
            );
            return;
        }
        let name = active[0]["name"].as_str().unwrap_or("未命名");
        let kind = active[0]["kind"].as_str().unwrap_or("claude-code");
        host::notify(
            NotificationLevel::Info,
            "AA GUI",
            &format!(
                "供应商 {name}（{kind}）配置已加载，共 {} 条启用；凭据{}",
                active.len(),
                if secret_ready { "已就绪" } else { "未配置，请在设置页添加 API Key 或启用 CLI 登录信息" }
            ),
        );
    }

    /// "Export": copy the configured rows as pretty JSON to the clipboard.
    fn export_providers(&self) {
        let rows = self.provider_rows();
        let text = serde_json::to_string_pretty(&json!({ "providers": rows }))
            .unwrap_or_else(|_| "{\"providers\":[]}".into());
        if host::copy_to_clipboard(&text).is_ok() {
            host::notify(
                NotificationLevel::Info,
                "AA GUI",
                &format!("已复制 {} 条供应商配置到剪贴板", rows.len()),
            );
        } else {
            host::notify(
                NotificationLevel::Warning,
                "AA GUI",
                "复制失败：需要 clipboard 能力，请在插件权限页授权",
            );
        }
    }

    /// "Import": read JSON from the clipboard, validate it, then point at the
    /// settings table. The IDE owns settings, so the plugin cannot write them.
    fn import_providers(&self) {
        let text = host::read_clipboard()
            .ok()
            .and_then(|c| c.text)
            .unwrap_or_default();
        let rows = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v["providers"]
                    .as_array()
                    .or_else(|| v.as_array())
                    .cloned()
            })
            .unwrap_or_default();
        let _ = host::open_settings(Some("providers"));
        if rows.is_empty() {
            host::notify(
                NotificationLevel::Warning,
                "AA GUI",
                "剪贴板里没有可识别的供应商 JSON；若是 Claude settings.json（env 配置），请在 AA GUI 设置面板的「导入」里粘贴",
            );
        } else {
            host::notify(
                NotificationLevel::Info,
                "AA GUI",
                &format!(
                    "已读取 {} 条供应商；设置值由 IDE 管理，请在 Providers 表格中手动添加对应行",
                    rows.len()
                ),
            );
        }
    }
}

impl Plugin for Main {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        self.load();
        Ok(())
    }

    fn deactivate(&mut self) {
        self.persist();
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "ask" => {
                host::reveal_view(VIEW)?;
                self.ask_selection(VIEW, ctx)?;
                Ok(None)
            }
            "focus" => {
                host::reveal_view(VIEW)?;
                push(VIEW, json!({ "op": "focus-input" }))?;
                Ok(None)
            }
            "new-session" => {
                self.new_session();
                self.persist();
                push(VIEW, self.session_message())?;
                Ok(None)
            }
            "test-provider" => {
                self.test_provider();
                Ok(None)
            }
            "import-providers" => {
                self.import_providers();
                Ok(None)
            }
            "export-providers" => {
                self.export_providers();
                Ok(None)
            }
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }
}

impl Views for Main {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        // web = "web/index.html" renders the tool window; this is only the
        // declarative fallback/status surface of the view-provider export.
        Ok(View::message("AA GUI — 由网页视图渲染"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        let ViewEvent::Message(text) = event else {
            return Ok(());
        };
        let Ok(m) = serde_json::from_str::<Value>(&text) else {
            return Ok(());
        };
        let key = snapshot_key(view, ctx);
        match m["op"].as_str() {
            Some("ready") => {
                if let Some(state) = self.snapshots.get(&key) {
                    push(view, json!({ "op": "restore", "state": state }))?;
                }
                push(view, self.session_message())?;
                push(view, json!({ "op": "context", "files": project_files(ctx) }))?;
            }
            Some("state") => {
                if let Some(state) = m.get("state").and_then(sanitize_snapshot) {
                    self.snapshots.insert(key, state);
                }
            }
            Some("send") => self.send(view, &m, ctx)?,
            Some("cancel") => {
                self.cancel_requested = true;
                self.streaming = false;
                push(view, json!({ "op": "done" }))?;
            }
            Some("new-session") => {
                self.new_session();
                self.persist();
                push(view, self.session_message())?;
            }
            Some("insert-file") => self.insert_file(view, &m, ctx)?,
            Some("ask-selection") => {
                if let Err(err) = self.ask_selection(view, ctx) {
                    report_error(view, &err);
                }
            }
            Some("apply-edit") => {
                if let Err(err) = self.apply_edit(view, &m, ctx) {
                    report_error(view, &err);
                }
            }
            Some("open-settings") => {
                let _ = host::open_settings(Some(settings_page(&m)));
            }
            Some("open-permissions") => {
                let _ = host::open_permissions();
            }
            Some("get-settings") => {
                push(view, json!({ "op": "settings", "settings": self.settings() }))?;
            }
            Some("save-settings") => {
                let raw = m.get("settings").unwrap_or(&Value::Null);
                match self.write_settings(raw) {
                    Ok(()) => push(view, json!({ "op": "settings-saved", "message": "配置已保存" }))?,
                    Err(err) => {
                        push(view, json!({ "op": "status", "text": format!("保存失败：{err}") }))?
                    }
                }
            }
            Some("set-active-model") => {
                // The composer's model picker: switch the active provider's
                // main model to a model listed in its modelMap / custom models.
                let model: String = m["model"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(120)
                    .collect();
                if model.is_empty() {
                    push(view, json!({ "op": "status", "text": "模型 ID 为空，未切换" }))?;
                } else {
                    let mut cfg = self.settings();
                    let active_id = cfg["activeId"].as_str().unwrap_or("").to_string();
                    let mut changed = false;
                    if !active_id.is_empty() {
                        if let Some(list) = cfg["providers"].as_array_mut() {
                            for p in list.iter_mut() {
                                if p["id"].as_str() == Some(active_id.as_str()) {
                                    p["model"] = json!(model);
                                    changed = true;
                                    break;
                                }
                            }
                        }
                    }
                    if changed {
                        match self.write_settings(&cfg) {
                            Ok(()) => push(view, json!({
                                "op": "settings-saved",
                                "message": format!("已切换模型：{model}")
                            }))?,
                            Err(err) => push(view, json!({
                                "op": "status",
                                "text": format!("切换模型失败：{err}")
                            }))?,
                        }
                    } else {
                        push(view, json!({
                            "op": "status",
                            "text": "还没有启用的供应商，无法切换模型：请先在设置里启用一个供应商"
                        }))?;
                    }
                }
            }
            Some("export-settings") => {
                let text = serde_json::to_string_pretty(&self.settings()).unwrap_or_default();
                let msg = if host::copy_to_clipboard(&text).is_ok() {
                    "配置 JSON 已复制到剪贴板"
                } else {
                    "复制失败：需要 clipboard 能力，请在插件权限页授权"
                };
                push(view, json!({ "op": "status", "text": msg }))?;
            }
            Some("store-secret") => {
                // The value comes straight from a pasted Claude settings.json.
                // It is written to the OS keychain and never echoed, stored or
                // logged; only the secret name travels back in the status line.
                let name = m["name"].as_str().unwrap_or("");
                let value = m["value"].as_str().unwrap_or("");
                let text = if !matches!(name, "anthropic-key" | "openai-key") {
                    "密钥名无效：只支持 anthropic-key / openai-key".to_string()
                } else if value.is_empty() {
                    "密钥为空，未写入钥匙串".to_string()
                } else {
                    // Writing to the OS keychain can block on a credential
                    // prompt; keep it inside a task so the 5 s call budget
                    // does not kill the instance mid-import.
                    let task = host::begin_task("AA GUI: 写入密钥", false);
                    let result = host::secret_set(name, value);
                    drop(task);
                    match result {
                        Ok(()) => format!("API Key 已写入系统钥匙串（{name}），插件不会读回"),
                        Err(err) => format!("写入系统钥匙串失败：{}", error_text(&err)),
                    }
                };
                push(view, json!({ "op": "status", "text": text }))?;
            }
            Some("import-settings") => {
                // Hand the clipboard text to the page: both the Claude
                // settings.json mapping and the AA GUI export live in
                // settings.js, so one code path recognises either format.
                match host::read_clipboard() {
                    Ok(c) => {
                        let text = c.text.unwrap_or_default();
                        if text.trim().is_empty() {
                            push(view, json!({ "op": "status", "text": "剪贴板里没有文本" }))?;
                        } else if text.len() > 100_000 {
                            push(view, json!({ "op": "status", "text": "剪贴板内容过长，已忽略" }))?;
                        } else {
                            push(view, json!({ "op": "clipboard-json", "text": text }))?;
                        }
                    }
                    Err(err) => {
                        push(view, json!({
                            "op": "status",
                            "text": format!("读取剪贴板失败：{}（需 clipboard.read 授权）", error_text(&err))
                        }))?;
                    }
                }
            }
            Some("test-provider") => self.test_provider(),
            // "open-diff", "pty-*", ... are handled by the IDE's page protocol.
            _ => {}
        }
        Ok(())
    }
}

register_plugin!(Main, views);

/* ------------------------------ unit tests ------------------------------ */

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_is_versioned_and_cannot_carry_drafts() {
        let incoming = json!({
            "version": 1,
            "provider": "codex",
            "backend": "api",
            "chips": [{"path": "src/lib.rs"}, {"path": "Cargo.toml"}],
            "draft": "a half written secret",
            "apiKey": "sk-should-not-be-kept"
        });
        let clean = sanitize_snapshot(&incoming).unwrap();
        assert_eq!(clean["version"], 1);
        assert_eq!(clean["provider"], "codex");
        assert_eq!(clean["chips"].as_array().unwrap().len(), 2);
        assert!(clean.get("draft").is_none());
        assert!(clean.get("apiKey").is_none());
        assert!(sanitize_snapshot(&json!({ "version": 2, "chips": [] })).is_none());

        // Mode picked in the composer is kept; junk falls back to auto and an
        // old snapshot without "mode" restores as auto (never as a pinned agent).
        let picked = sanitize_snapshot(&json!({ "version": 1, "mode": "agent", "chips": [] })).unwrap();
        assert_eq!(picked["mode"], "agent");
        let coding = sanitize_snapshot(&json!({ "version": 1, "mode": "coding", "chips": [] })).unwrap();
        assert_eq!(coding["mode"], "coding");
        let junk = sanitize_snapshot(&json!({ "version": 1, "mode": "rm -rf /", "chips": [] })).unwrap();
        assert_eq!(junk["mode"], "auto");
        let legacy = sanitize_snapshot(&json!({ "version": 1, "backend": "agent" })).unwrap();
        assert_eq!(legacy["mode"], "auto");
    }

    #[test]
    fn open_settings_lands_on_general_by_default_and_only_known_pages() {
        // No page (or junk) => General, where API Base URL / host approval lives.
        assert_eq!(settings_page(&json!({ "op": "open-settings" })), "general");
        assert_eq!(settings_page(&json!({ "op": "open-settings", "page": "../secrets" })), "general");
        assert_eq!(settings_page(&json!({ "op": "open-settings", "page": 7 })), "general");
        // Declared pages are honoured, trimmed.
        assert_eq!(settings_page(&json!({ "op": "open-settings", "page": "providers" })), "providers");
        assert_eq!(settings_page(&json!({ "op": "open-settings", "page": " models " })), "models");
        assert_eq!(settings_page(&json!({ "op": "open-settings", "page": "general" })), "general");
    }

    #[test]
    fn range_slicing_respects_utf16_columns() {
        let text = "alpha\nβ中国\nomega";
        // line 1: "β中国" — β is 1 UTF-16 unit, 中/国 1 each.
        let r = Range::new(Position::new(1, 1), Position::new(1, 3));
        assert_eq!(slice_range(text, &r), "中国");
        let all = Range::new(Position::new(0, 0), Position::new(2, 5));
        assert_eq!(slice_range(text, &all), text);
    }

    #[test]
    fn stream_delta_extracts_both_provider_shapes() {
        let anthropic = json!({ "type": "content_block_delta", "delta": { "text": "hi" } });
        let openai = json!({ "choices": [{ "delta": { "content": "yo" } }] });
        assert_eq!(extract_delta("claude", &anthropic), "hi");
        assert_eq!(extract_delta("openai", &openai), "yo");
    }

    #[test]
    fn protocol_values_are_serialisable() {
        let msg = json!({
            "op": "delta",
            "text": "增量 token",
            "sessionId": "s1"
        });
        let s = msg.to_string();
        assert!(serde_json::from_str::<Value>(&s).is_ok());
    }

    #[test]
    fn settings_sanitizer_whitelists_fields_and_secrets() {
        let incoming = json!({
            "activeId": "p1",
            "backend": "rm -rf /",
            "useCliLogin": true,
            "inject": "should disappear",
            "providers": [{
                "id": "p1",
                "name": "公司专业账号",
                "kind": "made-up-kind",
                "group": "unknown",
                "secretName": "arbitrary-secret",
                "keyHint": "sk-abcdef…",
                "model": "claude-sonnet-4-5",
                "enabled": true,
                "apiKey": "sk-must-not-be-stored"
            }],
            "models": [{ "id": "m1", "contextWindow": 999999999999u64, "provider": "evil" }]
        });
        let clean = sanitize_settings(&incoming);
        assert_eq!(clean["providers"].as_array().unwrap().len(), 1);
        let p = &clean["providers"][0];
        assert_eq!(p["kind"], "openai-compatible");
        assert_eq!(p["group"], "claude-code");
        assert_eq!(p["secretName"], "");
        assert!(p.get("apiKey").is_none());
        assert_eq!(clean["backend"], "agent");
        assert!(clean.get("inject").is_none());
        assert_eq!(clean["models"][0]["provider"], "other");
        assert_eq!(clean["models"][0]["contextWindow"], 10_000_000);
        assert_eq!(clean["useCliLogin"], true);
    }

    #[test]
    fn active_provider_drives_api_provider() {
        let cfg = sanitize_settings(&json!({
            "activeId": "p2",
            "providers": [
                { "id": "p1", "kind": "claude-code" },
                { "id": "p2", "kind": "openai-compatible", "model": "deepseek-chat" }
            ]
        }));
        let active = active_provider(&cfg).unwrap();
        assert_eq!(active["model"], "deepseek-chat");
        assert_eq!(api_provider_of(&active), "openai");
        let empty = sanitize_settings(&json!({ "activeId": "missing" }));
        assert_eq!(empty["activeId"], "");
        assert!(active_provider(&empty).is_none());
    }

    #[test]
    fn claude_provider_fields_survive_sanitizer_without_the_token() {
        let incoming = json!({
            "activeId": "p-claude",
            "providers": [{
                "id": "p-claude",
                "name": "Claude 配置 · 192.168.11.150",
                "kind": "claude-code",
                "baseUrl": "http://192.168.11.150:8989/",
                "model": "deepseek-v4-pro",
                "authMode": "bearer",
                "modelMap": {
                    "sonnet": "deepseek-v4-pro",
                    "haiku": "deepseek-v4-flash",
                    "opus": "deepseek-flash",
                    "reasoning": "deepseek-v4-pro",
                    "fable": "deepseek-v4-pro",
                    "injected": "evil"
                },
                "secretName": "anthropic-key",
                "keyHint": "sk-…c1d2",
                "ANTHROPIC_AUTH_TOKEN": "sk-must-not-be-stored"
            }],
            "ANTHROPIC_AUTH_TOKEN": "sk-must-not-be-stored-either"
        });
        let clean = sanitize_settings(&incoming);
        let p = &clean["providers"][0];
        assert_eq!(p["baseUrl"], "http://192.168.11.150:8989/");
        assert_eq!(p["authMode"], "bearer");
        assert_eq!(p["modelMap"]["sonnet"], "deepseek-v4-pro");
        assert_eq!(p["modelMap"]["haiku"], "deepseek-v4-flash");
        assert!(p["modelMap"].get("injected").is_none());
        assert!(p.get("ANTHROPIC_AUTH_TOKEN").is_none());
        let text = clean.to_string();
        assert!(!text.contains("sk-must-not-be-stored"));

        // A non-http(s) base URL and an unknown auth mode are dropped.
        let hostile = sanitize_settings(&json!({
            "providers": [{ "baseUrl": "javascript:alert(1)", "authMode": "whatever" }]
        }));
        assert_eq!(hostile["providers"][0]["baseUrl"], "");
        assert_eq!(hostile["providers"][0]["authMode"], "");
    }

    #[test]
    fn join_base_handles_prefix_trailing_slash_and_v1() {
        assert_eq!(
            join_base("http://192.168.11.150:8989/", "/v1/messages"),
            "http://192.168.11.150:8989/v1/messages"
        );
        assert_eq!(
            join_base("https://api.anthropic.com", "/v1/messages"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            join_base("https://gateway.example.com/v1", "/v1/chat/completions"),
            "https://gateway.example.com/v1/chat/completions"
        );
        assert_eq!(
            join_base("https://gw.example.com/v1/messages", "/v1/messages"),
            "https://gw.example.com/v1/messages"
        );
        assert_eq!(
            join_base("https://gw.example.com/openai/", "/v1/chat/completions"),
            "https://gw.example.com/openai/v1/chat/completions"
        );
    }

    #[test]
    fn mode_picker_choices_are_honoured_and_auto_prefers_the_provider() {
        // auto (or a missing field) with an enabled provider → coding: AA GUI
        // runs the task itself (reads / writes project files) instead of
        // handing it to the IDE's native Agent. This is what the page sends by
        // default and what used to silently hit the agent route.
        assert_eq!(decide_backend(true, "auto", "agent"), "coding");
        assert_eq!(decide_backend(true, "", "agent"), "coding");
        assert_eq!(decide_backend(false, "auto", "agent"), "agent");
        assert_eq!(decide_backend(false, "auto", "api"), "coding");
        // Explicit picker choices win, even against an enabled provider:
        // "api" is the composer's 对话模式 (plain chat), "agent" the native
        // Agent task, "coding" the autonomous tool loop.
        assert_eq!(decide_backend(true, "api", "agent"), "api");
        assert_eq!(decide_backend(false, "api", "agent"), "api");
        assert_eq!(decide_backend(true, "agent", "agent"), "agent");
        assert_eq!(decide_backend(true, "coding", "agent"), "coding");
        assert_eq!(decide_backend(true, "cli", "agent"), "cli");
    }

    #[test]
    fn tool_blocks_are_parsed_and_stay_out_of_the_display_text() {
        let reply = "先看一下文件。\n\n```aa-gui\nread src/lib.rs\n```\n\n再改：\n```aa-gui\nwrite src/new file.txt\nline1\n  indented line\n```\n\n完成。";
        let (display, calls) = parse_tool_blocks(reply);
        assert_eq!(
            calls,
            vec![
                ToolCall::Read { path: "src/lib.rs".into() },
                ToolCall::Write { path: "src/new file.txt".into(), content: "line1\n  indented line".into() },
            ]
        );
        assert!(display.contains("先看一下文件。"), "{display}");
        assert!(display.contains("完成。"), "{display}");
        assert!(!display.contains("aa-gui"), "tool blocks are hidden from the bubble: {display}");
        assert!(!display.contains("indented line"), "file content stays out of the chat: {display}");
    }

    #[test]
    fn list_search_and_unknown_tool_blocks_parse_as_expected() {
        let reply = "```AA-GUI\nlist\n```\n```aa-gui\nlist src/**/*.rs\n```\n```aa-gui\nsearch fn main\n```\n```aa-gui\nsearch /fn\\s+main/\n```\n```aa-gui\nbogus x\n```";
        let (display, calls) = parse_tool_blocks(reply);
        assert_eq!(
            calls,
            vec![
                ToolCall::List { glob: "**/*".into() },
                ToolCall::List { glob: "src/**/*.rs".into() },
                ToolCall::Search { pattern: "fn main".into() },
                ToolCall::Search { pattern: "/fn\\s+main/".into() },
            ]
        );
        assert!(display.is_empty(), "nothing but blocks → no text for the user: {display}");

        // An unterminated block (reply cut off) is shown, never executed.
        let (display, calls) = parse_tool_blocks("打算写入：\n```aa-gui\nwrite a.txt\nhalf");
        assert!(calls.is_empty());
        assert!(display.contains("half"));
        // Ordinary code fences are left alone.
        let (display, calls) = parse_tool_blocks("```rust\nfn main() {}\n```");
        assert!(calls.is_empty());
        assert!(display.contains("fn main() {}"));
    }

    #[test]
    fn plain_code_fences_with_commands_are_still_executed() {
        // Seen in the IDE: the model understood the protocol but forgot the
        // language tag and emitted two plain fenced blocks with one command each.
        let reply = "```\nsearch CommonController\n```\n\n```\nlist **/CommonController.java\n```";
        let (display, calls) = parse_tool_blocks(reply);
        assert_eq!(
            calls,
            vec![
                ToolCall::Search { pattern: "CommonController".into() },
                ToolCall::List { glob: "**/CommonController.java".into() },
            ]
        );
        assert!(display.is_empty(), "commands must not be shown as an answer: {display}");
        assert!(!looks_like_tool_commands(&display));

        // Several commands in one untagged block, and a `tool` language tag.
        let (display, calls) = parse_tool_blocks("```\nlist src/*\nsearch fn main\n```\n```tool\nread a.rs\n```");
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(display.is_empty(), "{display}");

        // An untagged `write` block keeps its payload verbatim.
        let (display, calls) = parse_tool_blocks("```\nwrite a.txt\nhello\n  world\n```\n好了");
        assert_eq!(calls, vec![ToolCall::Write { path: "a.txt".into(), content: "hello\n  world".into() }]);
        assert_eq!(display, "好了");

        // A real code sample is never mistaken for commands.
        let (display, calls) = parse_tool_blocks("```java\nclass A {\n  void read() {}\n}\n```");
        assert!(calls.is_empty());
        assert!(display.contains("class A"));
        assert!(!looks_like_tool_commands(&display));
    }

    #[test]
    fn bare_command_text_is_detected_for_a_format_repair() {
        assert!(looks_like_tool_commands("```\nsearch CommonController\n```\n```\nlist **/CommonController.java\n```"));
        assert!(looks_like_tool_commands("read a.rs\nwrite b.rs"));
        assert!(!looks_like_tool_commands("已经改好了 CommonController，加了一个测试方法。"));
        assert!(!looks_like_tool_commands(""));
        assert!(FORMAT_REPAIR.contains("aa-gui"));
    }

    #[test]
    fn completion_text_reads_anthropic_and_openai_shapes() {
        let anthropic = br#"{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"hello "},{"type":"text","text":"world"}],"stop_reason":"end_turn"}"#;
        assert_eq!(completion_text("claude", anthropic).unwrap(), "hello world");
        let openai = br#"{"choices":[{"message":{"role":"assistant","content":"hi"}}]}"#;
        assert_eq!(completion_text("openai", openai).unwrap(), "hi");
        let parts = br#"{"choices":[{"message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}]}"#;
        assert_eq!(completion_text("openai", parts).unwrap(), "ab");
        let envelope = br#"{"error":{"message":"No available channel"}}"#;
        assert_eq!(completion_text("claude", envelope).unwrap_err(), "No available channel");
        assert!(completion_text("claude", b"not json").unwrap_err().contains("无法解析"));
        // A gateway that streams anyway (stream=false ignored) still yields text.
        let sse = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"a\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"x\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"b\"}}\n\ndata: [DONE]\n\n";
        assert_eq!(completion_text("claude", sse).unwrap(), "ab");
    }

    #[test]
    fn relativize_strips_the_project_root() {
        assert_eq!(relativize("/proj", "/proj/src/lib.rs"), "src/lib.rs");
        assert_eq!(relativize("/proj/", "/proj/src/lib.rs"), "src/lib.rs");
        assert_eq!(relativize("C:\\proj", "C:\\proj\\src\\a.rs"), "src/a.rs");
        assert_eq!(relativize("", "/abs/a.rs"), "/abs/a.rs");
        assert_eq!(relativize("/proj", "/elsewhere/b.rs"), "/elsewhere/b.rs");
    }

    #[test]
    fn coding_prompt_lists_the_project_and_the_tool_protocol() {
        let prompt = coding_system_prompt("/proj", &["src/lib.rs".into(), "README.md".into()]);
        assert!(prompt.contains("/proj"));
        assert!(prompt.contains("src/lib.rs"));
        assert!(prompt.contains("aa-gui"));
        assert!(prompt.contains("read"), "documents read");
        assert!(prompt.contains("write"), "documents write");
        assert!(prompt.contains("不能运行终端命令"), "states the shell limitation");
        assert!(prompt.contains("示例"), "shows a concrete fence example");
        assert!(prompt.contains("```aa-gui"), "example uses the aa-gui language tag");
        assert!(prompt.contains("不要用普通代码块"), "warns about untagged fences");
    }

    #[test]
    fn conversation_messages_carry_history_and_start_with_user() {
        let history = vec![
            ChatMessage { role: "user".into(), text: "给 A.java 加个方法".into() },
            ChatMessage { role: "assistant".into(), text: "已加好。".into() },
            ChatMessage { role: "user".into(), text: "这个方法不要了 还原一下".into() },
        ];
        // The last stored user turn is replaced by the current prompt.
        let msgs = conversation_messages(&history, "这个方法不要了 还原一下（@ A.java）");
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"], "给 A.java 加个方法");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"], "已加好。");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"], "这个方法不要了 还原一下（@ A.java）");

        // Fresh chat: exactly one user turn.
        assert_eq!(conversation_messages(&[], "你好"), vec![json!({ "role": "user", "content": "你好" })]);
        // Consecutive same-role turns merge; a leading assistant turn is dropped.
        let odd = vec![
            ChatMessage { role: "assistant".into(), text: "孤儿回复".into() },
            ChatMessage { role: "user".into(), text: "一".into() },
            ChatMessage { role: "user".into(), text: "二".into() },
        ];
        let msgs = conversation_messages(&odd, "三");
        assert_eq!(msgs.len(), 1, "lead-in assistant dropped, user turns merged: {msgs:?}");
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"], "一\n\n三");
        // A long chat is capped.
        let long: Vec<ChatMessage> = (0..80)
            .map(|i| ChatMessage { role: if i % 2 == 0 { "user" } else { "assistant" }.into(), text: format!("t{i}") })
            .collect();
        let capped = conversation_messages(&long, "现在");
        assert!(capped.len() <= MAX_HISTORY_TURNS && capped.len() >= MAX_HISTORY_TURNS - 1, "capped: {}", capped.len());
        assert_eq!(capped[0]["role"], "user");
        assert_eq!(capped.last().unwrap()["content"], "现在");
    }

    #[test]
    fn disabled_provider_is_not_active() {
        let cfg = sanitize_settings(&json!({
            "activeId": "p1",
            "providers": [{ "id": "p1", "enabled": false, "model": "deepseek-v4-flash" }]
        }));
        assert!(active_provider(&cfg).is_none());
        let cfg = sanitize_settings(&json!({
            "activeId": "p1",
            "providers": [{ "id": "p1", "enabled": true, "model": "deepseek-v4-flash" }]
        }));
        assert_eq!(active_provider(&cfg).unwrap()["model"], "deepseek-v4-flash");
    }

    #[test]
    fn api_errors_become_actionable_messages() {
        // one-api / new-api shape, as returned by the user's gateway.
        let body = br#"{"error":{"code":"model_not_found","message":"No available channel for model deepseek-v4-pro under group aiprogramer","type":"new_api_error"}}"#;
        let detail = api_error_detail(body);
        assert_eq!(detail, "No available channel for model deepseek-v4-pro under group aiprogramer");
        let text = api_failure_text(503, "deepseek-v4-pro", &detail);
        assert!(text.contains("HTTP 503"));
        assert!(text.contains("deepseek-v4-pro"));
        assert!(text.contains("deepseek-v4-flash"), "hints at a model the gateway serves: {text}");

        // Anthropic and OpenAI shapes.
        assert_eq!(
            api_error_detail(br#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#),
            "invalid x-api-key"
        );
        assert_eq!(api_error_detail(br#"{"error":{"message":"Incorrect API key provided"}}"#), "Incorrect API key provided");
        // Plain text and empty bodies never panic or return empty noise.
        assert_eq!(api_error_detail(b"  bad gateway  "), "bad gateway");
        assert_eq!(api_error_detail(b""), "");
        let unauthorized = api_failure_text(401, "claude", "invalid x-api-key");
        assert!(unauthorized.contains("令牌被拒绝"));
        // Long details are capped.
        assert_eq!(api_error_detail(&vec![b'x'; 2000]).chars().count(), 400);
    }

    #[test]
    fn only_event_stream_content_type_counts_as_stream() {
        let ct = |v: &str| vec![("Content-Type".to_string(), v.to_string())];
        assert!(looks_like_event_stream(&ct("text/event-stream; charset=utf-8")));
        assert!(looks_like_event_stream(&[]));
        assert!(!looks_like_event_stream(&ct("application/json; charset=utf-8")));
    }

    #[test]
    fn thinking_deltas_do_not_leak_into_the_reply() {
        // deepseek-v4-flash streams reasoning as `thinking_delta` first.
        let thinking = json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hmm" } });
        let answer = json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "pong" } });
        assert_eq!(extract_delta("claude", &thinking), "");
        assert_eq!(extract_delta("claude", &answer), "pong");
    }
}
