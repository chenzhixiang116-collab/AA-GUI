/* AA GUI web view — message bridge, rendering and input interaction.
 *
 * In OpenIDEA the page runs in <iframe sandbox="allow-scripts"> with an opaque
 * origin, no network, no cookies and no storage. window.openidea is injected
 * before this script runs. Everything that needs the IDE goes through
 * openidea.postMessage / onMessage; the Rust plugin (Views::handle) replies
 * with host::post_view_message.
 *
 * When opened as a plain local file (no window.openidea), a tiny in-memory
 * preview bridge answers the same protocol so the GUI can be inspected
 * without the IDE. It never stores anything and is clearly labelled.
 */
(function () {
  'use strict';

  var $ = function (id) { return document.getElementById(id); };
  var realBridge = !!(window.openidea && typeof window.openidea.postMessage === 'function'
    && typeof window.openidea.onMessage === 'function');

  var COMMANDS = [
    { key: '/new', desc: '新建会话' },
    { key: '/clear', desc: '清空当前面板' },
    { key: '/diff', desc: '打开 Diff 预览' },
    { key: '/settings', desc: '打开插件设置' },
    { key: '/agent', desc: '发送消息并派生原生 Agent 任务' },
    { key: '/explain', desc: '解释当前选区' }
  ];
  var PROVIDERS = [
    { key: '#claude', desc: 'Claude Code' },
    { key: '#codex', desc: 'Codex' },
    { key: '#copilot', desc: 'GitHub Copilot' }
  ];
  var PREVIEW_FILES = ['src/lib.rs', 'web/app.js', 'plugin.toml', 'Cargo.toml', 'settings.schema.json'];
  var BACKEND_LABEL = { coding: '自主执行', api: 'HTTPS API', agent: 'Native Agent', cli: 'Local CLI' };
  var MODE_LABEL = { coding: '编码模式', api: '对话模式', agent: '原生 Agent', cli: 'CLI' };
  // What the bottom-left mode picker offers. These are the routes this plugin
  // can actually take: the open-source 5 permission modes belong to Claude
  // Code's tool approval, which the API route does not have (no tools) and the
  // native Agent route leaves entirely to the IDE's Agents window (the host's
  // start_agent_task has no permission-mode field). The coding route is AA
  // GUI's own tool loop: it reads / searches / writes project files itself.
  var MODE_ITEMS = [
    {
      id: 'coding', label: '编码模式',
      desc: 'AA GUI 自己执行任务：读取 / 搜索项目文件并写入代码改动，多轮直到完成（需 project.write 权限，不运行终端命令）',
      icon: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 17l6-5-6-5"/><path d="M12 19h8"/></svg>'
    },
    {
      id: 'api', label: '对话模式',
      desc: '只聊天：流式请求启用中的供应商（Base URL · 模型 · 密钥），直接回复，不读写项目文件',
      icon: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11.5a7.5 7.5 0 0 1-7.5 7.5H8l-4 3v-4.6A7.5 7.5 0 0 1 8.5 4h4A7.5 7.5 0 0 1 20 11.5Z"/><path d="M9 10h6M9 13.5h3.5"/></svg>'
    },
    {
      id: 'agent', label: '原生 Agent 任务',
      desc: '把提示词交给 IDE 原生 Agent 窗口，由它审批权限并执行；不经过供应商配置',
      icon: '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l2.2 5.3L20 10l-5.8 1.7L12 17l-2.2-5.3L4 10l5.8-1.7L12 3Z"/><path d="M18 16l.8 2 2 .8-2 .8-.8 2-.8-2-2-.8 2-.8.8-2Z"/></svg>'
    }
  ];
  var MODEL_ICON = '<svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3Z"/><path d="M12 12l8-4.5M12 12v9M12 12L4 7.5"/></svg>';

  var state = {
    version: 1,
    provider: 'claude',
    // 'auto' lets the plugin decide (enabled provider → coding, none → agent);
    // 'coding' / 'api' / 'agent' / 'cli' are explicit picks from the mode menu.
    mode: 'auto',
    backend: 'agent',
    activeModel: '',
    activeName: '',
    settings: null,
    chips: [],
    messages: [],
    contextFiles: [],
    streaming: false,
    sessionId: ''
  };

  var currentBubble = null;
  var currentText = '';
  var suggestions = [];
  var suggIndex = 0;
  var suggTrigger = null;
  // If the plugin instance is killed by the host (e.g. a call over its time
  // budget) or the request hangs, no done/error ever arrives. The watchdog
  // then ends the stuck spinner instead of leaving the chat "生成中" forever.
  var WATCHDOG_MS = 30000;
  // 编码模式每轮是一次非流式请求，插件最长等 120 s 才返回整段回复，中间没有
  // token 可推；看门狗放宽到 150 s，避免慢模型被误判成卡死。
  var CODING_WATCHDOG_MS = 150000;
  var watchdog = null;

  /* ---------- bridge ---------- */

  function post(obj) {
    try {
      if (realBridge) window.openidea.postMessage(JSON.stringify(obj));
      else preview.post(obj);
    } catch (e) { /* best effort, never block the frame */ }
  }

  function onMessage(fn) {
    if (realBridge) window.openidea.onMessage(fn);
    else preview.listen(fn);
  }

  var preview = (function () {
    var listener = null;
    var snapshot = null;
    var timers = [];
    // Sample settings so the settings panel can be inspected without the IDE.
    var settings = {
      version: 1, activeId: 'p-company', useLocalSettings: false, useCliLogin: false, backend: 'agent',
      providers: [
        { id: 'p-cc', name: 'cc', kind: 'claude-code', group: 'claude-code', baseUrl: '', model: '', secretName: '', keyHint: '', note: '', enabled: true },
        { id: 'p-deepseek', name: 'DeepSeek', kind: 'openai-compatible', group: 'claude-code', baseUrl: 'https://api.deepseek.com', model: 'deepseek-chat', secretName: '', keyHint: '', note: 'cc-switch', enabled: true },
        { id: 'p-momi', name: '小米momi', kind: 'openai-compatible', group: 'claude-code', baseUrl: '', model: '', secretName: '', keyHint: '', note: '', enabled: true },
        { id: 'p-zhipu', name: 'Zhipu GLM', kind: 'openai-compatible', group: 'claude-code', baseUrl: 'https://open.bigmodel.cn', model: 'glm-4.6', secretName: '', keyHint: '', note: 'cc-switch', enabled: true },
        { id: 'p-company', name: '公司专业账号', kind: 'claude-code', group: 'claude-code', baseUrl: 'https://gateway.example.com', model: 'deepseek-v4-pro', authMode: 'bearer', modelMap: { fable: 'deepseek-v4-pro', sonnet: 'deepseek-v4-pro', opus: 'deepseek-flash', haiku: 'deepseek-v4-flash', reasoning: 'deepseek-v4-pro' }, secretName: 'anthropic-key', keyHint: 'sk-xuDRMkE1XQ0ndcu…', note: 'Claude settings.json', enabled: true }
      ],
      models: [
        { id: 'm-1', name: 'Claude Sonnet 4.5', provider: 'claude', modelId: 'claude-sonnet-4-5', contextWindow: 200000, isDefault: true },
        { id: 'm-2', name: 'DeepSeek Chat', provider: 'other', modelId: 'deepseek-chat', contextWindow: 128000, isDefault: false }
      ]
    };
    function emit(obj) {
      if (listener) { try { listener(JSON.stringify(obj)); } catch (e) { /* ignore */ } }
    }
    function later(fn, ms) { var t = setTimeout(fn, ms); timers.push(t); }
    function clearTimers() { timers.forEach(clearTimeout); timers = []; }
    function streamAnswer(text) {
      var reply = '收到：「' + text.slice(0, 60) + '」\n\n'
        + '这是**预览模式**的模拟回复。真实环境里，这条消息会由 `window.openidea` '
        + '桥接交给 Rust 插件：编码模式由插件自己多轮调用模型并读写项目文件（路线 D），'
        + '对话模式走 HTTPS API 的 `fetch_stream` 流式输出（路线 B），'
        + '也可以派生为 OpenIDEA 原生 Agent 任务（路线 A）。\n\n'
        + '```rust\nhost::post_view_message("chat", &reply.to_string())?;\n```\n\n'
        + '- `@` 引用文件会变成上下文芯片\n- `/` 斜杠命令由插件分发\n- `#` 切换后端引擎';
      var i = 0;
      function step() {
        if (i >= reply.length) { emit({ op: 'done', sessionId: 'preview-session' }); return; }
        var n = Math.min(4 + Math.floor(Math.random() * 8), reply.length - i);
        emit({ op: 'delta', text: reply.slice(i, i + n) });
        i += n;
        later(step, 18);
      }
      later(step, 220);
    }
    return {
      listen: function (fn) { listener = fn; },
      post: function (m) {
        switch (m.op) {
          case 'ready':
            later(function () {
              if (snapshot) emit({ op: 'restore', state: snapshot });
              emit({ op: 'session', messages: [] });
              emit({ op: 'context', files: PREVIEW_FILES });
              emit({ op: 'status', text: '预览模式：桥接由本地 mock 提供，不会连接 IDE' });
            }, 60);
            break;
          case 'state': snapshot = m.state; break;
          case 'send': streamAnswer(m.text || ''); break;
          case 'cancel': clearTimers(); emit({ op: 'done' }); break;
          case 'new-session': emit({ op: 'session', messages: [], sessionId: 'preview-' + Date.now() }); break;
          case 'insert-file':
          case 'ask-selection':
            later(function () { emit({ op: 'prompt', text: '请解释 src/lib.rs 中 Views::handle 的消息分发逻辑' }); }, 120);
            break;
          case 'open-diff': emit({ op: 'status', text: '预览模式：Diff 由 IDE 的 open-diff 页面协议打开' }); break;
          case 'get-settings':
            later(function () { emit({ op: 'settings', settings: settings }); }, 40);
            break;
          case 'save-settings':
            settings = m.settings;
            later(function () { emit({ op: 'settings-saved', message: '预览模式：配置仅存于内存，刷新即丢失' }); }, 30);
            break;
          case 'set-active-model': {
            var hit = null;
            (settings.providers || []).forEach(function (p) { if (p.id === settings.activeId) hit = p; });
            if (hit) {
              hit.model = String(m.model || '');
              later(function () { emit({ op: 'settings-saved', message: '预览模式：模型已切换为 ' + hit.model }); }, 30);
            } else {
              emit({ op: 'status', text: '还没有启用的供应商，无法切换模型' });
            }
            break;
          }
          case 'export-settings':
            later(function () { emit({ op: 'status', text: '预览模式：导出需 clipboard 能力，由 Rust 层复制到剪贴板' }); }, 40);
            break;
          case 'import-settings':
            later(function () { emit({ op: 'status', text: '预览模式：剪贴板不可用，请用「导入文本」粘贴 JSON' }); }, 40);
            break;
          case 'store-secret':
            later(function () { emit({ op: 'status', text: '预览模式：密钥不会写入系统钥匙串（真实环境由插件写入 anthropic-key）' }); }, 40);
            break;
          case 'test-provider':
            later(function () { emit({ op: 'status', text: '预览模式：供应商测试由 Rust 层走 fetch_stream 执行' }); }, 40);
            break;
          case 'open-settings':
          case 'open-permissions': emit({ op: 'status', text: '预览模式：由插件调用宿主设置 API' }); break;
          default: break;
        }
      }
    };
  })();

  /* ---------- rendering ---------- */

  function escapeHtml(s) {
    return String(s).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }

  function inline(s) {
    return escapeHtml(s)
      .replace(/`([^`]+)`/g, '<code class="inline">$1</code>')
      .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
      .replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
        '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
  }

  function renderMarkdown(src) {
    var lines = String(src || '').replace(/\r\n/g, '\n').split('\n');
    var out = '', inCode = false, code = [], para = [], list = [];
    function flushPara() {
      if (para.length) { out += '<p>' + para.map(inline).join('<br>') + '</p>'; para = []; }
    }
    function flushList() {
      if (list.length) { out += '<ul><li>' + list.map(inline).join('</li><li>') + '</li></ul>'; list = []; }
    }
    function flushCode() {
      out += '<pre><code>' + escapeHtml(code.join('\n')) + '</code></pre>';
      code = [];
    }
    for (var i = 0; i < lines.length; i++) {
      var l = lines[i];
      if (/^\s*```/.test(l)) {
        if (inCode) { flushCode(); inCode = false; }
        else { flushPara(); flushList(); inCode = true; }
        continue;
      }
      if (inCode) { code.push(l); continue; }
      var li = /^\s*(?:[-*]|\d+\.)\s+(.*)$/.exec(l);
      if (li) { flushPara(); list.push(li[1]); continue; }
      flushList();
      if (l.trim() === '') { flushPara(); continue; }
      para.push(l);
    }
    if (inCode) flushCode();
    flushList();
    flushPara();
    return out;
  }

  function setBubbleHtml(el, text, streaming) {
    el.innerHTML = renderMarkdown(text) + (streaming ? '<span class="cursor"></span>' : '');
  }

  function scrollToBottom() {
    var box = $('messages');
    box.scrollTop = box.scrollHeight;
  }

  function makeMessage(role, text, opts) {
    opts = opts || {};
    var wrap = document.createElement('div');
    wrap.className = 'msg ' + role;
    var avatar = document.createElement('div');
    avatar.className = 'msg-avatar';
    avatar.textContent = role === 'user' ? 'U' : 'AI';
    var body = document.createElement('div');
    body.className = 'msg-body';
    var meta = document.createElement('div');
    meta.className = 'msg-meta';
    var who = document.createElement('span');
    who.className = 'who';
    who.textContent = role === 'user' ? '你' : (opts.label || 'AA GUI');
    meta.appendChild(who);
    var time = document.createElement('span');
    time.textContent = new Date().toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' });
    meta.appendChild(time);
    body.appendChild(meta);
    var bubble = document.createElement('div');
    bubble.className = 'bubble' + (opts.error ? ' error' : '');
    body.appendChild(bubble);
    wrap.appendChild(avatar);
    wrap.appendChild(body);
    $('messages').appendChild(wrap);
    return bubble;
  }

  function showEmpty(show) {
    $('empty').style.display = show ? '' : 'none';
  }

  function renderAll() {
    var box = $('messages');
    Array.prototype.slice.call(box.querySelectorAll('.msg')).forEach(function (n) { n.remove(); });
    state.messages.forEach(function (m) {
      var el = makeMessage(m.role, m.text, { label: m.label, error: m.error });
      setBubbleHtml(el, m.text, false);
      if (m.error && (m.capability || m.page)) appendErrorActions(el, m.capability, m.page);
      if (m.chips && m.chips.length) {
        var chips = document.createElement('div');
        m.chips.forEach(function (c) {
          var s = document.createElement('span');
          s.className = 'chip-inline';
          s.textContent = '@' + c.path;
          chips.appendChild(s);
        });
        el.insertBefore(chips, el.firstChild);
      }
    });
    showEmpty(state.messages.length === 0);
    scrollToBottom();
  }

  function status(text, tone) {
    var el = $('status-line');
    el.hidden = !text;
    el.textContent = text || '';
    var dot = $('backend-pill').querySelector('.dot');
    dot.className = 'dot' + (tone ? ' ' + tone : '');
  }

  function clearWatchdog() {
    if (watchdog) { clearTimeout(watchdog); watchdog = null; }
  }

  function armWatchdog() {
    clearWatchdog();
    if (!state.streaming) return;
    var wait = state.backend === 'coding' ? CODING_WATCHDOG_MS : WATCHDOG_MS;
    watchdog = setTimeout(function () {
      watchdog = null;
      if (!state.streaming) return;
      showStreamError('等待超时：' + Math.round(wait / 1000)
        + ' 秒内没有收到插件的任何响应，插件可能因超时被宿主重启，或请求已卡住。请重试；若反复出现，请打开 设置 › 插件 查看 AA GUI 状态。');
    }, wait);
  }

  function setStreaming(on) {
    state.streaming = on;
    $('btn-send').disabled = on;
    $('btn-cancel').hidden = !on;
    $('hint').textContent = on ? '正在生成…' : 'Enter 发送 · Shift+Enter 换行';
    if (on) { status('正在等待回复…', 'busy'); armWatchdog(); }
    else { clearWatchdog(); status(''); }
  }

  /** Action buttons under an error bubble. A `net:setting:` denial carries
   * page:"general" so the user gets a one-click "打开通用设置" that lands on
   * the IDE's AA GUI › General page, where the API Base URL field now always
   * shows (it used to be hidden unless the native Backend was API). */
  function appendErrorActions(el, capability, page) {
    if (!capability && !page) return;
    var actions = document.createElement('div');
    actions.className = 'error-actions';
    if (page) {
      var openBtn = document.createElement('button');
      openBtn.className = 'link-btn';
      openBtn.textContent = '打开通用设置';
      openBtn.onclick = function () { post({ op: 'open-settings', page: page }); };
      actions.appendChild(openBtn);
    }
    if (capability) {
      var btn = document.createElement('button');
      btn.className = 'link-btn';
      btn.textContent = page ? '打开权限页' : '去授权';
      btn.onclick = function () { post({ op: 'open-permissions' }); };
      actions.appendChild(btn);
    }
    el.appendChild(actions);
  }

  /** End the current turn with a visible, persisted-as-error bubble. */
  function showStreamError(msg, capability, page) {
    if (currentBubble) { currentBubble.remove(); currentBubble = null; }
    currentText = '';
    var el = makeMessage('assistant', '', { error: true });
    el.innerHTML = '<div class="error-head">' + escapeHtml(msg) + '</div>';
    appendErrorActions(el, capability, page);
    showEmpty(false);
    setStreaming(false);
    status(msg, 'error');
    scrollToBottom();
  }

  function remember() {
    post({
      op: 'state',
      state: {
        version: 1,
        provider: state.provider,
        backend: state.backend,
        mode: state.mode,
        chips: state.chips
      }
    });
  }

  function renderChips() {
    var box = $('chips');
    box.innerHTML = '';
    box.hidden = state.chips.length === 0;
    state.chips.forEach(function (c, idx) {
      var el = document.createElement('span');
      el.className = 'chip';
      var label = document.createElement('span');
      label.className = 'chip-label';
      label.textContent = '@' + c.path;
      var x = document.createElement('button');
      x.className = 'chip-x';
      x.title = '移除';
      x.textContent = '×';
      x.onclick = function () { state.chips.splice(idx, 1); renderChips(); remember(); };
      el.appendChild(label);
      el.appendChild(x);
      box.appendChild(el);
    });
  }

  /* ---------- mode & model pickers (bottom-left of the composer) ---------- */

  function activeProvider() {
    var s = state.settings;
    if (!s || !Array.isArray(s.providers) || !s.activeId) return null;
    var hit = null;
    s.providers.forEach(function (p) { if (p && p.id === s.activeId) hit = p; });
    return hit && hit.enabled !== false ? hit : null;
  }

  /** Derive state.backend from the user's mode pick and the enabled provider. */
  function syncBackend() {
    var has = !!activeProvider();
    if (!has && (state.mode === 'api' || state.mode === 'coding')) state.mode = 'auto';
    state.backend = state.mode === 'auto' ? (has ? 'coding' : 'agent') : state.mode;
  }

  /** Models the model picker offers: the provider's main model, its five
   * modelMap aliases (Sonnet / Opus / Haiku / Fable / 推理) and the custom
   * models registered in the settings panel, de-duplicated. */
  function modelChoices() {
    var out = [];
    var seen = {};
    function add(id, tag) {
      id = String(id == null ? '' : id).trim();
      if (!id || seen[id]) return;
      seen[id] = true;
      out.push({ id: id, tag: tag || '' });
    }
    var p = activeProvider();
    if (p) {
      add(p.model, '主模型');
      var mm = p.modelMap || {};
      [['sonnet', 'Sonnet'], ['opus', 'Opus'], ['haiku', 'Haiku'], ['fable', 'Fable'], ['reasoning', '推理']]
        .forEach(function (pair) { add(mm[pair[0]], pair[1] + ' 映射'); });
    }
    var s = state.settings;
    ((s && s.models) || []).forEach(function (m) { if (m) add(m.modelId, m.name || '自定义模型'); });
    return out;
  }

  function clearNode(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  function el(tag, cls, text) {
    var n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = text;
    return n;
  }

  function closeMenus() {
    ['mode', 'model'].forEach(function (which) {
      var menu = $(which + '-menu');
      if (menu) menu.hidden = true;
      var btn = $('btn-' + which);
      if (btn) {
        if (btn.classList) btn.classList.remove('open');
        if (btn.setAttribute) btn.setAttribute('aria-expanded', 'false');
      }
    });
  }

  function toggleMenu(which) {
    var menu = $(which + '-menu');
    var opening = menu.hidden;
    closeMenus();
    if (!opening) return;
    if (which === 'mode') renderModeMenu(); else renderModelMenu();
    menu.hidden = false;
    var btn = $('btn-' + which);
    if (btn) {
      if (btn.classList) btn.classList.add('open');
      if (btn.setAttribute) btn.setAttribute('aria-expanded', 'true');
    }
  }

  function renderModeMenu() {
    var box = $('mode-menu');
    clearNode(box);
    box.appendChild(el('div', 'picker-head', '运行模式'));
    MODE_ITEMS.forEach(function (item) {
      var on = state.backend === item.id;
      var b = el('button', 'picker-item mode' + (on ? ' active' : ''));
      b.type = 'button';
      b.setAttribute('role', 'menuitemradio');
      b.setAttribute('aria-checked', on ? 'true' : 'false');
      var ico = el('span', 'pi-ico');
      ico.innerHTML = item.icon;
      var main = el('span', 'pi-main');
      main.appendChild(el('span', 'pi-title', item.label));
      main.appendChild(el('span', 'pi-desc', item.desc));
      b.appendChild(ico);
      b.appendChild(main);
      b.appendChild(el('span', 'pi-check', on ? '✓' : ''));
      b.onclick = function () { chooseMode(item.id); };
      box.appendChild(b);
    });
    var p = activeProvider();
    var foot;
    if (state.backend === 'agent') {
      foot = '原生 Agent 任务由 IDE 的 Agents 窗口审批权限并发送。';
    } else if (state.backend === 'coding') {
      foot = '编码模式由 AA GUI 直接读写项目文件（需 project.write 权限），不运行终端命令。'
        + (p ? '当前供应商：' + (state.activeName || p.name || '') + (state.activeModel ? ' · ' + state.activeModel : '') : '');
    } else {
      foot = p ? '当前供应商：' + (state.activeName || p.name || '') + (state.activeModel ? ' · ' + state.activeModel : '')
        : '还没有启用的供应商。';
    }
    box.appendChild(el('div', 'picker-foot', foot));
  }

  function renderModelMenu() {
    var box = $('model-menu');
    clearNode(box);
    box.appendChild(el('div', 'picker-head', '模型（写入当前供应商的主模型）'));
    var choices = modelChoices();
    if (!choices.length) {
      box.appendChild(el('div', 'picker-empty', '还没有可用模型：先在设置里启用一个供应商，或登记自定义模型。'));
    }
    choices.forEach(function (c) {
      var on = c.id === state.activeModel;
      var b = el('button', 'picker-item model' + (on ? ' active' : ''));
      b.type = 'button';
      b.setAttribute('role', 'menuitemradio');
      b.setAttribute('aria-checked', on ? 'true' : 'false');
      var ico = el('span', 'pi-ico');
      ico.innerHTML = MODEL_ICON;
      var main = el('span', 'pi-main');
      main.appendChild(el('span', 'pi-title mono', c.id));
      main.appendChild(el('span', 'pi-desc', c.tag || '模型'));
      b.appendChild(ico);
      b.appendChild(main);
      b.appendChild(el('span', 'pi-check', on ? '✓' : ''));
      b.onclick = function () { chooseModel(c.id); };
      box.appendChild(b);
    });
    var manage = el('button', 'picker-item manage');
    manage.type = 'button';
    manage.appendChild(el('span', 'pi-ico', '＋'));
    manage.appendChild(el('span', 'pi-main pi-title', '管理 / 添加模型…'));
    manage.onclick = function () {
      closeMenus();
      if (window.AAGUISettings) window.AAGUISettings.open('models');
    };
    box.appendChild(manage);
  }

  function chooseMode(id) {
    closeMenus();
    if ((id === 'api' || id === 'coding') && !activeProvider()) {
      status('还没有启用的供应商：请点右上角 ⚙ 在设置里启用一个供应商，再选择「' + (MODE_LABEL[id] || id) + '」', 'error');
      return;
    }
    state.mode = id;
    syncBackend();
    renderBackend();
    remember();
    var item = null;
    MODE_ITEMS.forEach(function (it) { if (it.id === id) item = it; });
    var label = item ? item.label : MODE_LABEL[id] || id;
    var sup = '供应商 ' + (state.activeName || '') + (state.activeModel ? ' · ' + state.activeModel : '');
    if (id === 'coding') {
      status('已切换为「' + label + '」：AA GUI 将自行读取 / 修改项目文件（' + sup + '）');
    } else if (id === 'api') {
      status('已切换为「' + label + '」：使用' + sup);
    } else {
      status('已切换为「' + label + '」：消息交给 IDE 原生 Agent 窗口，审阅后发送');
    }
  }

  function chooseModel(id) {
    closeMenus();
    if (!id) return;
    if (!activeProvider()) {
      status('还没有启用的供应商，无法切换模型：请先在设置里启用一个供应商', 'error');
      return;
    }
    state.activeModel = id;
    renderBackend();
    post({ op: 'set-active-model', model: id });
    status('模型已切换为 ' + id + '（已写入当前供应商）');
  }

  function renderBackend() {
    var label = BACKEND_LABEL[state.backend] || state.backend;
    if (state.backend === 'api' && state.activeModel) label = 'API · ' + state.activeModel;
    if (state.backend === 'coding' && state.activeModel) label = '编码 · ' + state.activeModel;
    $('backend-label').textContent = label;
    $('backend-pill').title = state.activeName ? ('当前供应商：' + state.activeName) : '';
    // The bottom-left pickers mirror the same state.
    $('mode-label').textContent = MODE_LABEL[state.backend] || state.backend;
    $('mode-ico').className = 'picker-ico' + (state.backend === 'api' || state.backend === 'coding' ? ' accent' : '');
    $('btn-mode').title = '运行模式：' + (MODE_LABEL[state.backend] || state.backend) + '（点击切换）';
    $('model-label').textContent = state.activeModel || '选择模型';
    $('btn-model').title = state.activeModel
      ? ('当前模型：' + state.activeModel + (state.activeName ? ' · ' + state.activeName : ''))
      : '选择模型（需先在设置里启用供应商）';
    $('model-picker').classList.toggle('empty', !state.activeModel);
  }

  /** Mirror the settings panel: a provider that is enabled there is an API
   * endpoint (Base URL / model / key), so the default "auto" mode uses the API
   * backend instead of opening a native Agent task. An explicit mode pick
   * from the mode menu is kept. */
  function applySettings(s) {
    if (!s || !Array.isArray(s.providers)) return;
    state.settings = s;
    var active = activeProvider();
    state.activeModel = active ? String(active.model || '') : '';
    state.activeName = active ? String(active.name || '') : '';
    syncBackend();
    renderBackend();
    if ($('model-menu') && !$('model-menu').hidden) renderModelMenu();
  }

  /* ---------- incoming protocol ---------- */

  function handleMessage(raw) {
    var m;
    try { m = JSON.parse(raw); } catch (e) { return; }
    if (window.AAGUISettings && window.AAGUISettings.isOpen()) window.AAGUISettings.onMessage(m);
    switch (m.op) {
      case 'delta':
        if (!currentBubble) {
          currentBubble = makeMessage('assistant', '', { label: state.provider });
          currentText = '';
          showEmpty(false);
        }
        currentText += String(m.text || '');
        setBubbleHtml(currentBubble, currentText, true);
        armWatchdog();
        scrollToBottom();
        break;
      case 'done':
        if (currentBubble) {
          setBubbleHtml(currentBubble, currentText, false);
          state.messages.push({ role: 'assistant', text: currentText, label: state.provider });
        }
        currentBubble = null;
        currentText = '';
        if (m.sessionId) { state.sessionId = m.sessionId; $('session-name').textContent = m.sessionId; }
        setStreaming(false);
        break;
      case 'error':
        showStreamError(String(m.message || '请求失败'), m.capability, m.page);
        break;
      case 'restore':
        if (m.state && m.state.version === 1) {
          state.provider = m.state.provider || 'claude';
          // Only the composer's mode pick is restored; snapshots written by
          // older builds have no "mode" and restore as auto.
          state.mode = (m.state.mode === 'coding' || m.state.mode === 'api'
            || m.state.mode === 'agent' || m.state.mode === 'cli') ? m.state.mode : 'auto';
          state.chips = Array.isArray(m.state.chips) ? m.state.chips.slice(0, 16) : [];
          renderChips();
          syncBackend();
          renderBackend();
        }
        break;
      case 'session':
        state.messages = Array.isArray(m.messages) ? m.messages.slice(-100) : [];
        if (m.sessionId) { state.sessionId = m.sessionId; $('session-name').textContent = m.sessionId; }
        currentBubble = null;
        currentText = '';
        renderAll();
        break;
      case 'context':
        if (Array.isArray(m.files)) state.contextFiles = m.files;
        if (Array.isArray(m.chips)) {
          m.chips.forEach(function (c) {
            var path = typeof c === 'string' ? c : c.path;
            if (path && !state.chips.some(function (x) { return x.path === path; })) {
              state.chips.push({ path: path });
            }
          });
          renderChips();
          remember();
        }
        break;
      case 'prompt':
        $('input').value = String(m.text || '');
        autoGrow();
        $('input').focus();
        break;
      case 'focus-input':
        $('input').focus();
        break;
      case 'status':
        status(m.text || '');
        armWatchdog();
        break;
      case 'settings':
        applySettings(m.settings);
        break;
      case 'settings-saved':
        // The panel just changed the active provider; refresh the pill.
        post({ op: 'get-settings' });
        break;
      default:
        break;
    }
  }

  /* ---------- composer ---------- */

  function autoGrow() {
    var el = $('input');
    el.style.height = 'auto';
    el.style.height = Math.min(el.scrollHeight, 160) + 'px';
  }

  function addChip(path) {
    if (!path) return;
    if (state.chips.length >= 16) return;
    if (!state.chips.some(function (c) { return c.path === path; })) {
      state.chips.push({ path: path });
      renderChips();
      remember();
    }
  }

  function send() {
    if (state.streaming) return;
    var el = $('input');
    var text = el.value.trim();
    var chips = state.chips.slice();
    if (!text && chips.length === 0) return;

    if (/^\/new\b/.test(text)) { newSession(); el.value = ''; autoGrow(); return; }
    if (/^\/clear\b/.test(text)) { state.messages = []; renderAll(); el.value = ''; autoGrow(); return; }
    if (/^\/diff\b/.test(text)) { openDiff(); el.value = ''; autoGrow(); return; }
    if (/^\/settings\b/.test(text)) { window.AAGUISettings.open(); el.value = ''; autoGrow(); return; }
    if (/^\/agent\b/.test(text)) {
      el.value = '';
      autoGrow();
      chooseMode('agent');
      return;
    }
    if (/^\/explain\b/.test(text)) { text = '解释当前选中的代码'; }

    state.messages.push({ role: 'user', text: text, chips: chips });
    renderAll();
    el.value = '';
    autoGrow();
    state.chips = [];
    renderChips();
    hideSuggestions();
    currentBubble = makeMessage('assistant', '', { label: state.provider });
    currentText = '';
    setBubbleHtml(currentBubble, '', true);
    showEmpty(false);
    setStreaming(true);
    scrollToBottom();
    var payload = {
      op: 'send',
      text: text,
      context: chips.map(function (c) { return { path: c.path }; }),
      provider: state.provider,
      // "auto" lets the plugin decide (enabled provider → api); an explicit
      // mode pick is passed through as-is.
      backend: state.mode === 'auto' ? 'auto' : state.backend
    };
    if ((state.backend === 'api' || state.backend === 'coding') && state.activeModel) payload.model = state.activeModel;
    post(payload);
    remember();
  }

  function newSession() {
    state.messages = [];
    currentBubble = null;
    currentText = '';
    setStreaming(false);
    renderAll();
    $('session-name').textContent = '新会话';
    post({ op: 'new-session' });
    remember();
  }

  function openDiff() {
    post({
      op: 'open-diff',
      left: '// before\nfn main() { println!("hello"); }',
      right: '// after\nfn main() { println!("hello, OpenIDEA"); }',
      fileName: 'example.rs',
      title: 'AA GUI Diff'
    });
  }

  /* ---------- autocomplete ---------- */

  function triggerFor(value, caret) {
    var before = value.slice(0, caret);
    var m = /(^|\s)([\/@#])([\w.\-\/]*)$/.exec(before);
    if (!m) return null;
    return { type: m[2], query: m[3], start: caret - m[3].length - 1, end: caret };
  }

  function candidates(trigger) {
    var q = (trigger.query || '').toLowerCase();
    if (trigger.type === '/') {
      return COMMANDS.filter(function (c) { return c.key.indexOf(q) === 0; });
    }
    if (trigger.type === '#') {
      return PROVIDERS.filter(function (c) { return c.key.toLowerCase().indexOf(q) === 0; });
    }
    var files = state.contextFiles.length ? state.contextFiles : PREVIEW_FILES;
    return files.filter(function (f) { return f.toLowerCase().indexOf(q) !== -1; })
      .slice(0, 12).map(function (f) { return { key: '@' + f, desc: '引用文件作为上下文' }; });
  }

  function showSuggestions() {
    var el = $('input');
    var t = triggerFor(el.value, el.selectionStart);
    if (!t) { hideSuggestions(); return; }
    var list = candidates(t);
    if (!list.length) { hideSuggestions(); return; }
    suggTrigger = t;
    suggestions = list;
    suggIndex = 0;
    var box = $('suggestions');
    var head = t.type === '/' ? '斜杠命令' : (t.type === '@' ? '引用文件' : '选择引擎');
    var html = '<div class="sugg-head">' + head + '</div>';
    list.forEach(function (c, i) {
      html += '<button class="sugg-item' + (i === 0 ? ' active' : '') + '" data-i="' + i + '">'
        + '<span class="sugg-key">' + escapeHtml(c.key) + '</span>'
        + '<span class="sugg-desc">' + escapeHtml(c.desc) + '</span></button>';
    });
    box.innerHTML = html;
    box.hidden = false;
    Array.prototype.forEach.call(box.querySelectorAll('.sugg-item'), function (btn) {
      btn.onmousedown = function (e) { e.preventDefault(); chooseSuggestion(Number(btn.dataset.i)); };
    });
  }

  function hideSuggestions() {
    $('suggestions').hidden = true;
    suggestions = [];
    suggTrigger = null;
  }

  function moveSuggestion(delta) {
    if (!suggestions.length) return;
    suggIndex = (suggIndex + delta + suggestions.length) % suggestions.length;
    Array.prototype.forEach.call($('suggestions').querySelectorAll('.sugg-item'), function (btn, i) {
      btn.classList.toggle('active', i === suggIndex);
    });
  }

  function chooseSuggestion(i) {
    if (!suggTrigger) return;
    var c = suggestions[i];
    if (!c) return;
    var el = $('input');
    var t = suggTrigger;
    var value = el.value;
    var rest = value.slice(t.end);
    el.value = value.slice(0, t.start) + rest;
    if (t.type === '@') addChip(c.key.slice(1));
    else if (t.type === '#') { state.provider = c.key.slice(1); renderBackend(); remember(); }
    else if (t.type === '/') {
      el.value = c.key + ' ' + value.slice(t.end);
    }
    hideSuggestions();
    el.focus();
    autoGrow();
  }

  /* ---------- wiring ---------- */

  $('input').addEventListener('input', function () { autoGrow(); showSuggestions(); });
  $('input').addEventListener('keydown', function (e) {
    if (!$('suggestions').hidden) {
      if (e.key === 'ArrowDown') { e.preventDefault(); moveSuggestion(1); return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); moveSuggestion(-1); return; }
      if (e.key === 'Escape') { e.preventDefault(); hideSuggestions(); return; }
      if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); chooseSuggestion(suggIndex); return; }
    }
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); send(); }
  });
  $('btn-send').onclick = send;
  $('btn-cancel').onclick = function () { post({ op: 'cancel' }); setStreaming(false); };
  $('btn-new').onclick = newSession;
  $('btn-settings').onclick = function () { window.AAGUISettings.open(); };
  $('btn-selection').onclick = function () { post({ op: 'ask-selection' }); };
  $('btn-diff').onclick = openDiff;
  $('btn-mode').onclick = function () { toggleMenu('mode'); };
  $('btn-model').onclick = function () { toggleMenu('model'); };
  document.addEventListener('click', function (e) {
    var t = e && e.target;
    while (t && t !== document && t.classList) {
      if (t.classList.contains('picker')) return;
      t = t.parentNode;
    }
    closeMenus();
  });
  Array.prototype.forEach.call(document.querySelectorAll('.shortcut'), function (b) {
    b.onclick = function () { $('input').value = b.dataset.prompt; autoGrow(); send(); };
  });

  if (realBridge && window.openidea.onThemeChange) {
    window.openidea.onThemeChange(function () { /* CSS variables already follow the theme */ });
  } else if (window.matchMedia) {
    var mq = window.matchMedia('(prefers-color-scheme: dark)');
    var apply = function () { document.documentElement.setAttribute('data-theme', mq.matches ? 'dark' : 'light'); };
    apply();
    if (mq.addEventListener) mq.addEventListener('change', apply);
  }

  $('mode-tag').textContent = realBridge ? 'IDE' : '预览';
  renderChips();
  syncBackend();
  renderBackend();
  window.AAGUISettings.init({ post: post });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') {
      if (!$('mode-menu').hidden || !$('model-menu').hidden) { closeMenus(); return; }
      if (window.AAGUISettings.isOpen()) window.AAGUISettings.close();
    }
  });
  onMessage(handleMessage);
  post({ op: 'ready' });
  post({ op: 'get-settings' });
})();
