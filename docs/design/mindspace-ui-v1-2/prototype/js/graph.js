// Interactive force-directed knowledge graph for the MindSpace v0.3 prototype.
// Layout uses a small deterministic velocity-Verlet-style simulation. Node size
// reflects visible connection count only; no synthetic importance score exists.
const SVG_NS = 'http://www.w3.org/2000/svg';
const FOLDER_COLORS = {
  '00-Inbox': '#8d9bb0', '01-Projects': '#78998c', '02-Areas': '#b29b7b',
  '03-Knowledge': '#868db0', '04-Resources': '#b38b8b', '05-Navigation': '#989898', '50-Custom': '#9b8fb3',
};

function hash01(text) {
  let h = 2166136261;
  for (let i = 0; i < text.length; i += 1) { h ^= text.charCodeAt(i); h = Math.imul(h, 16777619); }
  return ((h >>> 0) % 10000) / 10000;
}

function svgEl(tag, attrs = {}) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) if (v != null) el.setAttribute(k, String(v));
  return el;
}

function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
function truncate(text, max = 18) {
  const s = String(text ?? '');
  return s.length > max ? `${s.slice(0, max - 1)}…` : s;
}

export function createGraphController(host, {
  nodes, edges, scope = 'global', focusId = null, selectedId = null,
  filters = { types: new Set(['semantic', 'wikilink', 'source']), nodeTypes: new Set(['note', 'asset']) },
  settings = {}, callbacks = {},
}) {
  const systemReduced = window.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches ?? false;
  const state = {
    scope, focusId, selectedId,
    filters: {
      types: new Set(filters.types ?? ['semantic', 'wikilink', 'source']),
      nodeTypes: new Set(filters.nodeTypes ?? ['note', 'asset']),
    },
    settings: {
      colorByFolder: Boolean(settings.colorByFolder),
      showLabels: settings.showLabels || 'auto',
      charge: Number(settings.charge ?? 420),
      linkDistance: Number(settings.linkDistance ?? 115),
      gravity: Number(settings.gravity ?? 0.02),
      reduceMotion: settings.reduceMotion == null ? systemReduced : Boolean(settings.reduceMotion),
      ...settings,
    },
  };
  if (state.settings.reduceMotion == null) state.settings.reduceMotion = systemReduced;
  const root = document.createElement('div');
  root.className = 'graph-view';
  root.dataset.scope = state.scope;
  host.append(root);

  const top = document.createElement('div');
  top.className = 'graph-toolbar';
  const scopeGroup = document.createElement('div');
  scopeGroup.className = 'segmented graph-scope-switch';
  scopeGroup.setAttribute('role', 'tablist');
  scopeGroup.setAttribute('aria-label', '图谱范围');
  for (const [id, label] of [['global', '全局'], ['local', '局部']]) {
    const button = document.createElement('button');
    button.type = 'button'; button.textContent = label; button.dataset.scope = id;
    button.setAttribute('role', 'tab');
    button.addEventListener('click', () => {
      if (state.scope === id) return;
      state.scope = id;
      callbacks.onScopeChange?.(id);
      rebuild({ fit: true });
    });
    scopeGroup.append(button);
  }
  const searchWrap = document.createElement('label');
  searchWrap.className = 'graph-search';
  searchWrap.innerHTML = '<svg class="icon sm" aria-hidden="true"><use href="#i-search"></use></svg>';
  const searchInput = document.createElement('input');
  searchInput.type = 'search'; searchInput.placeholder = '搜索节点'; searchInput.setAttribute('aria-label', '搜索图谱节点');
  searchWrap.append(searchInput);
  const spacer = document.createElement('div'); spacer.className = 'grow';
  const settingsButton = document.createElement('button');
  settingsButton.type = 'button'; settingsButton.className = 'graph-icon-btn';
  settingsButton.title = '图谱设置'; settingsButton.setAttribute('aria-label', '图谱设置');
  settingsButton.setAttribute('aria-expanded', 'false');
  settingsButton.innerHTML = '<svg class="icon sm" aria-hidden="true"><use href="#i-sliders"></use></svg>';
  top.append(scopeGroup, searchWrap, spacer, settingsButton);
  root.append(top);

  const stage = document.createElement('div');
  stage.className = 'graph-stage';
  const svg = svgEl('svg', { class: 'graph-svg', role: 'application', 'aria-label': '知识图谱画布，使用方向键选择节点' });
  svg.tabIndex = 0;
  const defs = svgEl('defs');
  defs.innerHTML = `<marker id="graph-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="5" markerHeight="5" orient="auto-start-reverse"><path d="M0 0 L8 4 L0 8 z" fill="context-stroke"></path></marker>`;
  const camera = svgEl('g', { class: 'graph-camera' });
  const edgesLayer = svgEl('g', { class: 'graph-edges-layer' });
  const nodesLayer = svgEl('g', { class: 'graph-nodes-layer' });
  camera.append(edgesLayer, nodesLayer);
  svg.append(defs, camera);
  stage.append(svg);

  const tooltip = document.createElement('div');
  tooltip.className = 'graph-tooltip'; tooltip.hidden = true;
  const stats = document.createElement('div');
  stats.className = 'graph-stats';
  const controls = document.createElement('div');
  controls.className = 'graph-controls';
  for (const [action, label, title] of [['zoom-in', '+', '放大'], ['zoom-out', '−', '缩小'], ['fit', '⤢', '适合画布']]) {
    const b = document.createElement('button');
    b.type = 'button'; b.textContent = label; b.title = title; b.setAttribute('aria-label', title);
    b.addEventListener('click', () => {
      if (action === 'fit') fitView();
      else zoomBy(action === 'zoom-in' ? 1.22 : 0.82);
    });
    controls.append(b);
  }
  const empty = document.createElement('div');
  empty.className = 'graph-empty'; empty.hidden = true;
  stage.append(tooltip, stats, controls, empty);
  root.append(stage);

  const settingsPanel = document.createElement('aside');
  settingsPanel.className = 'graph-settings';
  settingsPanel.hidden = true;
  settingsPanel.setAttribute('aria-label', '图谱设置');
  settingsPanel.innerHTML = `
    <div class="graph-settings-head"><b>图谱设置</b><button type="button" class="graph-icon-btn" data-close aria-label="关闭图谱设置"><svg class="icon sm" aria-hidden="true"><use href="#i-x"></use></svg></button></div>
    <section><h4>筛选</h4>
      <label class="graph-check"><input type="checkbox" data-type="semantic"> 语义关系</label>
      <label class="graph-check"><input type="checkbox" data-type="wikilink"> Wikilink</label>
      <label class="graph-check"><input type="checkbox" data-type="source"> 来源</label>
      <label class="graph-check"><input type="checkbox" data-node-type="note"> 笔记</label>
      <label class="graph-check"><input type="checkbox" data-node-type="asset"> 资料</label>
    </section>
    <section><h4>颜色组</h4>
      <label class="graph-check"><input type="checkbox" data-setting="colorByFolder"> 按文件夹着色</label>
      <div class="graph-legend" data-legend></div>
    </section>
    <section><h4>外观</h4>
      <label class="graph-field"><span>节点标签</span><select data-setting="showLabels"><option value="auto">悬停与选中</option><option value="always">全部显示</option><option value="none">不显示</option></select></label>
    </section>
    <section><h4>力学</h4>
      <label class="graph-field"><span>斥力</span><input type="range" min="120" max="720" step="20" data-setting="charge"><output></output></label>
      <label class="graph-field"><span>连线距离</span><input type="range" min="44" max="180" step="4" data-setting="linkDistance"><output></output></label>
      <label class="graph-field"><span>中心引力</span><input type="range" min="0" max="0.12" step="0.005" data-setting="gravity"><output></output></label>
      <label class="graph-check"><input type="checkbox" data-setting="reduceMotion"> 减少动效</label>
    </section>
    <div class="graph-settings-actions">
      <button type="button" class="button secondary small" data-action="reset">重置视图</button>
      <button type="button" class="button secondary small" data-action="relayout">重新布局</button>
    </div>`;
  stage.append(settingsPanel);

  settingsButton.addEventListener('click', () => {
    settingsPanel.hidden = !settingsPanel.hidden;
    settingsButton.setAttribute('aria-expanded', String(!settingsPanel.hidden));
  });
  settingsPanel.querySelector('[data-close]').addEventListener('click', () => {
    settingsPanel.hidden = true; settingsButton.setAttribute('aria-expanded', 'false');
  });

  const legendHost = settingsPanel.querySelector('[data-legend]');
  function renderLegend() {
    legendHost.replaceChildren();
    if (!state.settings.colorByFolder) return;
    const folders = [...new Set(nodes.map(n => n.group).filter(Boolean))].sort();
    for (const folder of folders) {
      const item = document.createElement('span');
      item.className = 'graph-legend-item';
      const dot = document.createElement('i'); dot.style.background = FOLDER_COLORS[folder] || '#999';
      const label = document.createElement('span'); label.textContent = folder;
      item.append(dot, label); legendHost.append(item);
    }
  }

  // Sync controls from state.
  for (const input of settingsPanel.querySelectorAll('[data-type]')) {
    input.checked = state.filters.types.has(input.dataset.type);
    input.addEventListener('change', () => {
      if (input.checked) state.filters.types.add(input.dataset.type); else state.filters.types.delete(input.dataset.type);
      callbacks.onFiltersChange?.({ types: [...state.filters.types], nodeTypes: [...state.filters.nodeTypes] });
      rebuild({ fit: false });
    });
  }
  for (const input of settingsPanel.querySelectorAll('[data-node-type]')) {
    input.checked = state.filters.nodeTypes.has(input.dataset.nodeType);
    input.addEventListener('change', () => {
      if (input.checked) state.filters.nodeTypes.add(input.dataset.nodeType); else state.filters.nodeTypes.delete(input.dataset.nodeType);
      callbacks.onFiltersChange?.({ types: [...state.filters.types], nodeTypes: [...state.filters.nodeTypes] });
      rebuild({ fit: false });
    });
  }
  for (const input of settingsPanel.querySelectorAll('[data-setting]')) {
    const key = input.dataset.setting;
    if (input.type === 'checkbox') input.checked = Boolean(state.settings[key]);
    else input.value = state.settings[key];
    if (input.type === 'range') input.parentElement.querySelector('output').textContent = key === 'gravity' ? Number(state.settings[key]).toFixed(3) : String(state.settings[key]);
    input.addEventListener('input', () => {
      const value = input.type === 'checkbox' ? input.checked : (input.type === 'range' ? Number(input.value) : input.value);
      state.settings[key] = value;
      if (input.type === 'range') input.parentElement.querySelector('output').textContent = key === 'gravity' ? value.toFixed(3) : String(value);
      callbacks.onSettingsChange?.({ ...state.settings });
      if (key === 'colorByFolder' || key === 'showLabels') { renderLegend(); applyPresentation(); }
      else if (key === 'reduceMotion') {
        if (value) settleNow(); else reheat(0.45);
      } else { applyForces(); reheat(0.35); }
    });
  }
  settingsPanel.querySelector('[data-action="reset"]').addEventListener('click', () => {
    cameraState.x = 0; cameraState.y = 0; cameraState.k = 1;
    userInteracted = false;
    applyCamera(); reheat(0.4);
    fitView();
  });
  settingsPanel.querySelector('[data-action="relayout"]').addEventListener('click', () => {
    for (const item of simNodes.values()) { item.vx = 0; item.vy = 0; if (!item.fixed) { item.x = 0; item.y = 0; } }
    userInteracted = false;
    seedPositions(); reheat(1); fitView();
  });
  callbacks.onSettingsChange?.({ ...state.settings });

  // --------------------------------------------------------------- data model
  let visibleNodes = [];
  let visibleEdges = [];
  let nodeById = new Map();
  let simNodes = new Map();
  let positions = new Map();
  let domNodes = new Map();
  let domEdges = new Map();
  let hoveredId = null;
  let searchQuery = '';
  let alpha = 0;
  let running = false;
  let raf = 0;
  let stageSize = { width: 960, height: 600 };
  let hasFitted = false;
  const cameraState = { x: 0, y: 0, k: 1 };
  let dragging = null;
  let panning = null;
  let lastFrameTime = 0;
  let simStartedAt = 0;
  let userInteracted = false;

  function computeVisible() {
    const allowedTypes = state.filters.nodeTypes;
    const allowedEdges = state.filters.types;
    const allNodes = nodes.filter(n => allowedTypes.has(n.type));
    const allNodeIds = new Set(allNodes.map(n => n.id));
    const allEdges = edges.filter(e => allowedEdges.has(e.type) && allNodeIds.has(e.source) && allNodeIds.has(e.target));
    if (state.scope === 'local' && state.focusId && allNodeIds.has(state.focusId)) {
      const ids = new Set([state.focusId]);
      for (const edge of allEdges) {
        if (edge.source === state.focusId) ids.add(edge.target);
        if (edge.target === state.focusId) ids.add(edge.source);
      }
      return { nodes: allNodes.filter(n => ids.has(n.id)), edges: allEdges.filter(e => ids.has(e.source) && ids.has(e.target)) };
    }
    if (state.scope === 'local') return { nodes: [], edges: [] };
    return { nodes: allNodes, edges: allEdges };
  }

  function seedPositions() {
    const groups = [...new Set(visibleNodes.map(n => n.group || 'other'))].sort();
    const groupAngle = new Map(groups.map((g, i) => [g, (Math.PI * 2 * i) / Math.max(1, groups.length)]));
    const center = state.scope === 'local' ? state.focusId : null;
    for (const n of visibleNodes) {
      let pos = positions.get(n.id);
      if (!pos || state.scope === 'local') {
        const angle = groupAngle.get(n.group || 'other') ?? 0;
        const jitter = hash01(`${n.id}:angle`) * Math.PI * 2 * 0.32 - Math.PI * 0.32;
        const radius = n.id === center ? 0 : 130 + hash01(`${n.id}:radius`) * 180;
        pos = { x: Math.cos(angle + jitter) * radius, y: Math.sin(angle + jitter) * radius };
        positions.set(n.id, pos);
      }
      simNodes.set(n.id, { id: n.id, x: pos.x, y: pos.y, vx: 0, vy: 0, r: 7, degree: 0, fixed: n.id === center });
    }
  }

  function applyForces() {
    // Recompute degree-derived radius and link rest lengths.
    const degree = new Map(visibleNodes.map(n => [n.id, 0]));
    for (const e of visibleEdges) {
      if (degree.has(e.source)) degree.set(e.source, degree.get(e.source) + 1);
      if (degree.has(e.target)) degree.set(e.target, degree.get(e.target) + 1);
    }
    for (const n of visibleNodes) {
      const item = simNodes.get(n.id);
      if (!item) continue;
      item.degree = degree.get(n.id) || 0;
      item.r = 5 + Math.min(7.5, Math.sqrt(item.degree) * 1.9);
      item.fixed = state.scope === 'local' && n.id === state.focusId;
    }
  }

  function simulationStep(dt = 1) {
    const list = [...simNodes.values()];
    const charge = state.settings.charge;
    const linkDistance = state.settings.linkDistance;
    const gravity = state.settings.gravity;
    const widthFactor = 1;
    // Repulsion + collision.
    for (let i = 0; i < list.length; i += 1) {
      const a = list[i];
      for (let j = i + 1; j < list.length; j += 1) {
        const b = list[j];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let dist2 = dx * dx + dy * dy;
        if (dist2 < 0.01) { dx = 0.4 + hash01(a.id + b.id) * 0.8; dy = 0.4; dist2 = dx * dx + dy * dy; }
        const dist = Math.sqrt(dist2);
        const repulse = (charge * alpha) / Math.max(dist2, 36);
        const ux = dx / dist;
        const uy = dy / dist;
        if (!a.fixed) { a.vx -= ux * repulse; a.vy -= uy * repulse; }
        if (!b.fixed) { b.vx += ux * repulse; b.vy += uy * repulse; }
        const minDist = a.r + b.r + 16;
        if (dist < minDist) {
          const push = (minDist - dist) * 0.16;
          if (!a.fixed) { a.vx -= ux * push; a.vy -= uy * push; }
          if (!b.fixed) { b.vx += ux * push; b.vy += uy * push; }
        }
      }
    }
    // Springs.
    for (const edge of visibleEdges) {
      const a = simNodes.get(edge.source);
      const b = simNodes.get(edge.target);
      if (!a || !b) continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.max(1, Math.sqrt(dx * dx + dy * dy));
      const desired = linkDistance + (edge.type === 'source' ? 16 : 0) + a.r + b.r;
      const strength = edge.type === 'source' ? 0.035 : edge.type === 'wikilink' ? 0.05 : 0.06;
      const f = (dist - desired) * strength * alpha;
      const ux = dx / dist; const uy = dy / dist;
      if (!a.fixed) { a.vx += ux * f; a.vy += uy * f; }
      if (!b.fixed) { b.vx -= ux * f; b.vy -= uy * f; }
    }
    // Gravity toward origin + integrate.
    for (const item of list) {
      if (item.fixed) { item.x = 0; item.y = 0; item.vx = 0; item.vy = 0; continue; }
      item.vx -= item.x * gravity * alpha * widthFactor;
      item.vy -= item.y * gravity * alpha * widthFactor;
      item.vx *= 0.78; item.vy *= 0.78;
      item.x += item.vx * dt;
      item.y += item.vy * dt;
      positions.set(item.id, { x: item.x, y: item.y });
    }
    alpha *= 0.982;
  }

  function settleNow(iterations = 320) {
    cancelAnimationFrame(raf); running = false;
    withFrameUpdate(() => {
      for (let i = 0; i < iterations; i += 1) simulationStep(1);
    });
    setSettled(true);
    if (!userInteracted) fitView();
  }

  function withFrameUpdate(fn) {
    fn();
    updatePositions();
  }

  function shouldReduceMotion() { return Boolean(state.settings.reduceMotion); }

  function reheat(amount = 0.7) {
    alpha = Math.max(alpha, amount);
    if (shouldReduceMotion()) { settleNow(180); return; }
    if (running) return;
    running = true;
    setSettled(false);
    lastFrameTime = performance.now();
    simStartedAt = lastFrameTime;
    raf = requestAnimationFrame(frame);
  }

  function frame(now) {
    if (!running) return;
    const dt = Math.min(2.2, Math.max(0.6, (now - lastFrameTime) / 16.67));
    lastFrameTime = now;
    simulationStep(dt);
    alpha *= Math.pow(0.972, dt);
    withFrameUpdate(() => {});
    let maxSpeed = 0;
    for (const item of simNodes.values()) maxSpeed = Math.max(maxSpeed, Math.abs(item.vx), Math.abs(item.vy));
    const elapsed = now - simStartedAt;
    if ((alpha < 0.035 && maxSpeed < 0.22) || elapsed > 3000) {
      running = false;
      setSettled(true);
      if (!userInteracted) fitView();
      return;
    }
    raf = requestAnimationFrame(frame);
  }

  function setSettled(value) { root.dataset.settled = String(value); }

  // ------------------------------------------------------------ DOM building
  function rebuild({ fit = false } = {}) {
    cancelAnimationFrame(raf); running = false;
    if (fit) userInteracted = false;
    const visible = computeVisible();
    visibleNodes = visible.nodes;
    visibleEdges = visible.edges;
    nodeById = new Map(visibleNodes.map(n => [n.id, n]));
    if (state.selectedId && !nodeById.has(state.selectedId)) {
      state.selectedId = state.focusId && nodeById.has(state.focusId) ? state.focusId : null;
      callbacks.onSelect?.(state.selectedId ? nodeById.get(state.selectedId) : null);
    }
    simNodes = new Map();
    // Keep positions for surviving ids.
    seedPositions();
    applyForces();
    syncScopeButtons();
    renderGraphDom();
    renderLegend();
    stats.textContent = visibleNodes.length ? `${visibleNodes.length} 个节点 · ${visibleEdges.length} 条连接` : '';
    empty.hidden = Boolean(visibleNodes.length);
    if (!visibleNodes.length) {
      empty.innerHTML = '';
      const p = document.createElement('p');
      p.textContent = state.scope === 'local' ? '当前笔记还没有可显示的局部关系。' : '当前筛选下没有节点。';
      const button = document.createElement('button');
      button.type = 'button'; button.className = 'button secondary small';
      button.textContent = state.scope === 'local' ? '查看全局图谱' : '重置筛选';
      button.addEventListener('click', () => {
        if (state.scope === 'local') { state.scope = 'global'; callbacks.onScopeChange?.('global'); }
        else resetFilters();
        rebuild({ fit: true });
      });
      empty.append(p, button);
    }
    if (fit || !hasFitted) {
      requestAnimationFrame(() => { measureStage(); fitView(); });
    }
    if (shouldReduceMotion()) settleNow(240); else reheat(1);
  }

  function resetFilters() {
    state.filters.types = new Set(['semantic', 'wikilink', 'source']);
    state.filters.nodeTypes = new Set(['note', 'asset']);
    for (const input of settingsPanel.querySelectorAll('[data-type]')) input.checked = true;
    for (const input of settingsPanel.querySelectorAll('[data-node-type]')) input.checked = true;
    callbacks.onFiltersChange?.({ types: [...state.filters.types], nodeTypes: [...state.filters.nodeTypes] });
  }

  function syncScopeButtons() {
    root.dataset.scope = state.scope;
    for (const button of scopeGroup.querySelectorAll('button')) {
      const active = button.dataset.scope === state.scope;
      button.classList.toggle('active', active);
      button.setAttribute('aria-selected', String(active));
    }
  }

  function nodeShape(n, r) {
    if (n.type === 'asset') return svgEl('rect', { x: -r * 0.86, y: -r * 0.86, width: r * 1.72, height: r * 1.72, rx: 4.5, class: 'graph-node-shape' });
    return svgEl('circle', { r, class: 'graph-node-shape' });
  }

  function renderGraphDom() {
    domNodes = new Map(); domEdges = new Map();
    edgesLayer.replaceChildren(); nodesLayer.replaceChildren();
    for (const edge of visibleEdges) {
      const g = svgEl('g', { class: `graph-edge-group graph-edge-${edge.type}` });
      const line = svgEl('line', { class: 'graph-edge', 'marker-end': edge.directed ? 'url(#graph-arrow)' : null });
      const label = svgEl('text', { class: 'graph-edge-label', 'text-anchor': 'middle', dy: -5 });
      label.textContent = edge.label || edge.type;
      g.append(line, label);
      edgesLayer.append(g);
      domEdges.set(edge.id, { edge, g, line, label });
    }
    for (const n of visibleNodes) {
      const sim = simNodes.get(n.id);
      const g = svgEl('g', {
        class: `graph-node graph-node-${n.type}${n.id === state.selectedId ? ' is-selected' : ''}${n.id === state.focusId && state.scope === 'local' ? ' is-focus' : ''}`,
        tabindex: '0', role: 'button',
        'aria-label': `${n.type === 'asset' ? '资料' : '笔记'}：${n.title}${sim?.degree ? `，${sim.degree} 个连接` : ''}`,
      });
      g.dataset.nodeId = n.id;
      if (state.settings.colorByFolder && n.group) g.style.setProperty('--group-color', FOLDER_COLORS[n.group] || '#999');
      const halo = svgEl('circle', { r: 0, class: 'graph-node-halo' });
      const shape = nodeShape(n, sim?.r || 7);
      const label = svgEl('text', { class: 'graph-label', y: (sim?.r || 7) + 15, 'text-anchor': 'middle' });
      label.textContent = truncate(n.title, 22);
      g.append(halo, shape, label);
      g.addEventListener('pointerenter', event => { if (!dragging) { hoveredId = n.id; applyPresentation(); updateTooltipPosition(event); tooltip.hidden = false; } });
      g.addEventListener('pointerleave', () => { if (!dragging && hoveredId === n.id) { hoveredId = null; applyPresentation(); tooltip.hidden = true; } });
      g.addEventListener('pointermove', event => { if (hoveredId === n.id) updateTooltipPosition(event); });
      g.addEventListener('focus', () => { for (const other of domNodes.values()) other.g.tabIndex = other.node.id === n.id ? 0 : -1; });
      g.addEventListener('keydown', event => handleNodeKey(event, n));
      nodesLayer.append(g);
      domNodes.set(n.id, { node: n, g, shape, label, halo });
    }
    applyPresentation();
    updatePositions();
  }

  function updatePositions() {
    for (const [id, entry] of domNodes) {
      const sim = simNodes.get(id);
      if (!sim) continue;
      entry.g.setAttribute('transform', `translate(${sim.x.toFixed(2)} ${sim.y.toFixed(2)})`);
      const shape = entry.shape;
      const r = sim.r;
      if (shape.tagName === 'circle') shape.setAttribute('r', r.toFixed(2));
      else { shape.setAttribute('x', (-r * 0.86).toFixed(2)); shape.setAttribute('y', (-r * 0.86).toFixed(2)); shape.setAttribute('width', (r * 1.72).toFixed(2)); shape.setAttribute('height', (r * 1.72).toFixed(2)); }
      entry.halo.setAttribute('r', (r + 9).toFixed(2));
      entry.label.setAttribute('y', (r + 15).toFixed(2));
    }
    for (const { edge, line, label, g } of domEdges.values()) {
      const a = simNodes.get(edge.source);
      const b = simNodes.get(edge.target);
      if (!a || !b) continue;
      line.setAttribute('x1', a.x.toFixed(2)); line.setAttribute('y1', a.y.toFixed(2));
      line.setAttribute('x2', b.x.toFixed(2)); line.setAttribute('y2', b.y.toFixed(2));
      label.setAttribute('x', ((a.x + b.x) / 2).toFixed(2));
      label.setAttribute('y', ((a.y + b.y) / 2).toFixed(2));
    }
    if (hoveredId) {
      const tip = domNodes.get(hoveredId);
      if (tip) { /* tooltip already positioned from pointer */ }
    }
  }

  function neighborsOf(id) {
    const set = new Set();
    for (const edge of visibleEdges) {
      if (edge.source === id) set.add(edge.target);
      if (edge.target === id) set.add(edge.source);
    }
    return set;
  }

  function applyPresentation() {
    root.classList.toggle('show-edge-labels', state.settings.showLabels === 'always');
    const query = searchQuery.trim().toLowerCase();
    const matches = new Set();
    if (query) {
      for (const n of visibleNodes) {
        if (n.title.toLowerCase().includes(query) || (n.path || '').toLowerCase().includes(query)) matches.add(n.id);
      }
    }
    const hoverNeighbors = hoveredId ? neighborsOf(hoveredId) : new Set();
    const selected = state.selectedId;
    for (const [id, entry] of domNodes) {
      const n = entry.node;
      const isHover = id === hoveredId;
      const isNeighbor = hoverNeighbors.has(id);
      const isSelected = id === selected;
      const isFocus = state.scope === 'local' && id === state.focusId;
      const isMatch = matches.has(id);
      const dimByHover = Boolean(hoveredId) && !isHover && !isNeighbor;
      const dimBySearch = Boolean(query) && !isMatch && !isHover && !isSelected;
      entry.g.classList.toggle('is-hovered', isHover);
      entry.g.classList.toggle('is-neighbor', isNeighbor);
      entry.g.classList.toggle('is-selected', isSelected);
      entry.g.classList.toggle('is-focus', isFocus);
      entry.g.classList.toggle('is-match', isMatch);
      entry.g.classList.toggle('is-dim', dimByHover || dimBySearch);
      entry.g.classList.toggle('is-colored', Boolean(state.settings.colorByFolder && n.group));
      const showLabel = state.settings.showLabels === 'always'
        || (state.settings.showLabels !== 'none' && (isHover || isSelected || isFocus || isMatch));
      entry.g.classList.toggle('is-labeled', showLabel);
      if (isColored(entry.g)) entry.g.style.setProperty('--group-color', FOLDER_COLORS[n.group] || '#999');
    }
    for (const { edge, g } of domEdges.values()) {
      const active = Boolean(hoveredId) && (edge.source === hoveredId || edge.target === hoveredId)
        || (selected && (edge.source === selected || edge.target === selected));
      g.classList.toggle('is-active', active);
      const dim = Boolean(hoveredId) && !(edge.source === hoveredId || edge.target === hoveredId);
      g.classList.toggle('is-dim', dim);
    }
  }
  function isColored(g) { return g.classList.contains('is-colored'); }

  // ------------------------------------------------------------- interaction
  function updateTooltipPosition(event) {
    if (!hoveredId) return;
    const node = nodeById.get(hoveredId);
    const sim = simNodes.get(hoveredId);
    if (!node || !sim) return;
    const rect = stage.getBoundingClientRect();
    const degree = sim.degree;
    const pathText = node.path ? `<span>${escapeHtml(node.path)}</span>` : '';
    tooltip.innerHTML = `<b>${escapeHtml(node.title)}</b><span>${node.type === 'asset' ? '资料' : '笔记'}${degree ? ` · ${degree} 个连接` : ''}</span>${pathText}`;
    const left = clamp(event.clientX - rect.left + 14, 8, rect.width - 230);
    const top = clamp(event.clientY - rect.top + 14, 8, rect.height - 86);
    tooltip.style.left = `${left}px`; tooltip.style.top = `${top}px`;
  }

  function escapeHtml(text) {
    return String(text ?? '').replace(/[&<>"']/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch]));
  }

  function measureStage() {
    const rect = stage.getBoundingClientRect();
    if (rect.width > 10 && rect.height > 10) {
      stageSize = { width: rect.width, height: rect.height };
      svg.setAttribute('viewBox', `0 0 ${rect.width} ${rect.height}`);
    }
  }

  function applyCamera() {
    camera.setAttribute('transform', `translate(${cameraState.x.toFixed(2)} ${cameraState.y.toFixed(2)}) scale(${cameraState.k.toFixed(4)})`);
  }

  function fitView() {
    measureStage();
    if (!visibleNodes.length) { cameraState.x = stageSize.width / 2; cameraState.y = stageSize.height / 2; cameraState.k = 1; applyCamera(); return; }
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const item of simNodes.values()) {
      minX = Math.min(minX, item.x - item.r - 26); maxX = Math.max(maxX, item.x + item.r + 26);
      minY = Math.min(minY, item.y - item.r - 24); maxY = Math.max(maxY, item.y + item.r + 34);
    }
    const pad = 46;
    const bw = Math.max(80, maxX - minX);
    const bh = Math.max(80, maxY - minY);
    const k = clamp(Math.min((stageSize.width - pad * 2) / bw, (stageSize.height - pad * 2) / bh), 0.35, 1.65);
    cameraState.k = k;
    cameraState.x = stageSize.width / 2 - ((minX + maxX) / 2) * k;
    cameraState.y = stageSize.height / 2 - ((minY + maxY) / 2) * k;
    applyCamera();
    hasFitted = true;
  }

  function zoomBy(factor, anchorX = stageSize.width / 2, anchorY = stageSize.height / 2) {
    userInteracted = true;
    const old = cameraState.k;
    const next = clamp(old * factor, 0.25, 4);
    const worldX = (anchorX - cameraState.x) / old;
    const worldY = (anchorY - cameraState.y) / old;
    cameraState.k = next;
    cameraState.x = anchorX - worldX * next;
    cameraState.y = anchorY - worldY * next;
    applyCamera();
  }

  function screenToWorld(clientX, clientY) {
    const rect = svg.getBoundingClientRect();
    const sx = clientX - rect.left;
    const sy = clientY - rect.top;
    return { x: (sx - cameraState.x) / cameraState.k, y: (sy - cameraState.y) / cameraState.k, sx, sy };
  }

  function selectNode(id) {
    state.selectedId = id;
    for (const [nid, entry] of domNodes) {
      entry.g.classList.toggle('is-selected', nid === id);
    }
    applyPresentation();
    callbacks.onSelect?.(id ? nodeById.get(id) : null);
  }

  function openNode(node) {
    if (!node) return;
    callbacks.onOpen?.(node);
  }

  defineInteraction();
  function defineInteraction() {
    svg.addEventListener('wheel', event => {
      if (event.target.closest?.('.graph-settings')) return;
      event.preventDefault();
      const rect = svg.getBoundingClientRect();
      const factor = Math.exp(-event.deltaY * 0.0015);
      userInteracted = true;
      zoomBy(factor, event.clientX - rect.left, event.clientY - rect.top);
    }, { passive: false });

    svg.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      const nodeEl = event.target.closest?.('.graph-node');
      if (nodeEl) {
        const id = nodeEl.dataset.nodeId;
        const sim = simNodes.get(id);
        if (!sim) return;
        event.preventDefault(); event.stopPropagation();
        dragging = { id, startX: event.clientX, startY: event.clientY, moved: false };
        svg.setPointerCapture?.(event.pointerId);
        nodeEl.focus();
        return;
      }
      if (event.target.closest?.('.graph-settings') || event.target.closest?.('.graph-controls')) return;
      panning = { startX: event.clientX, startY: event.clientY, ox: cameraState.x, oy: cameraState.y, moved: false };
      stage.classList.add('is-panning');
      svg.setPointerCapture?.(event.pointerId);
    });

    svg.addEventListener('pointermove', event => {
      if (dragging) {
        const sim = simNodes.get(dragging.id);
        if (!sim) return;
        if (Math.abs(event.clientX - dragging.startX) + Math.abs(event.clientY - dragging.startY) > 3) dragging.moved = true;
        if (!dragging.moved) return;
        userInteracted = true;
        const p = screenToWorld(event.clientX, event.clientY);
        sim.x = p.x; sim.y = p.y; sim.vx = 0; sim.vy = 0;
        positions.set(sim.id, { x: sim.x, y: sim.y });
        updatePositions();
        if (hoveredId) updateTooltipPosition(event);
        return;
      }
      if (panning) {
        const dx = event.clientX - panning.startX;
        const dy = event.clientY - panning.startY;
        if (Math.abs(dx) + Math.abs(dy) > 3) { panning.moved = true; userInteracted = true; }
        cameraState.x = panning.ox + dx;
        cameraState.y = panning.oy + dy;
        applyCamera();
      }
    });

    const endPointer = event => {
      if (dragging) {
        const drag = dragging;
        dragging = null;
        try { svg.releasePointerCapture?.(event.pointerId); } catch { /* already released */ }
        if (drag.moved) {
          reheat(0.22);
        } else {
          const now = performance.now();
          const previous = state.lastClick;
          if (previous && previous.id === drag.id && now - previous.time < 420) {
            state.lastClick = null;
            const node = nodeById.get(drag.id);
            if (node) openNode(node);
          } else {
            state.lastClick = { id: drag.id, time: now };
            selectNode(drag.id);
          }
        }
        return;
      }
      if (panning) {
        const pan = panning; panning = null;
        stage.classList.remove('is-panning');
        try { svg.releasePointerCapture?.(event.pointerId); } catch { /* already released */ }
        if (!pan.moved) {
          selectNode(null);
        }
      }
    };
    svg.addEventListener('pointerup', endPointer);
    svg.addEventListener('pointercancel', endPointer);
    svg.addEventListener('dblclick', event => {
      const nodeEl = event.target.closest?.('.graph-node');
      if (!nodeEl) return;
      const n = nodeById.get(nodeEl.dataset.nodeId);
      if (n) openNode(n);
    });
  }

  function handleNodeKey(event, node) {
    if (event.key === 'Enter') { event.preventDefault(); selectNode(node.id); return; }
    if (event.key === ' ') { event.preventDefault(); openNode(node); return; }
    if (event.key === 'Escape') { event.preventDefault(); selectNode(null); svg.focus(); return; }
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    const current = simNodes.get(node.id);
    if (!current) return;
    const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    const neighborIds = [...neighborsOf(node.id)];
    const candidates = (neighborIds.length ? neighborIds : visibleNodes.map(n => n.id).filter(id => id !== node.id))
      .map(id => ({ id, sim: simNodes.get(id) })).filter(x => x.sim);
    if (!candidates.length) return;
    candidates.sort((a, b) => {
      const score = item => {
        const dx = item.sim.x - current.x; const dy = item.sim.y - current.y;
        const along = dx * dir[0] + dy * dir[1];
        const cross = Math.abs(dx * dir[1] - dy * dir[0]);
        return along > 0 ? cross : 1e6 + cross - along;
      };
      return score(a) - score(b);
    });
    const next = domNodes.get(candidates[0].id);
    if (next) { for (const entry of domNodes.values()) entry.g.tabIndex = entry.node.id === next.node.id ? 0 : -1; next.g.focus(); }
  }

  searchInput.addEventListener('input', () => {
    searchQuery = searchInput.value;
    applyPresentation();
  });
  searchInput.addEventListener('keydown', event => {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    const q = searchQuery.trim().toLowerCase();
    const hit = visibleNodes.find(n => n.title.toLowerCase().includes(q) || (n.path || '').toLowerCase().includes(q));
    if (hit) {
      selectNode(hit.id);
      const target = domNodes.get(hit.id)?.g;
      if (target) { for (const entry of domNodes.values()) entry.g.tabIndex = entry.node.id === hit.id ? 0 : -1; target.focus(); }
    }
  });

  const observer = new ResizeObserver(() => {
    const before = { ...stageSize };
    measureStage();
    if (!hasFitted || (before.width === 0 && stageSize.width > 0)) fitView();
  });
  observer.observe(stage);

  // Initial build.
  if (state.scope === 'local' && !state.focusId) state.focusId = state.selectedId || null;
  rebuild({ fit: true });

  return {
    root,
    get scope() { return state.scope; },
    get settings() { return { ...state.settings }; },
    get filters() { return { types: [...state.filters.types], nodeTypes: [...state.filters.nodeTypes] }; },
    focusNode(id) {
      const entry = domNodes.get(id);
      if (entry) entry.g.focus();
    },
    fitView,
    setData(next) { nodes = next.nodes; edges = next.edges; rebuild({ fit: false }); },
    setScope(scope, focusId) {
      state.scope = scope; if (focusId !== undefined) state.focusId = focusId;
      rebuild({ fit: true });
    },
    setSelected(id) { selectNode(id); },
    destroy() {
      cancelAnimationFrame(raf); running = false; observer.disconnect(); root.remove();
    },
  };
}
