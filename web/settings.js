/* AA GUI settings panel — a plugin-view reimplementation of the CC GUI
 * provider / model management screen.
 *
 * The IDE does not support custom web settings pages, so this panel lives in
 * the plugin's own web view. Config is persisted by the Rust plugin through
 * host::storage (the iframe itself has no storage, no network and no cookies).
 *
 * Protocol:
 *   page -> plugin: get-settings, save-settings, import-settings,
 *                   export-settings, test-provider, open-settings,
 *                   open-permissions
 *   plugin -> page: settings, settings-saved, status
 */
(function () {
  'use strict';

  var $ = function (id) { return document.getElementById(id); };
  var post = function () { };
  var cfg = null;
  var tab = 'claude-code';
  var page = 'main';

  var GROUPS = { 'claude-code': 'Claude Code', codex: 'Codex', cli: 'CLI' };
  var KINDS = [
    { v: 'claude-code', t: 'Claude Code 兼容' },
    { v: 'codex', t: 'Codex 兼容' },
    { v: 'cli', t: '本机 CLI' },
    { v: 'openai-compatible', t: 'OpenAI 兼容 API' }
  ];
  var SECRETS = [
    { v: '', t: '不使用密钥' },
    { v: 'anthropic-key', t: 'anthropic-key（系统钥匙串）' },
    { v: 'openai-key', t: 'openai-key（系统钥匙串）' }
  ];
  var ICONS = {
    edit: '<svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L8 18l-4 1 1-4Z"/></svg>',
    del: '<svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/></svg>',
    swap: '<svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8h14l-3-3M20 16H6l3 3"/></svg>'
  };

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }

  function uid(prefix) {
    return prefix + '-' + Date.now().toString(36) + '-' + Math.floor(Math.random() * 1e4).toString(36);
  }

  function defaultConfig() {
    return {
      version: 1,
      activeId: null,
      useLocalSettings: false,
      useCliLogin: false,
      backend: 'agent',
      providers: [],
      models: []
    };
  }

  function normalize(raw) {
    var c = defaultConfig();
    if (!raw || typeof raw !== 'object') return c;
    c.activeId = typeof raw.activeId === 'string' ? raw.activeId : null;
    c.useLocalSettings = !!raw.useLocalSettings;
    c.useCliLogin = !!raw.useCliLogin;
    c.backend = typeof raw.backend === 'string' ? raw.backend : 'agent';
    c.providers = (Array.isArray(raw.providers) ? raw.providers : []).map(function (p) {
      return {
        id: String(p.id || uid('p')),
        name: String(p.name || '未命名供应商'),
        kind: String(p.kind || 'openai-compatible'),
        group: String(p.group || 'claude-code'),
        baseUrl: String(p.baseUrl || ''),
        model: String(p.model || ''),
        secretName: String(p.secretName || ''),
        keyHint: String(p.keyHint || ''),
        note: String(p.note || ''),
        enabled: p.enabled !== false
      };
    });
    c.models = (Array.isArray(raw.models) ? raw.models : []).map(function (m) {
      return {
        id: String(m.id || uid('m')),
        name: String(m.name || '未命名模型'),
        provider: String(m.provider || 'claude'),
        modelId: String(m.modelId || ''),
        contextWindow: Number(m.contextWindow) || 200000,
        isDefault: !!m.isDefault
      };
    });
    if (c.activeId && !c.providers.some(function (p) { return p.id === c.activeId; })) c.activeId = null;
    return c;
  }

  function save() {
    if (!cfg) return;
    post({ op: 'save-settings', settings: cfg });
  }

  function note(text) {
    var box = $(page === 'models' ? 'models-status' : 'settings-status');
    box.hidden = !text;
    box.textContent = text || '';
  }

  /* ------------------------------ rendering ------------------------------ */

  function renderTabs() {
    Array.prototype.forEach.call(document.querySelectorAll('.seg-tab'), function (b) {
      b.classList.toggle('active', b.dataset.tab === tab);
    });
  }

  function renderSpecials() {
    var a = $('btn-local-settings');
    var b = $('btn-cli-login');
    a.textContent = cfg.useLocalSettings ? '✓ 已启用' : '▶ 授权并启用';
    b.textContent = cfg.useCliLogin ? '✓ 已启用' : '▶ 授权并启用';
    a.classList.toggle('on', cfg.useLocalSettings);
    b.classList.toggle('on', cfg.useCliLogin);
  }

  function providerGlyph(p) {
    if (p.kind === 'cli') return '>_';
    if (p.kind === 'codex') return '◈';
    if (p.kind === 'claude-code') return '✳';
    return '◇';
  }

  function renderProviders() {
    var box = $('provider-list');
    box.innerHTML = '';
    $('provider-empty').hidden = cfg.providers.length > 0;
    cfg.providers.forEach(function (p) {
      var active = cfg.activeId === p.id;
      var card = document.createElement('div');
      card.className = 'provider-card' + (active ? ' active' : '');
      var meta = [];
      if (p.baseUrl) meta.push(esc(p.baseUrl));
      if (p.keyHint) meta.push('<span class="mono">' + esc(p.keyHint) + '</span>');
      if (p.model) meta.push('<span class="mono">' + esc(p.model) + '</span>');
      if (p.note) meta.push(esc(p.note));
      card.innerHTML =
        '<span class="pc-drag">⠿</span>' +
        '<span class="pc-icon">' + providerGlyph(p) + '</span>' +
        '<div class="pc-main">' +
          '<div class="pc-name">' + esc(p.name) +
            (active ? '<span class="in-use">✓ 使用中</span>' : '') + '</div>' +
          '<div class="pc-meta">' + (meta.join('<br>') || esc(GROUPS[p.group] || p.group)) + '</div>' +
        '</div>' +
        '<div class="pc-actions">' +
          (active
            ? '<span class="in-use">✓ 使用中</span>'
            : '<button class="enable-btn" type="button" data-act="enable">▶ 启用</button>') +
          '<button class="icon-btn-sm" type="button" data-act="switch" title="切换">' + ICONS.swap + '</button>' +
          '<button class="icon-btn-sm" type="button" data-act="edit" title="编辑">' + ICONS.edit + '</button>' +
          '<button class="icon-btn-sm danger" type="button" data-act="del" title="删除">' + ICONS.del + '</button>' +
        '</div>';
      card.querySelectorAll('[data-act]').forEach(function (btn) {
        btn.onclick = function () { providerAction(btn.dataset.act, p.id); };
      });
      box.appendChild(card);
    });
  }

  function renderModels() {
    var box = $('model-list');
    box.innerHTML = '';
    if (!cfg.models.length) {
      box.innerHTML = '<div class="provider-empty">还没有自定义模型，点「添加模型」登记一个。</div>';
      return;
    }
    cfg.models.forEach(function (m) {
      var card = document.createElement('div');
      card.className = 'model-card' + (m.isDefault ? ' default' : '');
      card.innerHTML =
        '<span class="pc-icon">◇</span>' +
        '<div class="mc-main">' +
          '<div class="mc-name">' + esc(m.name) + (m.isDefault ? ' <span class="in-use">默认</span>' : '') + '</div>' +
          '<div class="mc-meta">' + esc(m.modelId) + ' · ' + esc(m.provider) + ' · ' + esc(m.contextWindow) + ' tokens</div>' +
        '</div>' +
        '<div class="pc-actions">' +
          (m.isDefault ? '' : '<button class="outline-btn" type="button" data-act="default">设为默认</button>') +
          '<button class="icon-btn-sm" type="button" data-act="edit">' + ICONS.edit + '</button>' +
          '<button class="icon-btn-sm danger" type="button" data-act="del">' + ICONS.del + '</button>' +
        '</div>';
      card.querySelectorAll('[data-act]').forEach(function (btn) {
        btn.onclick = function () { modelAction(btn.dataset.act, m.id); };
      });
      box.appendChild(card);
    });
  }

  function render() {
    if (!cfg) return;
    renderTabs();
    renderSpecials();
    renderProviders();
    renderModels();
  }

  /* ------------------------------ modal ------------------------------ */

  function closeModal() { $('modal').hidden = true; $('modal-card').innerHTML = ''; }

  function showModal(title, body, buttons) {
    var card = $('modal-card');
    card.innerHTML = '<h3 class="modal-title">' + esc(title) + '</h3>' + body +
      '<div class="modal-actions" id="modal-actions"></div>';
    var acts = $('modal-actions');
    buttons.forEach(function (b) {
      var el = document.createElement('button');
      el.className = b.primary ? 'primary-btn' : 'outline-btn';
      el.type = 'button';
      el.textContent = b.label;
      el.onclick = b.onClick;
      acts.appendChild(el);
    });
    $('modal').hidden = false;
  }

  function field(label, id, value, opts) {
    opts = opts || {};
    var ph = opts.placeholder ? ' placeholder="' + esc(opts.placeholder) + '"' : '';
    return '<div class="form-row"><label for="' + id + '">' + esc(label) + '</label>' +
      '<input id="' + id + '" type="' + (opts.type || 'text') + '" value="' + esc(value) + '"' + ph + '></div>';
  }

  function selectField(label, id, value, options) {
    var html = '<div class="form-row"><label for="' + id + '">' + esc(label) + '</label><select id="' + id + '">';
    options.forEach(function (o) {
      html += '<option value="' + esc(o.v) + '"' + (o.v === value ? ' selected' : '') + '>' + esc(o.t) + '</option>';
    });
    return html + '</select></div>';
  }

  function val(id) { var e = $(id); return e ? e.value.trim() : ''; }

  function openProviderModal(p) {
    var editing = !!p;
    var d = p || { id: uid('p'), name: '', kind: tab === 'cli' ? 'cli' : (tab === 'codex' ? 'codex' : 'claude-code'),
      group: tab, baseUrl: '', model: '', secretName: '', keyHint: '', note: '', enabled: true };
    var body =
      field('名称', 'f-name', d.name, { placeholder: '例如：Claude Code / DeepSeek' }) +
      selectField('类型', 'f-kind', d.kind, KINDS) +
      selectField('分类', 'f-group', d.group, [
        { v: 'claude-code', t: 'Claude Code' }, { v: 'codex', t: 'Codex' }, { v: 'cli', t: 'CLI' }
      ]) +
      field('Base URL（可选）', 'f-base', d.baseUrl, { placeholder: 'https://api.example.com' }) +
      field('模型 ID（可选）', 'f-model', d.model, { placeholder: 'claude-sonnet-4-5' }) +
      selectField('API 密钥', 'f-secret', d.secretName, SECRETS) +
      field('密钥提示（仅展示片段，不存明文）', 'f-hint', d.keyHint, { placeholder: 'sk-xxxxxxxx…' }) +
      field('备注', 'f-note', d.note, { placeholder: 'cc-switch' }) +
      '<label class="form-check"><input type="checkbox" id="f-enabled"' + (d.enabled ? ' checked' : '') + '>启用此供应商</label>' +
      '<div class="form-hint">API Key 由 IDE 的系统钥匙串保管（设置 › 插件 › 密钥），这里只记录密钥名称；插件自身从不读回密钥。</div>';
    showModal(editing ? '编辑供应商' : '添加供应商', body, [
      { label: '取消', onClick: closeModal },
      { label: '测试', onClick: function () { post({ op: 'test-provider', id: d.id }); note('已请求测试供应商，结果见状态提示'); } },
      { label: '保存', primary: true, onClick: function () {
        var item = {
          id: d.id, name: val('f-name') || '未命名供应商', kind: val('f-kind'), group: val('f-group'),
          baseUrl: val('f-base'), model: val('f-model'), secretName: val('f-secret'),
          keyHint: val('f-hint'), note: val('f-note'), enabled: $('f-enabled').checked
        };
        if (editing) {
          cfg.providers = cfg.providers.map(function (x) { return x.id === d.id ? item : x; });
        } else {
          cfg.providers.push(item);
        }
        if (cfg.activeId === d.id && !item.enabled) cfg.activeId = null;
        closeModal(); render(); save(); note('已保存供应商：' + item.name);
      } }
    ]);
  }

  function openModelModal(m) {
    var editing = !!m;
    var d = m || { id: uid('m'), name: '', provider: 'claude', modelId: '', contextWindow: 200000, isDefault: false };
    var body =
      field('显示名称', 'f-mname', d.name, { placeholder: 'Claude Sonnet 4.5' }) +
      selectField('供应商', 'f-mprovider', d.provider, [
        { v: 'claude', t: 'Claude' }, { v: 'openai', t: 'OpenAI' }, { v: 'other', t: '其他' }
      ]) +
      field('模型 ID', 'f-mid', d.modelId, { placeholder: 'claude-sonnet-4-5' }) +
      field('上下文窗口（tokens）', 'f-mctx', d.contextWindow, { type: 'number' }) +
      '<label class="form-check"><input type="checkbox" id="f-mdefault"' + (d.isDefault ? ' checked' : '') + '>设为默认模型</label>';
    showModal(editing ? '编辑模型' : '添加模型', body, [
      { label: '取消', onClick: closeModal },
      { label: '保存', primary: true, onClick: function () {
        var item = {
          id: d.id, name: val('f-mname') || '未命名模型', provider: val('f-mprovider'),
          modelId: val('f-mid'), contextWindow: Number(val('f-mctx')) || 200000,
          isDefault: $('f-mdefault').checked
        };
        if (item.isDefault) cfg.models.forEach(function (x) { x.isDefault = false; });
        if (editing) cfg.models = cfg.models.map(function (x) { return x.id === d.id ? item : x; });
        else cfg.models.push(item);
        closeModal(); render(); save(); note('已保存模型：' + item.name);
      } }
    ]);
  }

  function confirmModal(title, text, onYes) {
    showModal(title, '<div class="form-hint" style="font-size:12px;color:var(--fg)">' + esc(text) + '</div>', [
      { label: '取消', onClick: closeModal },
      { label: '确定', primary: true, onClick: function () { closeModal(); onYes(); } }
    ]);
  }

  function openImportModal() {
    var body = '<div class="form-hint">粘贴导出的配置 JSON，或从系统剪贴板读取（需 clipboard 授权）。</div>' +
      '<div class="form-row"><label for="f-import">配置 JSON</label>' +
      '<textarea id="f-import" rows="7" style="width:100%;padding:7px 8px;font-size:11px;border:1px solid var(--border);border-radius:6px;background:var(--input);color:var(--fg);font-family:var(--font-mono)"></textarea></div>';
    showModal('导入配置', body, [
      { label: '取消', onClick: closeModal },
      { label: '从剪贴板读取', onClick: function () { post({ op: 'import-settings' }); closeModal(); } },
      { label: '导入文本', primary: true, onClick: function () {
        var raw = val('f-import');
        var parsed;
        try { parsed = JSON.parse(raw); } catch (e) { note('导入失败：不是合法 JSON'); return; }
        cfg = normalize(parsed.settings || parsed);
        closeModal(); render(); save(); note('已导入 ' + cfg.providers.length + ' 个供应商、' + cfg.models.length + ' 个模型');
      } }
    ]);
  }

  /* ------------------------------ actions ------------------------------ */

  function providerAction(act, id) {
    var p = cfg.providers.filter(function (x) { return x.id === id; })[0];
    if (!p) return;
    if (act === 'edit') { openProviderModal(p); return; }
    if (act === 'del') {
      confirmModal('删除供应商', '确定删除「' + p.name + '」？此操作会立即保存。', function () {
        cfg.providers = cfg.providers.filter(function (x) { return x.id !== id; });
        if (cfg.activeId === id) cfg.activeId = null;
        render(); save(); note('已删除：' + p.name);
      });
      return;
    }
    // enable / switch: make this the one in use
    cfg.activeId = id;
    p.enabled = true;
    render(); save();
    note('已切换到：' + p.name + (p.model ? '（' + p.model + '）' : ''));
  }

  function modelAction(act, id) {
    var m = cfg.models.filter(function (x) { return x.id === id; })[0];
    if (!m) return;
    if (act === 'edit') { openModelModal(m); return; }
    if (act === 'default') {
      cfg.models.forEach(function (x) { x.isDefault = x.id === id; });
      render(); save(); note('默认模型：' + m.name); return;
    }
    if (act === 'del') {
      confirmModal('删除模型', '确定删除「' + m.name + '」？', function () {
        cfg.models = cfg.models.filter(function (x) { return x.id !== id; });
        render(); save(); note('已删除模型：' + m.name);
      });
    }
  }

  function setPage(which) {
    page = which;
    $('settings-main').hidden = which !== 'main';
    $('settings-models').hidden = which !== 'models';
  }

  /* ------------------------------ public API ------------------------------ */

  function open() {
    $('chat-view').hidden = true;
    $('settings-view').hidden = false;
    setPage('main');
    note('');
    post({ op: 'get-settings' });
  }

  function close() {
    $('settings-view').hidden = true;
    $('chat-view').hidden = false;
    closeModal();
  }

  function onMessage(m) {
    switch (m.op) {
      case 'settings':
        cfg = normalize(m.settings);
        render();
        break;
      case 'settings-saved':
        note(m.message || '配置已保存');
        break;
      case 'status':
        if (!m.text) return;
        if ($('settings-view').hidden) return;
        note(m.text);
        break;
      default: break;
    }
  }

  function init(bridge) {
    post = bridge.post;
    cfg = normalize(null);

    document.querySelectorAll('.seg-tab').forEach(function (b) {
      b.onclick = function () { tab = b.dataset.tab; renderTabs(); };
    });
    $('btn-settings-back').onclick = function () { close(); };
    $('btn-native-settings').onclick = function () { post({ op: 'open-settings' }); };
    $('btn-manage-models').onclick = function () { setPage('models'); note(''); };
    $('btn-models-back').onclick = function () { setPage('main'); note(''); };
    $('btn-add-provider').onclick = function () { openProviderModal(null); };
    $('btn-add-model').onclick = function () { openModelModal(null); };
    $('btn-import').onclick = openImportModal;
    $('btn-export').onclick = function () { post({ op: 'export-settings' }); };
    $('btn-local-settings').onclick = function () {
      cfg.useLocalSettings = !cfg.useLocalSettings;
      renderSpecials(); save(); note(cfg.useLocalSettings ? '已启用「使用本地 settings.json」' : '已关闭「使用本地 settings.json」');
      if (cfg.useLocalSettings) post({ op: 'open-permissions' });
    };
    $('btn-cli-login').onclick = function () {
      cfg.useCliLogin = !cfg.useCliLogin;
      renderSpecials(); save(); note(cfg.useCliLogin ? '已启用「使用 CLI 登录信息」' : '已关闭「使用 CLI 登录信息」');
    };
    $('modal').onclick = function (e) { if (e.target === $('modal')) closeModal(); };
    render();
  }

  window.AAGUISettings = {
    init: init,
    open: open,
    close: close,
    isOpen: function () { return !$('settings-view').hidden; },
    onMessage: onMessage,
    config: function () { return cfg; }
  };
})();
