# AA GUI (All Agent GUI) for OpenIDEA

**AA GUI = All Agent GUI**：在 OpenIDEA 右侧工具窗口里，用一个统一的图形界面跟 Claude Code、Codex 与 OpenAI 兼容模型对话。网页视图负责 GUI，Rust/WASM 插件负责会话、上下文、后端路由与持久化。

按《CC GUI for OpenIDEA —— 完整技术方案》动手做的插件工程，交互设计借鉴开源项目 [jetbrains-cc-gui](https://github.com/zhukunpenglinyutong/jetbrains-cc-gui)（MIT，下称「开源 CC GUI」）。两套插件体系完全不同，**没有复用其任何一行源码**：本工程基于 OpenIDEA 官方 SDK / WIT，以 WebAssembly 组件重新实现。详见「来源与致谢」。

当前落地的是**阶段 0～2 的可运行工程骨架**：右侧工具窗口 + 完整聊天 GUI + 主题跟随 + 消息桥接，以及三条后端路线——路线 D「编码模式」（AA GUI 自己循环调用模型、读取 / 搜索 / 写入项目文件，默认路线）、路线 B（HTTPS API 流式对话）、路线 A（把提示词派生为原生 Agent 任务）。阶段 3～5 的上下文联动、编辑器联动、打包发布按协议预留了接口，未全部实现。

## 来源与致谢

交互设计借鉴开源 **CC GUI**（JetBrains 插件）：[github.com/zhukunpenglinyutong/jetbrains-cc-gui](https://github.com/zhukunpenglinyutong/jetbrains-cc-gui)，MIT 许可。感谢原作者把侧边栏对话、`@` 文件引用、斜杠命令、供应商管理、Diff 审阅与 Agent 联动这套交互做出来并开源。

借鉴的是**交互思路，不是代码**。原项目是 JetBrains 平台插件（Java/Kotlin + IntelliJ Platform API）；本工程是 OpenIDEA 的 WebAssembly 组件（`wasm32-wasip2`，面向 `openidea:plugin@1.23` 的 WIT world），用 Rust 通过官方 SDK 的 `Views` / `host::*` 实现，界面是沙箱 iframe 里的网页视图，靠 `postMessage` 桥接通信。两套体系的清单格式、能力模型、生命周期、视图渲染、设置页机制都不兼容，源码无法移植。本工程未复制、未包含原项目的任何源码或资源文件（图标为自行绘制）。

## 目录

```
cc-gui-oi/
├── plugin.toml              # 清单：身份、能力、贡献点
├── Cargo.toml               # cdylib，依赖 openidea-plugin SDK
├── src/lib.rs               # Plugin + Views + 消息分发 + 后端路由 + 单测
├── tests/send_flow.rs       # 用 MockHost 端到端跑「发送 → API 流式 → done/error」的集成测试
├── web/
│   ├── index.html           # 聊天面板 + 自定义设置面板骨架
│   ├── app.js               # 消息协议、渲染、输入交互、预览桥接
│   ├── settings.js          # 仿 CC GUI 的供应商/模型管理面板（开发中）
│   └── style.css            # --openidea-* 主题变量 + 设置面板样式
├── icons/
│   ├── icon.svg             # 插件图标（设置/市场），icon-dark 为暗色变体
│   ├── icon_dark.svg
│   └── chat.svg             # 工具窗口条纹图标（16×16，具体色值）
├── settings/
│   ├── general.json         # 后端/供应商/模型/上下文/超时
│   ├── providers.json       # 供应商管理表格（array of object）
│   └── models.json          # 自定义模型表格
├── locales/zh-CN.json       # 清单、设置页标题、选项与能力说明的中文翻译
├── dist/plugin.wasm         # openidea-plugin build 产出（455.7 KiB，plugin API 1.23）
└── .gitignore
```

## 构建与运行

本机已装好 rustup（stable `x86_64-pc-windows-msvc`，rustc 1.100.1）、`wasm32-wasip2` target 与 `openidea-plugin` CLI（v0.1.60）。以下命令**均已实跑通过**：

```sh
cd cc-gui-oi
cargo test                    # 22 个单测 + 14 个集成测试（tests/send_flow.rs），SDK 自带模拟宿主，不启动 IDE
openidea-plugin build         # cargo build --release --target wasm32-wasip2 → dist/plugin.wasm，然后自动 check
openidea-plugin check         # 按安装规则校验清单、贡献点、SVG 与组件
openidea-plugin pack          # 未签名包，本地调试用
openidea-plugin pack . --key <publisher>.key --publisher chenzhixiang116-collab   # 签名包，私钥放仓库外
openidea-plugin check ../chenzhixiang116-collab.aa-gui-0.2.0.oiplugin   # 解包后按安装流程再校验一次
openidea-plugin link          # 链接到 IDE 插件目录，免安装调试
openidea-plugin links         # 查看当前链接
openidea-plugin unlink        # 撤销链接
```

> CLI 也可从仓库源码安装：`cargo install --locked --git https://github.com/l0ng-ai/openidea ide-host --bin openidea-plugin --tag v0.1.60`（与 SDK tag 对齐）。官方 Release 只提供 Linux 版 CLI 二进制，Windows 需自行编译；本机首次编译 `ide-host` 耗时约 31 分钟（`opt-level=3` + `linker-plugin-lto`）。

IDE 里：**设置 › 插件** 打开一次以加载 `links.json` 的变更 → 选中插件 → **查看权限…** → 允许 → 用 **查找操作** 运行 `AA GUI: Ask Selected Code`（`Ctrl+Alt+L`）或 `AA GUI: Focus Chat Input`（`Ctrl+Alt+G`）。改动后在插件详情点 **从磁盘重新加载**。

`web/index.html` 也可以直接用浏览器打开：检测不到 `window.openidea` 时会启用内存态的预览桥接（右上角显示「预览」），用同一套消息协议模拟流式回复，方便脱离 IDE 调界面。预览桥接不落盘、不联网。

## 设置功能

两套并存，分工明确。

### A. 自定义设置面板（主入口，仿开源 CC GUI）

点顶栏 ⚙️ 或输入 `/settings` 打开——不是 IDE 设置页，而是 AA GUI 自己 web view 里的全屏面板（`web/settings.js`），布局照着开源 CC GUI 的「供应商管理」界面做：

| 区块 | 内容 |
| --- | --- |
| 顶部 | 返回箭头 +「设置」、三段 tab（Claude Code / Codex / CLI）、「自定义模型 · 管理模型」入口 |
| 所有供应商 | 导入 / 导出 / 添加；两张「授权并启用」特殊卡片（使用本地 settings.json、使用 CLI 登录信息） |
| 供应商卡片 | 图标、名称、Base URL / 密钥提示 / 模型 / 备注、`▶ 启用`、`⇄ 切换`、编辑、删除；启用中的卡片蓝框 +「✓ 使用中」 |
| 编辑弹窗 | 名称 / 类型 / 分类 / Base URL / 模型 ID / 五组模型映射（Fable / Sonnet / Opus / Haiku / 推理）/ 密钥名称 / 密钥提示 / 鉴权方式 / 备注 / 启用开关，带「测试」与可展开的「配置 JSON（Claude settings.json）」 |
| 模型管理 | 自定义模型卡片列表、增删改、设为默认 |
| 导入 / 导出 | 粘贴 JSON 或从剪贴板读取 / 复制配置 JSON 到剪贴板 |

**直接导入 Claude 配置 JSON**（对齐开源 CC GUI 的「配置 JSON」区块）：

- 导入弹窗（`导入` 按钮）与编辑弹窗都接受 Claude Code `settings.json` 的 `{"env":{...}}` 形式（裸 env 对象、`ANTHROPIC_API_KEY` / `ANTHROPIC_MODEL` 也认）；不是 Claude 配置时按 AA GUI 自己的导出格式处理，互不干扰。
- 字段映射（`web/settings.js` 的 `parseClaudeConfig`）：
  - `ANTHROPIC_BASE_URL` → 供应商 `baseUrl`（同时设默认 `authMode = bearer`，与 Claude Code 用 `ANTHROPIC_AUTH_TOKEN` 发 `Authorization: Bearer` 的行为一致）
  - `ANTHROPIC_DEFAULT_SONNET_MODEL` / `OPUS` / `HAIKU` / `FABLE` / `ANTHROPIC_REASONING_MODEL` → 供应商 `modelMap`（`fable/sonnet/opus/haiku/reasoning`），并同步登记到「自定义模型」；`ANTHROPIC_MODEL` 或 Sonnet 映射作为当前主模型
  - `ANTHROPIC_AUTH_TOKEN`（或 `ANTHROPIC_API_KEY`）→ **只发送给 Rust 层调用 `host::secret_set("anthropic-key", …)` 写进系统钥匙串**，不进入 `storage`、不写日志、不回显；卡片上只留 `sk-…xxxx` 片段提示。`keyHint` 与 `配置 JSON` 预览里回填的是 `{{secret:anthropic-key}}` 占位符，导出/回显都不会泄露令牌
- 生成方向（`claudeConfigOf`）：编辑弹窗里的「配置 JSON」按钮会用当前供应商字段生成等价的 `settings.json` 文本（令牌一律写占位符），可「格式化」或「从 JSON 应用」把粘进文本框的 env 映射回上方表单；点「保存」时若文本框已被改动会优先采用它并把其中的令牌送去钥匙串。
- 同一供应商（同 `baseUrl` + 同 `kind`）重复导入会更新而不是重复添加；模型按 `modelId` 去重。

**配置存在哪**：官方明确 `Custom web settings pages are unsupported; use a plugin view for other custom UI`，且设置值由 IDE 管理、插件无权写入（`host::setting*` 只读）。因此自定义面板的配置走插件自己的 `storage` 能力，键 `aa-gui/settings/v1`；`sanitize_settings()` 先对字段白名单化（限长、限 64 条、`secretName` 只认清单里声明的两个），再 `host::storage::set`。API Key 不进 storage：只记录 `secretName` 与展示片段，密钥本体仍由系统钥匙串经 `{{secret:...}}` 注入请求头。

**与聊天联动**：`send()` 取「启用中」供应商决定 `provider`（`api_provider_of`：kind → claude/openai），`route_api()` 用它的 `model` 覆盖默认模型、用 `secretName` 选请求头、用 `baseUrl` 拼出实际请求地址（空则回落官方端点）。自定义 `baseUrl` 的访问权限走**由设置派生**的能力：`net:setting:apiBaseUrl`（HTTPS）与 `net.http:setting:apiBaseUrl`（明文 HTTP，API 1.18）——用户在 IDE 原生设置 **AA GUI › General › API Base URL** 填入同一主机并保存/应用（或在 设置 › 插件 › AA GUI 的权限列表里对「待批准」的主机点允许）后，该主机（所有端口）才可访问；未批准时 `fetch_stream` 返回 `Denied`，插件回一条可操作的中文错误（带 `page: "general"`，气泡上有「打开通用设置」「打开权限页」两个按钮）。**为什么以前找不到这个设置项**：宿主设置 schema 里的 `apiBaseUrl` 原来带 `when: { key: "backend", equals: "api" }`，而原生 `backend` 默认是 `agent`；可 `auto` 模式下只要插件面板里有启用中的供应商就会走 API，于是错误提示让人去 General 找一个被 `when` 藏起来的字段。现在 `apiBaseUrl`（连同 `apiTimeoutMs`）已去掉 `when`，General 页始终显示；`open-settings` 也改为接收 `{page: "general"|"providers"|"models"}`，缺省/非法值一律落到 `general`（之前硬编码 `providers`，正好避开了要用户去的那一页）；插件设置面板里新增一条「自定义网关需要先批准主机」提示条，带两个直达按钮。`apiTimeoutMs` 现在也真的用作 `req.timeout_ms`。鉴权头：OpenAI 或 `authMode = bearer` 用 `Authorization: Bearer {{secret:…}}`，否则 `x-api-key: {{secret:…}}`；自定义网关默认 Bearer，与 Claude Code 的 `ANTHROPIC_AUTH_TOKEN` 行为一致。

消息协议新增：页面 → 插件 `get-settings` / `save-settings` / `import-settings` / `export-settings` / `test-provider` / `store-secret`；插件 → 页面 `settings` / `settings-saved` / `clipboard-json` / `status`。

**发送路径与防卡死**（修复「发送消息一直没有反应」时补的）：

- **左下角「模式」「模型」选择器**（对齐开源 CC GUI 的底部胶囊行）：输入框下方左侧是 `模式`（图标 + 文字）和 `模型` 两个下拉，菜单向上弹出（`.picker-menu { bottom: calc(100% + 6px) }`），点外面或 Escape 关闭。
  - **模式**（三条真实可走的路线，菜单底部有脚注说明）：
    - `编码模式`（默认）：**AA GUI 自己执行任务、操作项目、写代码**。插件内开一个宿主任务，循环调用启用中的供应商（非流式 `host::fetch`，返回整段 JSON 后用 `completion_text` 解析，兼容 Anthropic `content[]` 与 OpenAI `choices[0].message.content`；网关忽略 `stream:false` 仍回 SSE 时也能从 `data:` 事件里取文本），解析回复里的 ` ```aa-gui ` 工具块并对打开的项目执行：`read 路径`（`Project::read_file`，超 12000 字符截断）、`list [glob]`（`find_files`，最多 100 个）、`search 文本|/正则/`（`search_text`，最多 60 条，返回 `路径:行号: 内容`）、`write 路径`（块内首行之后的全部内容整文件写入 `Project::write_file`，上限 1 MiB）。结果按顺序回填成下一条消息继续下一轮，直到模型不再输出工具块（最终中文总结）或达到 8 轮上限（提示「任务暂停，可以再发一条消息继续」）。每轮 `status` 显示「第 N 轮：正在请求模型…」，执行的每个工具以列表行显示在气泡里（`已读取 …` / `搜索 …：N 处` / `已写入 …`），原始工具块不会显示，整段过程记入会话历史。**不需要供应商支持 function calling / tool_use**（用户网关对 Anthropic `tools` 的支持未验证），也不创建原生 Agent 任务、**不运行终端命令 / 构建 / 测试**。写文件需要 `project.write`（High）能力：未授权时气泡报「缺少能力 project.write」并带「去授权」按钮，文件不会被写。 工具块解析做了容错：除标准 ` ```aa-gui ` 外，`AA-GUI` / `aa_gui` / `tool` 语言标记、**没有语言标记的普通代码块**（里面全是 `read`/`list`/`search`/`write` 命令，或首行 `write` 后跟完整文件内容）也照样执行，普通 ` ```rust ` / ` ```java ` 代码样例不会被误当成命令；模型只写出裸命令行时不把命令当答案贴给用户，而是插入一条 `FORMAT_REPAIR` 纠正消息让它按 `aa-gui` 代码块重试（最多 2 次，状态栏显示「模型用了错误的工具格式…」）。系统提示词里也加了明确示例并强调「不要用普通代码块」。
    - `对话模式`：只聊天——`fetch_stream` SSE 流式请求启用中的供应商，直接回复，不读写项目文件。
    - `原生 Agent 任务`：把提示词交给 IDE 原生 Agent 窗口（`start_agent_task`，任务以**未发送**状态打开，由用户审阅后发送），由 IDE 审批权限并执行，不经过供应商配置。开源版那 5 个权限模式（默认/规划/代理/自动审批/全自动）是 Claude Code 的工具审批策略：API 路由不带工具调用，原生路由由宿主 `start_agent_task` 接管、WIT 的 `new-task` 也没有权限模式字段，所以菜单只列这三条真实可走的路线。
  - **模型**：列出当前供应商的主模型、五组 `modelMap` 映射（Sonnet / Opus / Haiku / Fable / 推理）与「自定义模型」登记项，按 ID 去重、当前项打勾；底部「管理 / 添加模型…」直接打开设置面板的模型页。选中后先以 `{op:'set-active-model', model}` 写回当前供应商的 `model` 并保存（Rust 侧同样做长度限制，空值/无启用供应商时回中文提示），同时本条消息的 `send` 带 `model` 字段覆盖单次请求；没有启用中的供应商时模型胶囊显示「选择模型」占位，菜单里给出提示。
  - 模式选择写进快照的 `mode` 字段（`auto` / `coding` / `api` / `agent` / `cli`）：`auto` 表示「随供应商决定」（有启用供应商 → 编码模式，否则原生 Agent），旧快照没有 `mode` 时按 `auto` 恢复，不会被锁死在原生路线上；`/agent` 命令等价于选择「原生 Agent 任务」。没有启用供应商时选「编码模式」或「对话模式」都会被拒绝并提示先启用供应商。
- **启用中供应商默认走编码模式（自己执行）**：`auto` 模式下 `decide_backend(has_active_provider, requested, ide_backend)` 让有启用中供应商的会话走 `route_coding`——之前「面板里配好了供应商，发消息却什么也没发生」，是因为页面默认 `backend = agent` 把消息送去了 `start_agent_task`；后来改成 `api` 只是聊天，2026-12-17 起再上移到 `coding`，因为用户要的是「我发任务给 AA GUI，它执行、操作项目、写代码」，而不是调 IDE 原生 Agent。显式选择 `原生 Agent 任务` 时即使有供应商也走原生路线（集成测试 `native_agent_mode_is_honoured_even_with_a_provider_enabled` 锁定），显式 `对话模式`（`backend: "api"`）才是纯流式聊天。`active_provider()` 同时要求该供应商的 `enabled` 不为 `false`，避免停用的供应商仍被当成当前供应商。
- **对话上下文真的发给模型**（修复「刚刚让 AI 写了个方法，后面让他撤回，他竟然没有上下文」）：会话消息一直存在 `host::storage` 的 `cc-gui/sessions/v1` 并通过 `session` / `restore` 展示在界面上，但 `route_api` / `route_coding` 以前只发 `[{role:/"user/", content: prompt}]`，每句话都是全新对话，模型只能回「我们的对话上下文里没有记录」。现在新增 `conversation_messages(history, prompt)`：把当前会话除最后一条（即 `send` 刚记下的用户文本）以外的历史组装成 `messages`，用带 `@` 文件内容的 `prompt` 替换最后一条；连续同角色合并、首条必须是 `user`（Anthropic / OpenAI 都要求角色交替）、最多 24 轮、单轮截断 6000 字符，避免长会话撑爆请求与 5 s 任务预算。`route_coding` 的多轮工具消息在这个基础上继续追加（assistant → 工具结果 user），`route_api` 的流式聊天同样带历史。编码模式的系统提示词新增第 6 条：用户说「撤回 / 还原一下 / 刚才那个方法不要了」时要根据历史弄清改了哪个文件，先 `read` 当前内容再 `write` 回不含该改动的完整文件，不要声称没有记录。
- **长耗时调用放进宿主任务预算**：插件单次调用只有 5 s，超时宿主直接杀实例重启（IDE 日志里就是 `crashed (1), restarting in 1s: timed out after 5s`）。`route_api` / `route_coding` / `route_agent` / `store-secret` 都用 `host::begin_task(title, cancellable)` 开任务，把预算拉到 60 s；流式循环每 2 s 醒来检查 `task.is_cancelled()` 并 `task.report(chunks, None, …)` 续期，`route_coding` 的整个多轮循环包在一个「AA GUI: 执行任务」任务里、每轮 `report` 续期并检查取消，所有出口 `drop(task)`。`events.next(2_000)` 返回 `None` 时用 `events.is_done()` 区分「body 结束」与「这次没读到」，累计空读超过 `apiTimeoutMs` 就报超时错误，不再无限转圈。`route_coding` 的单轮请求超时取 `apiTimeoutMs × 2`（clamp 30–120 s），前端看门狗在编码模式下也相应放宽到 150 s（否则一次 30 s 以上的非流式生成会被误判成卡死）。
- **网关错误原样呈现**：非 2xx 先 `read_error_body` 读出 body（最多 8 次 × 16 KiB）再转中文——`api_failure_text(status, model, detail)` 含 HTTP 状态、模型名和网关原始原因；`no available channel` / `model_not_found` 会追加「该模型在当前网关令牌的分组下没有可用通道，请把主模型换成网关支持的模型（例如 deepseek-v4-flash）」，401/403 追加令牌被拒的提示。HTTP 200 但 `content-type` 不是 `text/event-stream` 报「未返回流式响应」+ body 摘要；流内 `{"type":"error",…}` 事件单独报错并停止。
- **前端看门狗**：`app.js` 里 30 s（编码模式 150 s）没收到任何 `delta` / `status` 就调 `showStreamError` 显示红色错误气泡并结束「正在生成…」，任何 `status` / `delta` 都会重置计时；插件侧 `error` 也统一走 `showStreamError`（带 `capability` 时保留「去授权」按钮；带 `page` 时追加「打开通用设置」按钮，`open-settings` 按页直达）。

### B. IDE 原生设置页（保留）

`[contributes.settings]` 多页形态（API 1.3）仍在 **设置 › 插件 › AA GUI** 下，面板右上角「IDE 原生设置」按钮可直达：

| 页 | schema | 内容 |
| --- | --- | --- |
| `general` | `settings/general.json` | `backend`（segmented）、`provider`（select）、`model`、Streaming、`maxContextFiles`（slider）、`apiTimeoutMs` 与 `apiBaseUrl`（始终显示，主机授权入口）、`cliProgram`（`when backend = cli`） |
| `providers` | `settings/providers.json` | 供应商表格（`kind` / `baseUrl` / `model` / `enabled` / `useLocalSettings`）、`useCliLogin` |
| `models` | `settings/models.json` | 自定义模型表格（模型 ID、上下文窗口、默认项） |

表格用 `array` + `items: {type: object, properties: ...}`，`presentation` / `enumOptions` / `when` 是 API 1.21 控件能力。`[[contributes.settings.pages.actions]]` 的 `test-provider` / `import-providers` / `export-providers` 保留给原生页用；`Import` 只校验剪贴板 JSON 并引导到表格（IDE 拥有设置值，插件不能写）。

**还剩的差距（要说实话）**：界面已按原版复刻并在无头浏览器里点通，但尚未在真实 IDE 里目视确认；原版能检测本机 CLI 安装状态、直接读写 `~/.claude/settings.json`，本版的两张特殊卡片目前只切换布尔开关并引导到权限页；自定义 `baseUrl` 现在能真正发请求，但必须先到 IDE 原生设置 `API Base URL` 填同一主机并批准（能力模型要求，不是插件能绕过的）；令牌导入后只写钥匙串，不做格式预校验（无效令牌要等第一次请求才报错）。

### 侧边栏图标

第一版 `views.icon = "web/icons/chat.svg"` 的 SVG 用了 `stroke="currentColor"`。宿主把视图图标当独立资源（`viewIcon/<id>` asset）渲染，`currentColor` 不继承外部 CSS 颜色，深色主题下落成默认黑色，于是条纹上只剩选中态的灰方块。本机已装插件的图标全部使用具体色值（`#6C707E`、`#2563eb` 等），已对齐：`icons/chat.svg` 16×16 中性灰线性图标，另加顶层 `icon = "icons/icon.svg"` 与 `icon-dark = "icons/icon_dark.svg"` 供 **设置 › 插件** 与市场展示。三个 SVG 都在 `.oiplugin` 包内并经过 `check` 的 SVG 消毒器。

## 消息协议

页面 → 插件（`openidea.postMessage`）：

| op | 载荷 | 处理 |
| --- | --- | --- |
| `ready` | — | 回 `restore` 快照、`session` 历史、`context` 文件候选 |
| `state` | `{version:1, provider, backend, chips}` | 缓存到实例内存，只保留白名单字段 |
| `send` | `{text, context, provider, backend, model?}` | 组装上下文 → 按模式路由（`backend` 为 `coding`/`api`/`agent`/`cli`/`auto`，`auto` 由插件按供应商决定：有启用供应商 → `coding`，否则 `agent`；`model` 可选覆盖单次请求的模型，`coding`/`api` 都生效） |
| `cancel` | — | 停止流式并回 `done` |
| `new-session` | — | 新建会话并持久化 |
| `insert-file` | `{path}` | 校验可读后回 `context` 芯片 |
| `ask-selection` | — | 读编辑器选区，回 `prompt` |
| `apply-edit` | `{edits:[...]}` | `editor.write` 应用改动 |
| `open-settings` / `open-permissions` | `{page?}` / — | 宿主设置（`general`/`providers`/`models`，缺省 `general`）/ 权限页（含待批准主机） |
| `get-settings` | — | 回 `settings`：读取 `aa-gui/settings/v1` 并白名单化 |
| `save-settings` | `{settings}` | 校验后写插件 storage，回 `settings-saved` |
| `import-settings` / `export-settings` | — | 剪贴板读（回 `clipboard-json` 交页面识别 Claude / AA GUI 格式）/ 写配置 JSON（需 `clipboard` / `clipboard.read`） |
| `store-secret` | `{name, value}` | 把从 Claude JSON 粘贴来的令牌直接 `host::secret_set` 进系统钥匙串，只回状态文案，不回显 |
| `test-provider` | `{id}` | 报告启用的供应商与凭据状态，不发网络请求 |
| `set-active-model` | `{model}` | 左下角模型选择器：把当前供应商的主模型改成 `model` 并保存，回 `settings-saved` |
| `open-diff` / `pty-*` | — | **IDE 页面协议**，宿主直接处理，插件不转发 |

插件 → 页面（`host::post_view_message`）：`delta`、`done`、`error`、`restore`、`session`、`context`、`prompt`、`focus-input`、`status`、`settings`、`settings-saved`、`clipboard-json`。

能力被拒时返回 `Error::Denied("<capability>")`，插件不崩溃：`agents` 被拒会把提示词复制进剪贴板（若 `clipboard` 已授权）并回带「去授权」按钮的错误卡片。

## 与原始技术文档核实后的修正

写之前把官方文档、WIT 和 Rust SDK 源码拉下来核对过，以下以官方实现为准：

1. **API 版本**：官网概览写最新已发布 **1.23.0**（随 OpenIDEA 0.1.60），`main` 为 **1.24.0**；仓库 `plugins/README.md` 的 WIT 包名是 `openidea:plugin@1.24.0`。文档引用的「1.7.0 / 1.6.0」来自未更新的 API 参考页缓存。
2. **`engines.openidea`**：文档的 `^1.7` 用不了它自己要求的 `[capabilities] reasons`（1.19）、`start_agent_task`（1.21）、`fetch_stream`（1.19）。改为 `^1.21`，可覆盖已发布的 1.23，又不需要尚未发布的 1.24。
3. **`agents` 风险等级**：官方能力表为 **中**，不是文档写的「高风险」。真正的高风险是 `process:`、`fs.write:`、`ide.commands` 等。`agents` 与 `start_agent_task` 需要受信任项目。
4. **函数名**：`host::post_view_message(view, text)`、`host::start_agent_task(&NewTask { provider, prompt, fork })`、`host::fetch_stream(&HttpRequest)`、`host::setting_string`、`ViewEvent::Message(String)` 均按 SDK 源码核对；`Views::render` 的 viewport 参数是 `Option<Viewport>` 而非 `Option<&Viewport>`。**版本差异**：tag `v0.1.60`（API 1.23）的 SDK 对外只导出 `host::storage::{get,set,delete,keys}`，`storage_get/set` 是其私有 `imp` 模块里的内部函数；`main`（1.24）上才直接导出 `host::storage_get/set`。`Cargo.toml` 锁的是 tag，因此本工程用 `host::storage::get/set`。
5. **图标路径**：`views.icon` 是「内置图标名或包内 SVG 相对路径」。`ui_points.rs` 会把 `.svg` 结尾的路径 `read_icon` 后存成 `viewIcon/<id>` asset 并 `out.files.push(path)` 收进包，所以放 `icons/` 与放 `web/` 都能打包；本机已装的 12 个插件一律用 `icons/*.svg`，本工程已对齐为 `icons/chat.svg`。
6. **设置 schema**：按官方 `properties` + 每项必带 `default` 的格式，用 `host::setting*` 读取；`[[contributes.secrets]]` 的密钥只能通过 `{{secret:name}}` 占位符注入请求头。
7. **设置页的边界**：官方明确写 `Custom web settings pages are unsupported; use a plugin view for other custom UI`。所以 IDE 设置页只能是按 schema 生成的表单/表格；原版那种带 tab、卡片、蓝色启用按钮的自定义界面，本工程在**插件自己的 web view** 里实现（`web/settings.js`），配置存 `host::storage` 而非 IDE 设置。

## 已验证 / 未验证

已验证：

- `plugin.toml`、`settings/*.json`、`locales/zh-CN.json` 格式合法，`web/app.js` 通过 `node --check`；网页 GUI 与流式消息链路用无头浏览器截图确认。
- Rust API 签名对照 SDK 源码与 WIT 逐条核对；`cargo test` **22 passed, 0 failed**（含 `sanitize_settings` / `active_provider` 白名单与停用供应商不算当前供应商、Claude 配置的 `modelMap` / `authMode` / `baseUrl` 透传与「令牌不进 storage」、`join_base` 拼接，以及 `decide_backend` 的 auto/显式模式、`open-settings` 页面白名单、`api_error_detail` / `api_failure_text`、`looks_like_event_stream`、`thinking_delta` 不混入正文、快照 `mode` 字段；本轮新增 `parse_tool_blocks`（read/list/search/write、大小写、换行与缩进内容保留、未闭合块只显示不执行、普通 ```rust 代码块不受影响）、普通/多命令/未标记围栏、`looks_like_tool_commands`）、`completion_text`（Anthropic `thinking` 块被忽略、OpenAI 字符串/分段、错误信封、非 JSON、SSE 回退）、`relativize`、`coding_system_prompt` 单测）。
- 发送链路集成测试 `tests/send_flow.rs`（**14 passed**）：用 SDK `MockHost` 驱动真实 `Views::handle("chat", ViewEvent::Message("send"))`。对话模式（`backend: "api"`）断言请求打到 `{baseUrl}/v1/messages` 且带 `Authorization: Bearer …`、`stream:true`，SSE 里 `thinking_delta` 被忽略、两段 `text_delta` 拼成回复、有 `done` 无 `error`、`mock.tasks()` 开了且已结束、`mock.agent_tasks()` 为空；另覆盖 503 `model_not_found`（错误含 HTTP 状态、网关原因与 `deepseek-v4-flash` 建议，无 `done`）、200 非 SSE、流内 `error` 事件、缺密钥时零请求、显式「原生 Agent 任务」模式即使有供应商也走 `start_agent_task` 且零 API 请求、`send` 带 `model` 覆盖单次请求与 `set-active-model` 写回供应商。**编码模式**三组新测试：①页面默认 `auto` + 启用供应商 → 请求体 `stream:false`、带 `system`（含项目根 / 文件列表 / 工具协议），第 1 轮回复里 `read src/app.rs` + `search fn main` + `write src/app.rs` + `write notes/todo.md` 四个 `aa-gui` 块，第 2 轮收到的 `messages` 为 user→assistant→工具结果（含真实文件内容、`src/app.rs:1: fn main() {`、`已写入 …`），两轮后结束：`mock.requests()==2`、`agent_tasks()` 为空、`Project::read_file` 读回写入后的完整内容、`find_files("notes/*")` 能看到新文件、气泡 `delta` 含工具步骤与最终总结且不含 `aa-gui` 标记、`status` 有「第 1 轮」「第 2 轮」、有 `done` 无 `error`、单个「执行任务」宿主任务已结束且 `reports ≥ 3`；②显式 `coding` + `model` 覆盖 → 请求用覆盖后的模型、无工具块时单轮结束；③去掉 `project.write` 能力 → 写文件块触发 `Error::Denied("project.write")`，气泡 `error` 带 `capability: "project.write"`、无 `done`、文件确实没写、任务已结束。另有两组容错测试与**两组上下文测试**（`follow_up_messages_carry_the_chat_history_in_coding_mode`：连续两次 send，第二次请求体是 user→assistant→新 user，含上一轮问题与总结；`chat_mode_also_sends_the_previous_turns`：对话模式同样带历史）。④模型把 `search CommonController` / `list **/CommonController.java` 写进两个**不带语言标记**的代码块（IDE 里真实出现的情况）→ 解析成工具调用并执行，三轮后真的写入 `CommonController.java`，气泡只显示步骤与总结、不含任何围栏或裸命令；⑤模型输出裸命令文本 → 触发格式纠正轮次（第二轮请求体里带含 `aa-gui` 的纠正消息），随后按标准块执行并给出总结。
- Claude 配置 JSON 导入：`_dev/check-claude-json.js` 用 Node 断言 `parseClaudeConfig` / `claudeConfigOf`（用户给的 env 样例映射出 1 个供应商 + 3 条去重模型 + 5 组 modelMap，令牌只出现在返回值里、生成的 JSON 只含 `{{secret:anthropic-key}}` 占位符）；无头 Chrome 跑通「导入弹窗粘贴 → 新增供应商并设为当前 → 模型页多出默认模型 → 编辑弹窗的配置 JSON 框不含明文令牌 → 从 JSON 应用第二份配置」全链路，截图确认弹窗布局。
- 设置面板用无头 Chrome 点通：打开/关闭面板、tab 切换、添加供应商（5→6 张卡片）、启用、模型页、添加模型（2→3 张）、返回；亮/暗主题截图确认布局与 `--openidea-*` 变量一致。
- `openidea-plugin build` 通过：`dist/plugin.wasm` 455.7 KiB，`check` 报告组件 **plugin API 1.23**，与宿主 `ENGINE_VERSION = 1.23.0` 一致；6 commands / 2 keymaps / 2 secrets / 1 settings（3 页）/ 1 views 全部识别，13 个能力按风险分级列出（12 个 Low/Medium + 1 个 High：`project.write`，理由已写入 `[capabilities.reasons]` 与下文「能力与权限说明」），**零 warning**（多页 schema、`presentation` / `when`、`net:setting:` / `net.http:setting:`、`[capabilities.reasons]`、`header = "none"`、三个 SVG 均通过校验）。
- 清单显示名 **AA GUI**（All Agent GUI），`check` 输出 `chenzhixiang116-collab.aa-gui 0.2.0 — AA GUI`；publisher 定为 `chenzhixiang116-collab`，`id` 已随之改为 `chenzhixiang116-collab.aa-gui`，`homepage` 指向公开仓库。
- 签名打包 `pack --key ... --publisher chenzhixiang116-collab` 产出 `chenzhixiang116-collab.aa-gui-0.2.0.oiplugin`（218.3 KiB，signed by chenzhixiang116-collab；v0.1.0 时为约 150 KiB）；包内含 `LICENSE` 与 `SIGNATURE.json`，以及 `icons/*.svg` ×3、`settings/*.json` ×3、`locales/zh-CN.json`、`dist/plugin.wasm` 与 `web/*`，解包后的 `check` 同样 `ok`。当前开发签名包 `_dev/aa-gui-claude-json-dev.oiplugin` 172.4 KiB，已含设置面板与 Claude JSON 导入；修复发送链路的开发包是 `_dev/aa-gui-send-fix-dev.oiplugin` 185.8 KiB，加入左下角模式/模型选择器后的开发包是 `_dev/aa-gui-pickers-dev.oiplugin` 192.8 KiB；包含「API Base URL 始终可见 + 打开 General 直达 + 主机授权提示条」修复的开发包是 `_dev/aa-gui-host-auth-dev.oiplugin` 196.1 KiB；加入编码模式（路线 D，AA GUI 自己读写项目文件）与 `project.write` 能力的最新开发包是 `_dev/aa-gui-coding-dev.oiplugin` 217.3 KiB（均未签名，`check` ok）。最新这个 217.3 KiB 的版本额外修复了「模型用普通代码块输出工具命令导致命令被当成回答贴出来」与「追问/撤回时没有对话上下文」两个问题。。
- 发送修复的前端行为用 `_dev/check-send-ux.js`（Node + 假时钟 + DOM stub，直接跑真实 `settings.js` + `app.js`）验证：启用供应商后顶栏显示 `编码 · deepseek-v4-flash`、`send` 的 `backend` 为 `auto`（插件据此走编码循环）并带 `model`；编码模式下 150 s 无响应会弹出「等待超时」错误并恢复发送按钮（`delta`/`status` 仍会重置计时）；正常流、`delta` 重置看门狗、插件侧 `error` 呈现、`capability + page:"general"` 的未授权错误气泡给出「打开通用设置」（发 `{op:'open-settings', page:'general'}`）与「打开权限页」、普通 `capability` 错误仍只有单个「去授权」按钮，均通过。
- 模式/模型选择器用 `_dev/check-pickers.js`（Node + DOM stub + 假桥接）验证：默认 `编码模式 | deepseek-v4-flash`、模型菜单列出主模型 + 去重后的映射 + 管理入口、选中后发 `set-active-model` 并即时更新顶栏与胶囊、模式菜单三项（编码模式 / 对话模式 / 原生 Agent 任务）且当前项打勾、切到「原生 Agent 任务」后 `send.backend="agent"` 且不带 `model`、切回 `对话模式` 后 `send.backend="api"` 且带所选的 `model`、切到/恢复 `coding` 后 `send.backend="coding"` 且带所选的 `model`、Escape 关闭菜单、旧快照恢复为 auto（→ 编码模式）、无启用供应商时拒绝选 `对话模式` 与 `编码模式` 并显示提示。用无头 Chrome 截图确认了 560 px 下的两个弹出菜单，以及 300 / 360 px 窄面板下的胶囊行布局（窄屏 选区/Diff 收成图标、模式只留图标、模型名保留完整）。网关协议方面，用真实令牌只读探测过用户配置的网关：`GET /v1/models` 只返回 `deepseek-flash`、`deepseek-v4-flash`，`deepseek-v4-pro` 返回 503 `model_not_found`；`/v1/messages` + `Authorization: Bearer` 在 `deepseek-v4-flash` 上返回标准 Anthropic SSE（先 `thinking_delta` 后 `text_delta`）。
- 本机 IDE 为 **OpenIDEA 0.1.60**（`D:\dev\OpenIDEA\openidea.exe`），与 CLI / SDK tag 一致；`openidea-plugin link` 已写入 `%APPDATA%\ai.l0ng.openidea\plugins\links.json`，`links` 可查。

未验证：修复后的侧边栏图标与三页设置在**真实 IDE 里**的显示（需在 **设置 › 插件** 里 _Reload_ 后目视确认）、能力授权对话框的实际交互、消息桥接端到端联通；签名包在**商店里的安装链路**尚未实机验证。市场分发所需的签名包、公开仓库、Release 附件与 registry PR 均已就绪，等维护者审核合并（见「上架」一节）。

## 能力与权限说明

上架审核要求 README 逐条说明每个 `net:` / `process:` 等高风险能力的用途。此处与 `plugin.toml` 的 `[capabilities.reasons]` 一致（当前清单不申请任何 `process:` 能力，但有 1 个 High 风险能力 `project.write`）：

**必需（Low）**

| 能力 | 为什么需要 |
| --- | --- |
| `project.read` | 解析输入框里的 `@` 文件引用、读取文件内容拼进提示词、给补全弹窗列文件候选 |
| `editor.read` | 「询问选中代码」命令读取当前编辑器选区 |
| `storage` | 保存会话与消息历史，IDE 重启或插件实例被回收后能恢复 |

**可选（High）**

| 能力 | 为什么需要 | 拒绝后的行为 |
| --- | --- | --- |
| `project.write` | 编码模式（路线 D）：把 AA GUI 自己生成的代码改动写回打开的项目内文件（新建或整文件替换，单次 ≤ 1 MiB，经 `Project::write_file`）。只有模型在回复里输出 `write 路径` 工具块时才会写；`write` 是整文件覆盖，不会删文件、不会写项目外路径、不执行任何命令。编辑器里该文件有未保存改动时宿主会拒绝写入并提示先保存。 | 工具调用返回 `Error::Denied("project.write")`：气泡显示「缺少能力 project.write」并带「去授权」按钮，文件不会被写入，本轮立即停止，插件不崩溃；此时仍可使用「对话模式」与「原生 Agent 任务」。 |

**可选（Medium）**

| 能力 | 为什么需要 | 拒绝后的行为 |
| --- | --- | --- |
| `agents` | 路线 A：把一条聊天消息派生为 IDE 原生 Agent 任务，复用权限审批、Diff 与 worktree | 把提示词复制到剪贴板并给出「去授权」提示，不崩溃 |
| `net:api.anthropic.com` | 路线 B/D：直连 Anthropic Messages API（对话模式流式；编码模式非流式多轮） | 走路线 A 或提示切换后端 |
| `net:api.openai.com` | 路线 B/D：直连 OpenAI Chat Completions API（对话模式流式；编码模式非流式多轮） | 同上 |
| `net:setting:apiBaseUrl` | 路线 B/D：调用用户在 IDE 原生设置 `API Base URL` 里填写并批准的网关主机（HTTPS，API 1.18 的设置派生授权；未批准或未填一律拒绝） | 报错并提示到 设置 › 插件 › AA GUI › General 填地址并批准，气泡上给「打开通用设置」「打开权限页」按钮 |
| `net.http:setting:apiBaseUrl` | 同上，用于用户明确填写的明文 HTTP 网关（如内网 `http://192.168.x.x:端口`）；仅在该设置值经用户确认后生效 | 同上 |
| `secrets` | API Key 存进系统钥匙串（含从 Claude `settings.json` 导入的 `ANTHROPIC_AUTH_TOKEN`，经 `host::secret_set` 写入）；请求头用 `{{secret:name}}` 占位符由宿主注入，**插件自身从不读回密钥** | 报错提示先配置密钥 |
| `clipboard` | 「导出供应商配置」把 JSON 复制到剪贴板；`agents` 被拒时兜底复制提示词 | 导出动作提示授权 |
| `clipboard.read` | 导入时「从剪贴板读取」用户复制好的 Claude `settings.json` 或 AA GUI 配置 JSON（仅在用户点按钮时读） | 提示改用「导入文本」粘贴 |
| `editor.write` | AI 建议的改动应用到当前编辑器 | 只展示 Diff，不回写 |

**不申请的高风险能力**

`process:claude` / `process:codex`（High，等同于在本机运行任意代码）原本作为路线 C 的占位写进清单，但 `src/lib.rs` 的 `cli` 分支明确返回「尚未实现」。为避免向用户申请用不到的最高风险权限、也避免上架审核时被质疑，v0.1.0 起从 `[capabilities]` 中移除；设置页的 `CLI` 选项保留作占位，选中后会提示切换后端。等路线 C 真正实现时，再随新版本重新声明并说明理由。

所有网络请求只发往清单里列出的域名——官方 `api.anthropic.com` / `api.openai.com`，或用户在 IDE 原生设置 `API Base URL` 中亲自填写并批准的那一个主机（`net:setting:apiBaseUrl` / `net.http:setting:apiBaseUrl`，批准前一律拒绝）——且仅在需要调用模型的路线触发（`coding` / `api`，或 `auto` 落到它们时）；「原生 Agent 任务」路线不经过插件的网络请求；插件不收集、不上传任何遥测数据。

## 上架 OpenIDEA 插件商店

官方商店的真相：**没有网页后台可以提交**。默认市场是最新 release 的 `plugins-index.json`，由注册仓库 [`l0ng-ai/openidea-plugins`](https://github.com/l0ng-ai/openidea-plugins) 的 CI 生成，改动一小时内合并进 release。上架 = 把签名包挂到自己的 GitHub Release，然后在这个仓库提 PR。

流程（依据 registry README 与 `plugins/README.md` §8）：

1. `openidea-plugin keygen <publisher>.key` 生成 Ed25519 密钥（**私钥绝不入库**），打印公钥。
2. `plugin.toml` 的 id 命名为 `<publisher>.<name>`，`build` 后 `openidea-plugin pack . --key <publisher>.key --publisher <publisher>` 生成带 `SIGNATURE.json` 的包。
3. 把 `.oiplugin` 附到自己仓库的 GitHub Release，记下 SHA-256。
4. 在 registry 提 PR，首次要加 `publishers/<publisher>.toml`（`name` / `owners` GitHub 账号 / `keys` 公钥），再加 `plugins/<id>.toml`（`repository` + 每个 `[[versions]]` 的 `version` / `package` URL / `sha256`）。
5. CI 下载包、校验 SHA-256、跑 `openidea-plugin check`（对着最新 release）、按 publisher 公钥验签，通过后发布 `index.json`，一小时内进商店。

**当前缺口**（对照上面逐项）：

| 项 | 状态 |
| --- | --- |
| 可构建、可 `check` 通过、可打包 | ✅ 已就绪 |
| `id` 前缀与 publisher | ✅ publisher `chenzhixiang116-collab`，id `chenzhixiang116-collab.aa-gui`，符合 registry 的 `<publisher>.<name>` 规则 |
| Ed25519 密钥 + 签名包 | ✅ 已生成签名包（150.3 KiB，**signed by chenzhixiang116-collab**）；私钥存于仓库外 `../_private/`，`.gitignore` 已排除 `*.key` |
| 公开开源仓库 + 开源许可证文件 | ✅ [chenzhixiang116-collab/AA-GUI](https://github.com/chenzhixiang116-collab/AA-GUI)（public），`LICENSE` 为 MIT，manifest 已写 `license` 与 `homepage` |
| README 逐条说明高风险能力用途 | ✅ 已补「能力与权限说明」章节，逐条列出各能力的用途与拒绝后的降级，并说明为何不申请 `process:` 能力（当前 13 个能力，含 1 个 High：`project.write`，已单列一节说明；此前的设置面板版为 12 个、零 High；v0.1.0 为 9 个） |
| 自己的 GitHub Release 附件 + SHA-256 | ✅ [Release v0.2.0](https://github.com/chenzhixiang116-collab/AA-GUI/releases/tag/v0.2.0) 已上传签名包（223492 bytes），附件 digest 与条目里的 SHA-256 一致；v0.1.0 的附件仍在 |
| `publishers/<publisher>.toml` 与 `plugins/<id>.toml` PR | ✅ [l0ng-ai/openidea-plugins#812](https://github.com/l0ng-ai/openidea-plugins/pull/812) 已合并（0.1.0 上架）；0.2.0 的版本 PR 是 [#824](https://github.com/l0ng-ai/openidea-plugins/pull/824)，保留 0.1.0 条目并追加 `[[versions]]`，已说明新增的 `project.write` High 能力 |
| 无混淆/压缩代码 | ✅ 源码与 wasm 均由 `cargo build` 直出 |

**发布产物**（供 registry PR 使用，私钥不入库）——当前申请上架的是 **v0.2.0**，包含自定义设置面板、Claude 配置 JSON 导入、模式/模型选择器、编码模式（含 `project.write` 能力）、工具格式容错与对话上下文修复：

- 公钥（`keygen` 输出）：`7HTSANvX9ULWiK84A2GW1Dy5h1gepY7GjUG+6FH1LT8=`
- 包：`chenzhixiang116-collab.aa-gui-0.2.0.oiplugin`（223492 bytes / 218.3 KiB，signed by chenzhixiang116-collab）
- SHA-256：`aa4a9dce26381625f028c005095c7507ff6a1bfad032d22a13d38c437d48509e`
- Release 标签 `v0.2.0`，附件 URL：`https://github.com/chenzhixiang116-collab/AA-GUI/releases/download/v0.2.0/chenzhixiang116-collab.aa-gui-0.2.0.oiplugin`
- registry 条目：保留 0.1.0（`cec1631638ff7641ce2b78e0b772be100b5ff87154e0edb3deae2b53242f54c8`）+ 追加 0.2.0
- 版本 PR：[l0ng-ai/openidea-plugins#824](https://github.com/l0ng-ai/openidea-plugins/pull/824)（此前 [#812](https://github.com/l0ng-ai/openidea-plugins/pull/812) 已合并，0.1.0 上架）
- 本地按 registry CI 链验证：17 项 unittest OK、`registry.py validate --base upstream/main --author chenzhixiang116-collab` 无 problems、下载附件 SHA 一致、`openidea-plugin check` `ok`、`openidea-plugin index` 对 0.1.0 / 0.2.0 验签通过（保留 0.2.0，13 个能力）。

维护规则：新 release 出来后若 `check` 失败会在 registry 开 issue，30 天内没有修好的版本就被下架；换密钥要用 `endorse` 让旧密钥给新密钥背书，否则用户更新时会看到「签名者变更」确认。

## 后续

- 编码模式（路线 D）已落地：插件内多轮工具循环（read / list / search / write），不依赖供应商的 function calling，不跑终端命令；后续可加 `edit` 局部替换（`apply_document_edits`，已有 `editor.write`）、Diff 审阅与构建 / 测试命令（需重新申请 `process:` High 风险能力）。
- 阶段 3：`@` 引用与选区的真实上下文权重、`/` 命令的服务端分发、图片粘贴（`clipboard.read`）；设置面板与 Claude 配置 JSON 导入已随自定义 web view 设置页落地，待发新版本。
- 阶段 4：`open_diff` / `open_file_diff` 的 AI 改动审阅、`apply-edit` 的完整编辑数组、AI Commit Message（`vcs.read` / `vcs.write`）。
- 阶段 5：会话导出；打包签名与发布市场已随 v0.2.0 走完（见上节发布产物），剩余维护者审核与索引发布。
- 路线 C：本机 CLI（PTY 协议）目前只在设置里占位，代码明确返回未实现；因此 v0.1.0 不申请 `process:` 能力，待实现后随新版本声明。
