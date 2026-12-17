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
  var BACKEND_LABEL = { agent: 'Native Agent', api: 'HTTPS API', cli: 'Local CLI' };

  var state = {
    version: 1,
    provider: 'claude',
    backend: 'agent',
    activeModel: '',
    activeName: '',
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
        + '桥接交给 Rust 插件，再派生为 OpenIDEA 原生 Agent 任务（路线 A），'
        + '或走 HTTPS API 的 `fetch_stream` 流式输出（路线 B）。\n\n'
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
      if (m.error && m.capability) {
        var actions = document.createElement('div');
        actions.className = 'error-actions';
        var btn = document.createElement('button');
        btn.className = 'link-btn';
        btn.textContent = '去授权';
        btn.onclick = function () { post({ op: 'open-permissions' }); };
        actions.appendChild(btn);
        el.appendChild(actions);
      }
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
    watchdog = setTimeout(function () {
      watchdog = null;
      if (!state.streaming) return;
      showStreamError('等待超时：' + Math.round(WATCHDOG_MS / 1000)
        + ' 秒内没有收到插件的任何响应，插件可能因超时被宿主重启，或请求已卡住。请重试；若反复出现，请打开 设置 › 插件 查看 AA GUI 状态。');
    }, WATCHDOG_MS);
  }

  function setStreaming(on) {
    state.streaming = on;
    $('btn-send').disabled = on;
    $('btn-cancel').hidden = !on;
    $('hint').textContent = on ? '正在生成…' : 'Enter 发送 · Shift+Enter 换行';
    if (on) { status('正在等待回复…', 'busy'); armWatchdog(); }
    else { clearWatchdog(); status(''); }
  }

  /** End the current turn with a visible, persisted-as-error bubble. */
  function showStreamError(msg, capability) {
    if (currentBubble) { currentBubble.remove(); currentBubble = null; }
    currentText = '';
    var el = makeMessage('assistant', '', { error: true });
    el.innerHTML = '<div class="error-head">' + escapeHtml(msg) + '</div>';
    if (capability) {
      var actions = document.createElement('div');
      actions.className = 'error-actions';
      var btn = document.createElement('button');
      btn.className = 'link-btn';
      btn.textContent = '去授权';
      btn.onclick = function () { post({ op: 'open-permissions' }); };
      actions.appendChild(btn);
      el.appendChild(actions);
    }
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

  function renderBackend() {
    var label = BACKEND_LABEL[state.backend] || state.backend;
    if (state.backend === 'api' && state.activeModel) label = 'API · ' + state.activeModel;
    $('backend-label').textContent = label;
    $('backend-pill').title = state.activeName ? ('当前供应商：' + state.activeName) : '';
  }

  /** Mirror the settings panel: a provider that is enabled there is an API
   * endpoint (Base URL / model / key), so chat must use the API backend
   * instead of opening a native Agent task. */
  function applySettings(s) {
    if (!s || !Array.isArray(s.providers)) return;
    var active = null;
    s.providers.forEach(function (p) { if (p && p.id === s.activeId) active = p; });
    if (active) {
      state.backend = 'api';
      state.activeModel = active.model || '';
      state.activeName = active.name || '';
    } else {
      state.activeModel = '';
      state.activeName = '';
      if (state.backend === 'api') state.backend = 'agent';
    }
    renderBackend();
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
        showStreamError(String(m.message || '请求失败'), m.capability);
        break;
      case 'restore':
        if (m.state && m.state.version === 1) {
          state.provider = m.state.provider || 'claude';
          state.backend = m.state.backend || 'agent';
          state.chips = Array.isArray(m.state.chips) ? m.state.chips.slice(0, 16) : [];
          renderChips();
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
      if (state.activeName || state.activeModel) {
        status('已启用供应商「' + (state.activeName || state.activeModel) + '」，消息走 API 后端；要派发原生 Agent 任务，请先在设置里停用该供应商');
      } else {
        state.backend = 'agent'; renderBackend(); remember();
      }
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
    post({
      op: 'send',
      text: text,
      context: chips.map(function (c) { return { path: c.path }; }),
      provider: state.provider,
      backend: state.backend
    });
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
  renderBackend();
  window.AAGUISettings.init({ post: post });
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && window.AAGUISettings.isOpen()) window.AAGUISettings.close();
  });
  onMessage(handleMessage);
  post({ op: 'ready' });
  post({ op: 'get-settings' });
})();
