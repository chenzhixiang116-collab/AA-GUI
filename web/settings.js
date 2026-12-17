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
  var AUTH_MODES = [
    { v: '', t: '自动（自定义 Base URL 用 Bearer）' },
    { v: 'x-api-key', t: 'x-api-key' },
    { v: 'bearer', t: 'Authorization: Bearer' }
  ];
  // Claude Code settings.json env keys for model aliases, in display order.
  var MODEL_MAP_FIELDS = [
    { field: 'fable', env: 'ANTHROPIC_DEFAULT_FABLE_MODEL', label: 'Fable 默认模型' },
    { field: 'sonnet', env: 'ANTHROPIC_DEFAULT_SONNET_MODEL', label: 'Sonnet 默认模型' },
    { field: 'opus', env: 'ANTHROPIC_DEFAULT_OPUS_MODEL', label: 'Opus 默认模型' },
    { field: 'haiku', env: 'ANTHROPIC_DEFAULT_HAIKU_MODEL', label: 'Haiku 默认模型' },
    { field: 'reasoning', env: 'ANTHROPIC_REASONING_MODEL', label: '推理模型' }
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

  function normalizeModelMap(mm) {
    var out = { fable: '', sonnet: '', opus: '', haiku: '', reasoning: '' };
    if (!mm || typeof mm !== 'object') return out;
    MODEL_MAP_FIELDS.forEach(function (f) {
      if (typeof mm[f.field] === 'string') out[f.field] = mm[f.field].slice(0, 120);
    });
    return out;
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
        authMode: String(p.authMode || ''),
        modelMap: normalizeModelMap(p.modelMap),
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

  /* --------------------- Claude settings.json support --------------------- */

  function isEnvKey(k) { return /^ANTHROPIC_|^CLAUDE_CODE_/.test(k); }

  /** Returns the env block of a Claude Code settings.json ({"env":{...}}) or a
   * bare env object ({"ANTHROPIC_...":"..."}); null when it is neither. */
  function claudeEnvOf(obj) {
    if (!obj || typeof obj !== 'object' || Array.isArray(obj)) return null;
    if (obj.env && typeof obj.env === 'object' && !Array.isArray(obj.env)) {
      if (Object.keys(obj.env).some(isEnvKey)) return obj.env;
    }
    var keys = Object.keys(obj);
    if (keys.length && keys.every(isEnvKey)) return obj;
    return null;
  }

  function maskKey(token) {
    var t = String(token || '');
    if (!t) return '';
    if (t.length <= 8) return '••••';
    return t.slice(0, 3) + '…' + t.slice(-4);
  }

  function hostOf(url) {
    var m = /^https?:\/\/([^/:]+)/i.exec(String(url || '').trim());
    return m ? m[1] : '';
  }

  /** Map a Claude Code config (object or JSON text) to a provider, custom model
   * entries and a raw token. The token is returned separately so the caller can
   * send it straight to the OS keychain — it is never written into cfg. */
  function parseClaudeConfig(raw) {
    var obj = raw;
    if (typeof raw === 'string') {
      try { obj = JSON.parse(raw); } catch (e) { return null; }
    }
    var env = claudeEnvOf(obj);
    if (!env) return null;
    var str = function (k) { return typeof env[k] === 'string' ? env[k].trim() : ''; };
    var baseUrl = str('ANTHROPIC_BASE_URL').slice(0, 300);
    var modelMap = normalizeModelMap(null);
    MODEL_MAP_FIELDS.forEach(function (f) { modelMap[f.field] = str(f.env).slice(0, 120); });
    var explicitModel = str('ANTHROPIC_MODEL').slice(0, 120);
    var model = explicitModel || modelMap.sonnet || modelMap.opus || modelMap.haiku || modelMap.reasoning || modelMap.fable || '';
    var token = str('ANTHROPIC_AUTH_TOKEN') || str('ANTHROPIC_API_KEY');
    // The textarea we generate shows {{secret:anthropic-key}} instead of the key.
    if (/^\{\{secret:[^}]+\}\}$/.test(token)) token = '';
    var host = hostOf(baseUrl);
    var provider = {
      id: uid('p'),
      name: host ? 'Claude 配置 · ' + host : 'Claude 官方配置',
      kind: 'claude-code',
      group: 'claude-code',
      baseUrl: baseUrl,
      model: model,
      authMode: baseUrl ? 'bearer' : '',
      modelMap: modelMap,
      secretName: token || baseUrl ? 'anthropic-key' : '',
      keyHint: maskKey(token),
      note: 'Claude settings.json',
      enabled: true
    };
    var models = [];
    if (explicitModel) {
      models.push({ id: uid('m'), name: '主模型（ANTHROPIC_MODEL）', provider: 'claude', modelId: explicitModel, contextWindow: 200000, isDefault: true });
    }
    var mainField = explicitModel ? '' : (modelMap.sonnet ? 'sonnet' : (modelMap.opus ? 'opus' : (modelMap.haiku ? 'haiku' : (modelMap.reasoning ? 'reasoning' : (modelMap.fable ? 'fable' : '')))));
    // Put the default mapping first so the deduped entry keeps its label
    // (e.g. Sonnet 默认模型 wins over Fable 默认模型 when both point at the
    // same model ID).
    var ordered = MODEL_MAP_FIELDS.slice().sort(function (a, b) {
      return (a.field === mainField ? 0 : 1) - (b.field === mainField ? 0 : 1);
    });
    ordered.forEach(function (f) {
      var id = modelMap[f.field];
      if (!id) return;
      var isDefault = f.field === mainField;
      var dup = models.filter(function (x) { return x.modelId === id; })[0];
      if (dup) { if (isDefault) dup.isDefault = true; return; }
      models.push({
        id: uid('m'), name: f.label, provider: 'claude', modelId: id,
        contextWindow: 200000, isDefault: isDefault
      });
    });
    return { provider: provider, token: token, models: models };
  }

  /** Render a provider back into the Claude settings.json shape shown in the
   * 「配置 JSON」 box. The token is never echoed: only its placeholder. */
  function claudeConfigOf(p) {
    var env = {};
    env.ANTHROPIC_AUTH_TOKEN = '{{secret:' + (p.secretName || 'anthropic-key') + '}}';
    if (p.baseUrl) env.ANTHROPIC_BASE_URL = p.baseUrl;
    var mm = normalizeModelMap(p.modelMap);
    if (mm.haiku) env.ANTHROPIC_DEFAULT_HAIKU_MODEL = mm.haiku;
    if (mm.sonnet) env.ANTHROPIC_DEFAULT_SONNET_MODEL = mm.sonnet;
    if (mm.opus) env.ANTHROPIC_DEFAULT_OPUS_MODEL = mm.opus;
    if (mm.fable) env.ANTHROPIC_DEFAULT_FABLE_MODEL = mm.fable;
    if (mm.reasoning) env.ANTHROPIC_REASONING_MODEL = mm.reasoning;
    if (p.model && p.model !== mm.sonnet) env.ANTHROPIC_MODEL = p.model;
    env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC = '1';
    return { env: env };
  }

  /** Import parsed JSON: a Claude settings.json becomes a provider + model
   * mappings (and its token goes to the keychain); anything else is treated as
   * an AA GUI export. Returns the detected format. */
  function applyImportParsed(parsed) {
    var claude = parseClaudeConfig(parsed);
    if (claude) {
      var p = claude.provider;
      var existing = cfg.providers.filter(function (x) { return x.baseUrl === p.baseUrl && x.kind === p.kind; })[0];
      if (existing) {
        p.id = existing.id;
        p.name = existing.name;
        if (!p.secretName) { p.secretName = existing.secretName; p.keyHint = existing.keyHint; }
        cfg.providers = cfg.providers.map(function (x) { return x.id === p.id ? p : x; });
      } else {
        cfg.providers.push(p);
      }
      cfg.activeId = p.id;
      claude.models.forEach(function (m) {
        var dup = cfg.models.filter(function (x) { return x.modelId === m.modelId; })[0];
        if (dup) {
          if (m.isDefault) { cfg.models.forEach(function (x) { x.isDefault = false; }); dup.isDefault = true; }
          return;
        }
        if (m.isDefault) cfg.models.forEach(function (x) { x.isDefault = false; });
        cfg.models.push(m);
      });
      if (claude.token) post({ op: 'store-secret', name: p.secretName || 'anthropic-key', value: claude.token });
      render(); save();
      note('已识别 Claude 配置：供应商「' + p.name + '」，' + claude.models.length + ' 个模型映射，已设为当前供应商' +
        (claude.token ? '；API Key 已请求写入系统钥匙串' : '（未包含令牌）'));
      return 'claude';
    }
    cfg = normalize(parsed && parsed.settings ? parsed.settings : parsed);
    render(); save();
    note('已导入 ' + cfg.providers.length + ' 个供应商、' + cfg.models.length + ' 个模型');
    return 'aagui';
  }

  function applyImportText(text) {
    var raw = String(text || '').trim();
    if (!raw) { note('剪贴板里没有文本'); return; }
    var parsed;
    try { parsed = JSON.parse(raw); } catch (e) { note('剪贴板内容不是合法 JSON'); return; }
    applyImportParsed(parsed);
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
      var shownModel = p.model || (p.modelMap && p.modelMap.sonnet) || '';
      if (shownModel) meta.push('<span class="mono">' + esc(shownModel) + '</span>');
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
      group: tab, baseUrl: '', model: '', secretName: '', keyHint: '', note: '', enabled: true,
      authMode: '', modelMap: normalizeModelMap(null) };
    var mm = normalizeModelMap(d.modelMap);
    var pendingToken = '';
    var initialJson = JSON.stringify(claudeConfigOf(d), null, 2);
    var maps = '<div class="form-section-title">模型映射（写入 JSON 的 env）</div><div class="form-grid">' +
      MODEL_MAP_FIELDS.map(function (f) {
        return '<div class="form-row"><label for="f-map-' + f.field + '">' + esc(f.label) + '</label>' +
          '<input id="f-map-' + f.field + '" type="text" value="' + esc(mm[f.field]) +
          '" placeholder="' + esc(f.env) + '"></div>';
      }).join('') + '</div>';
    var body =
      field('名称', 'f-name', d.name, { placeholder: '例如：Claude Code / DeepSeek' }) +
      selectField('类型', 'f-kind', d.kind, KINDS) +
      selectField('分类', 'f-group', d.group, [
        { v: 'claude-code', t: 'Claude Code' }, { v: 'codex', t: 'Codex' }, { v: 'cli', t: 'CLI' }
      ]) +
      field('请求地址（API Base URL，可选）', 'f-base', d.baseUrl, { placeholder: 'https://api.anthropic.com' }) +
      '<div class="form-hint">自定义网关（如内网地址）需在 IDE 原生设置 › AA GUI › General 的「API Base URL」填入同一主机并批准，插件才有权访问该主机。</div>' +
      field('主模型 ID（可选）', 'f-model', d.model, { placeholder: 'claude-sonnet-4-5' }) +
      maps +
      selectField('API 密钥', 'f-secret', d.secretName, SECRETS) +
      field('密钥提示（仅展示片段，不存明文）', 'f-hint', d.keyHint, { placeholder: 'sk-xxxxxxxx…' }) +
      selectField('鉴权方式', 'f-auth', d.authMode || '', AUTH_MODES) +
      field('备注', 'f-note', d.note, { placeholder: 'cc-switch' }) +
      '<label class="form-check"><input type="checkbox" id="f-enabled"' + (d.enabled ? ' checked' : '') + '>启用此供应商</label>' +
      '<div class="form-hint">API Key 由 IDE 的系统钥匙串保管（设置 › 插件 › 密钥），这里只记录密钥名称；插件自身从不读回密钥。</div>' +
      '<details class="json-details" id="f-json-details"><summary>配置 JSON（Claude settings.json）</summary>' +
        '<div class="form-hint">可直接粘贴 Claude Code 的 settings.json：点「从 JSON 应用」把 env 映射到上方字段，' +
        '或直接点「保存」（会优先采用这份 JSON）。令牌只写入系统钥匙串，不会出现在这里或插件存储中。</div>' +
        '<textarea id="f-json" rows="7" class="code-area" spellcheck="false"></textarea>' +
        '<div class="json-actions">' +
          '<button class="outline-btn" type="button" id="f-json-format">格式化</button>' +
          '<button class="outline-btn" type="button" id="f-json-apply">从 JSON 应用</button>' +
          '<span class="form-hint" id="f-json-msg"></span>' +
        '</div>' +
      '</details>';
    showModal(editing ? '编辑供应商' : '添加供应商', body, [
      { label: '取消', onClick: closeModal },
      { label: '测试', onClick: function () { post({ op: 'test-provider', id: d.id }); note('已请求测试供应商，结果见状态提示'); } },
      { label: '保存', primary: true, onClick: function () { saveProviderModal(d, editing, initialJson, pendingTokenSetter()); } }
    ]);
    $('f-json').value = initialJson;
    $('f-json-format').onclick = function () {
      try {
        $('f-json').value = JSON.stringify(JSON.parse($('f-json').value), null, 2);
        $('f-json-msg').textContent = '';
      } catch (e) { $('f-json-msg').textContent = '不是合法 JSON'; }
    };
    $('f-json-apply').onclick = function () {
      var res;
      try { res = parseClaudeConfig(JSON.parse($('f-json').value)); } catch (e) {
        $('f-json-msg').textContent = '不是合法 JSON'; return;
      }
      if (!res) { $('f-json-msg').textContent = '不是 Claude 配置（需要 env.ANTHROPIC_*）'; return; }
      fillFromClaude(res);
      if (res.token) pendingTokenSetter().set(res.token);
      $('f-json-msg').textContent = '已识别：' + res.models.length + ' 个模型映射' +
        (res.token ? '，令牌将在保存时写入钥匙串' : '');
    };
    function pendingTokenSetter() {
      var box = { token: pendingToken, set: function (v) { pendingToken = v; box.token = v; } };
      return box;
    }
    function fillFromClaude(res) {
      var cp = res.provider;
      $('f-base').value = cp.baseUrl;
      $('f-model').value = cp.model;
      MODEL_MAP_FIELDS.forEach(function (f) { $('f-map-' + f.field).value = cp.modelMap[f.field]; });
      $('f-secret').value = cp.secretName || '';
      $('f-auth').value = cp.authMode || '';
      if (res.token) $('f-hint').value = cp.keyHint;
      if (!val('f-name')) $('f-name').value = cp.name;
    }
  }

  function saveProviderModal(d, editing, initialJson, tokenBox) {
    // If the JSON box was edited (or pasted) and not applied yet, use it.
    try {
      var rawJson = $('f-json').value.trim();
      if (rawJson && rawJson !== initialJson.trim()) {
        var res = parseClaudeConfig(JSON.parse(rawJson));
        if (res) {
          var cp = res.provider;
          $('f-base').value = cp.baseUrl;
          $('f-model').value = cp.model;
          MODEL_MAP_FIELDS.forEach(function (f) { $('f-map-' + f.field).value = cp.modelMap[f.field]; });
          $('f-secret').value = cp.secretName || '';
          $('f-auth').value = cp.authMode || '';
          if (res.token) $('f-hint').value = cp.keyHint;
          if (!val('f-name')) $('f-name').value = cp.name;
          if (res.token) tokenBox.set(res.token);
        }
      }
    } catch (e) { /* not JSON: keep the manual fields */ }
    var map = normalizeModelMap(null);
    MODEL_MAP_FIELDS.forEach(function (f) { map[f.field] = val('f-map-' + f.field); });
    var item = {
      id: d.id, name: val('f-name') || '未命名供应商', kind: val('f-kind'), group: val('f-group'),
      baseUrl: val('f-base'), model: val('f-model'), secretName: val('f-secret'),
      authMode: val('f-auth'), modelMap: map,
      keyHint: val('f-hint'), note: val('f-note'), enabled: $('f-enabled').checked
    };
    if (editing) {
      cfg.providers = cfg.providers.map(function (x) { return x.id === d.id ? item : x; });
    } else {
      cfg.providers.push(item);
    }
    if (cfg.activeId === d.id && !item.enabled) cfg.activeId = null;
    if (item.secretName && tokenBox.token) post({ op: 'store-secret', name: item.secretName, value: tokenBox.token });
    closeModal(); render(); save();
    note('已保存供应商：' + item.name + (tokenBox.token ? '；API Key 已请求写入系统钥匙串' : ''));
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
    var body = '<div class="form-hint">支持两种格式：AA GUI 导出的配置 JSON，或直接粘贴 Claude Code 的 settings.json ' +
      '（<code>{"env":{"ANTHROPIC_AUTH_TOKEN":"…","ANTHROPIC_BASE_URL":"…","ANTHROPIC_DEFAULT_SONNET_MODEL":"…"}}</code>）。' +
      '识别到 Claude 配置时会创建/更新供应商、写入模型映射并设为当前供应商；令牌只写入系统钥匙串，不进入插件存储。</div>' +
      '<div class="form-row"><label for="f-import">配置 JSON</label>' +
      '<textarea id="f-import" rows="8" class="code-area" spellcheck="false" placeholder=\'{"env":{"ANTHROPIC_AUTH_TOKEN":"sk-…","ANTHROPIC_BASE_URL":"https://api.example.com","ANTHROPIC_DEFAULT_SONNET_MODEL":"…"}}\'></textarea></div>';
    showModal('导入配置', body, [
      { label: '取消', onClick: closeModal },
      { label: '从剪贴板读取', onClick: function () { post({ op: 'import-settings' }); closeModal(); } },
      { label: '导入文本', primary: true, onClick: function () {
        var raw = $('f-import').value.trim();
        if (!raw) { note('请先粘贴 JSON'); return; }
        var parsed;
        try { parsed = JSON.parse(raw); } catch (e) { note('导入失败：不是合法 JSON'); return; }
        closeModal();
        applyImportParsed(parsed);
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

  function open(which) {
    $('chat-view').hidden = true;
    $('settings-view').hidden = false;
    setPage(which === 'models' ? 'models' : 'main');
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
      case 'clipboard-json':
        if ($('settings-view').hidden) return;
        applyImportText(m.text || '');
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
    $('btn-native-settings').onclick = function () { post({ op: 'open-settings', page: 'general' }); };
    // Host approval for custom gateways (net.http:setting:apiBaseUrl) can only
    // happen in the IDE's own settings, so jump straight to the page that has
    // the API Base URL field, or to the permission list with pending hosts.
    if ($('btn-auth-tip-general')) {
      $('btn-auth-tip-general').onclick = function () { post({ op: 'open-settings', page: 'general' }); };
    }
    if ($('btn-auth-tip-perms')) {
      $('btn-auth-tip-perms').onclick = function () { post({ op: 'open-permissions' }); };
    }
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
    config: function () { return cfg; },
    // Pure helpers exposed for the dev/test page; no side effects.
    parseClaudeConfig: parseClaudeConfig,
    claudeConfigOf: claudeConfigOf
  };
})();
