'use strict';
/* DeepSim 小镇 · 录像回放前端（第 1 期：纯静态，无 WebSocket）。
 * 数据：replay/replay_founders_seed20261230.json（见 record_founders.rs）。
 * 帧 payload（base64，小端）：x f32×N，y f32×N，state u8×N，
 * needs u8×4N（0–100），hot bitset ceil(N/8) 字节。
 * kind = 实体 id % 12；物种与性格 P[8] 在 header 的静态数组里。
 * 每帧另有 rooms（房间矩形，tile 坐标）与 build（蓝图/建筑/房间
 * 计数器）；header 有 founders（占位名单 + 真实派生技能）与
 * map_bounds（地图初始取景）。旧 10k 录像无 rooms/build 字段，
 * 前端按缺失处理（不画建筑、不显示建筑行）。
 * 渲染：创始人录像（N≤64）用 Smallville 式像素渲染——Canvas 2D 手绘
 * 草地/道路/树木（装饰，确定性伪随机，非引擎数据）+ 房间剖面室内
 * （家具数量来自录像真实字段）+ 像素小人（真实坐标）+ 状态气泡
 * （只显示引擎状态，不编造对白）；大 N 录像（旧 10k）仍走 WebGL2
 * gl.POINTS 点云，无 WebGL2 时降级为 Canvas 2D fillRect。建筑层是
 * 盖在地图上的透明 2D canvas（#buildings），像素模式下只画房间
 * 标签、引线与小镇边界。模拟 20 TPS，帧每 30 tick，浏览器靠线性
 * 插值画 60 FPS。
 */
const REPLAY_URL = 'replay/replay_founders_seed20261230.json?v=20261230c';
const ROOM_COLORS = {
  1: [127, 176, 105], // 卧室
  2: [77, 163, 255],  // 工坊
  3: [217, 164, 65],  // 厨房
  4: [149, 117, 205], // 图书馆
  5: [233, 150, 122], // 大厅
  6: [217, 164, 65],  // 储藏室
};
const ROOM_NAMES = { 0: '房间', 1: '卧室', 2: '工坊', 3: '厨房', 4: '图书馆', 5: '大厅', 6: '储藏室' };
const STATE_NAMES = ['Idle', 'Walking', 'Working', 'Sleeping', 'Eating', 'Talking', 'Fleeing', 'Fighting'];
const STATE_COLORS = [
  [0.55, 0.60, 0.65], [0.30, 0.64, 1.00], [0.18, 0.80, 0.44], [0.61, 0.35, 0.71],
  [0.95, 0.55, 0.13], [0.13, 0.73, 0.74], [0.91, 0.30, 0.24], [0.55, 0.10, 0.10],
];
const SPECIES_COLORS = [
  [0.91, 0.30, 0.24], [0.20, 0.60, 0.86], [0.18, 0.80, 0.44], [0.95, 0.76, 0.06],
  [0.61, 0.35, 0.71], [0.10, 0.73, 0.61], [0.90, 0.45, 0.13], [0.93, 0.94, 0.95],
];
const NEED_NAMES = ['饥饿', '口渴', '精力', '心情'];

let replay = null, frames = [], N = 0;
let species = null, traitsP = null;
let playing = true, speed = 1, framePos = 0;
let colorMode = 'species';
let selected = -1, followHero = -1;
let view = { cx: 128, cy: 20, scale: 2 };
let lastFrameIdx = -1;

const $ = (id) => document.getElementById(id);
const canvas = $('map');

function b64ToBytes(s) {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function decodeFrame(f) {
  const raw = b64ToBytes(f.data);
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const x = new Float32Array(N), y = new Float32Array(N);
  for (let i = 0; i < N; i++) x[i] = dv.getFloat32(i * 4, true);
  for (let i = 0; i < N; i++) y[i] = dv.getFloat32((N + i) * 4, true);
  const state = new Uint8Array(raw.buffer, raw.byteOffset + 8 * N, N);
  const needs = new Uint8Array(raw.buffer, raw.byteOffset + 9 * N, 4 * N);
  const hot = new Uint8Array(raw.buffer, raw.byteOffset + 13 * N, Math.ceil(N / 8));
  return { tick: f.tick, hash: f.hash, hud: f.hud, events: f.events, tasks: f.tasks,
           rooms: f.rooms || [], build: f.build || null,
           x, y, state: state.slice(), needs: needs.slice(), hot: hot.slice() };
}

async function loadReplay() {
  const res = await fetch(REPLAY_URL);
  if (!res.ok) throw new Error('录像加载失败：HTTP ' + res.status);
  replay = await res.json();
  if (replay.format_version !== 1) throw new Error('录像格式版本不支持：' + replay.format_version);
  N = replay.entities;
  species = b64ToBytes(replay.species.per_slot_b64);
  traitsP = b64ToBytes(replay.traits_p_b64);
  frames = replay.frames.map(decodeFrame);
  pixelMode = N <= 64; // 创始人录像走像素渲染；大 N 录像（旧 10k）仍走点云
  if (pixelMode) buildTrees();
  $('callouts').classList.toggle('hidden', !pixelMode);
  $('btnCallouts').classList.toggle('hidden', !pixelMode);
  $('scrub').max = String(frames.length - 1);
  $('footHash').textContent = '终点哈希 ' + replay.end_hash + '（引擎自算，两次运行一致）';
  fitView();
}

function fitView() {
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (!w || !h) return;
  if (replay && replay.map_bounds) {
    const b = replay.map_bounds;
    view.scale = Math.min(w / (b.x1 - b.x0), h / (b.y1 - b.y0));
    view.cx = (b.x0 + b.x1) / 2; view.cy = (b.y0 + b.y1) / 2;
    return;
  }
  view.scale = Math.min(w / 300, h / 90);
  view.cx = 128; view.cy = 20;
}
function worldToScreen(x, y) {
  return [(x - view.cx) * view.scale + canvas.clientWidth / 2,
          (y - view.cy) * view.scale + canvas.clientHeight / 2];
}

/* ---------- WebGL2 ---------- */
let gl = null, uRes = null, bufPos = null, bufCol = null, bufSize = null;
let posArr = null, colArr = null, sizeArr = null;
function initGL() {
  gl = canvas.getContext('webgl2');
  if (!gl) return false;
  const vs = `#version 300 es
    in vec2 a_pos; in vec3 a_color; in float a_size;
    uniform vec2 u_res;
    out vec3 v_color;
    void main() {
      gl_Position = vec4(a_pos.x / u_res.x * 2.0 - 1.0, 1.0 - a_pos.y / u_res.y * 2.0, 0.0, 1.0);
      gl_PointSize = a_size;
      v_color = a_color;
    }`;
  const fs = `#version 300 es
    precision mediump float;
    in vec3 v_color;
    out vec4 outColor;
    void main() { outColor = vec4(v_color, 1.0); }`;
  const sh = (type, src) => {
    const s = gl.createShader(type);
    gl.shaderSource(s, src); gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error('shader: ' + gl.getShaderInfoLog(s));
    return s;
  };
  const prog = gl.createProgram();
  gl.attachShader(prog, sh(gl.VERTEX_SHADER, vs));
  gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, fs));
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) throw new Error('link: ' + gl.getProgramInfoLog(prog));
  gl.useProgram(prog);
  uRes = gl.getUniformLocation(prog, 'u_res');
  bufPos = gl.createBuffer(); bufCol = gl.createBuffer(); bufSize = gl.createBuffer();
  const bind = (buf, loc, size, arr) => {
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, arr, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, size, gl.FLOAT, false, 0, 0);
  };
  posArr = new Float32Array(N * 2); colArr = new Float32Array(N * 3); sizeArr = new Float32Array(N);
  bind(bufPos, gl.getAttribLocation(prog, 'a_pos'), 2, posArr);
  bind(bufCol, gl.getAttribLocation(prog, 'a_color'), 3, colArr);
  bind(bufSize, gl.getAttribLocation(prog, 'a_size'), 1, sizeArr);
  gl.disable(gl.DEPTH_TEST);
  return true;
}

function entityColor(i, f, alpha) {
  if (colorMode === 'heroes') {
    if (i < 8) return [1.0, 0.83, 0.29];
    return [0.16, 0.18, 0.22];
  }
  if (colorMode === 'needs') {
    const h = f.needs[i * 4] / 100; // 饥饿值越高越饱；越饿越红
    return [1.0 - h * 0.7, 0.25 + h * 0.6, 0.25];
  }
  if (colorMode === 'state') return STATE_COLORS[f.state[i] % 8];
  return SPECIES_COLORS[species[i] % 8];
}

function renderGL(f0, f1, alpha) {
  const w = canvas.clientWidth, h = canvas.clientHeight;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
    canvas.width = w * dpr; canvas.height = h * dpr;
  }
  gl.viewport(0, 0, canvas.width, canvas.height);
  gl.uniform2f(uRes, canvas.width, canvas.height);
  gl.clearColor(0.04, 0.055, 0.075, 1.0);
  gl.clear(gl.COLOR_BUFFER_BIT);
  const agg = N >= 100 && view.scale < 1.2; // 缩得远：画 8×8 区域聚合（只对大 N 录像有意义）
  if (!agg) {
    const dot = Math.max(2, Math.min(7, view.scale * 1.6)) * dpr;
    for (let i = 0; i < N; i++) {
      const x = f0.x[i] + (f1.x[i] - f0.x[i]) * alpha;
      const y = f0.y[i] + (f1.y[i] - f0.y[i]) * alpha;
      const s = worldToScreen(x, y);
      posArr[i * 2] = s[0] * dpr; posArr[i * 2 + 1] = s[1] * dpr;
      const c = entityColor(i, f0, alpha);
      colArr[i * 3] = c[0]; colArr[i * 3 + 1] = c[1]; colArr[i * 3 + 2] = c[2];
      sizeArr[i] = (i === selected || i < 8 && colorMode === 'heroes') ? dot * 2.2 : dot;
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, bufPos);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, posArr);
    gl.bindBuffer(gl.ARRAY_BUFFER, bufCol);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, colArr);
    gl.bindBuffer(gl.ARRAY_BUFFER, bufSize);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, sizeArr);
    gl.drawArrays(gl.POINTS, 0, N);
  } else {
    // 8×8 区域聚合：计数 + 主导物种 + 平均饥饿
    const cells = [];
    for (let cy = 0; cy < 8; cy++) for (let cx = 0; cx < 8; cx++) {
      cells.push({ cx, cy, n: 0, sp: new Array(8).fill(0), hunger: 0 });
    }
    for (let i = 0; i < N; i++) {
      const x = f0.x[i], y = f0.y[i];
      const cx = Math.min(7, Math.floor(x / 32)), cy = Math.min(7, Math.floor(y / 8));
      const c = cells[cy * 8 + cx];
      c.n++; c.sp[species[i] % 8]++; c.hunger += f0.needs[i * 4];
    }
    let m = 0;
    for (const c of cells) {
      if (!c.n) continue;
      const wx = c.cx * 32 + 16, wy = c.cy * 8 + 4;
      const s = worldToScreen(wx, wy);
      posArr[m * 2] = s[0] * dpr; posArr[m * 2 + 1] = s[1] * dpr;
      let dom = 0;
      for (let k = 1; k < 8; k++) if (c.sp[k] > c.sp[dom]) dom = k;
      const col = colorMode === 'needs'
        ? [1.0 - (c.hunger / c.n / 100) * 0.7, 0.25 + (c.hunger / c.n / 100) * 0.6, 0.25]
        : SPECIES_COLORS[dom];
      colArr[m * 3] = col[0]; colArr[m * 3 + 1] = col[1]; colArr[m * 3 + 2] = col[2];
      sizeArr[m] = Math.max(6, Math.min(90, 32 * view.scale * dpr));
      m++;
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, bufPos);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, posArr.subarray(0, m * 2));
    gl.bindBuffer(gl.ARRAY_BUFFER, bufCol);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, colArr.subarray(0, m * 3));
    gl.bindBuffer(gl.ARRAY_BUFFER, bufSize);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, sizeArr.subarray(0, m));
    gl.drawArrays(gl.POINTS, 0, m);
  }
}

/* ---------- Canvas 2D 降级 ---------- */
function render2D(f0, f1, alpha) {
  const ctx = canvas.getContext('2d');
  const w = canvas.clientWidth, h = canvas.clientHeight;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
    canvas.width = w * dpr; canvas.height = h * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#0a0e13';
  ctx.fillRect(0, 0, w, h);
  const dot = Math.max(2, Math.min(6, view.scale * 1.6));
  for (let i = 0; i < N; i++) {
    const x = f0.x[i] + (f1.x[i] - f0.x[i]) * alpha;
    const y = f0.y[i] + (f1.y[i] - f0.y[i]) * alpha;
    const s = worldToScreen(x, y);
    if (s[0] < -4 || s[0] > w + 4 || s[1] < -4 || s[1] > h + 4) continue;
    const c = entityColor(i, f0, alpha);
    ctx.fillStyle = `rgb(${c[0] * 255 | 0},${c[1] * 255 | 0},${c[2] * 255 | 0})`;
    ctx.fillRect(s[0] - dot / 2, s[1] - dot / 2, dot, dot);
  }
}

/* ---------- 建筑层（透明 2D 叠加 canvas，与 WebGL/2D 渲染路径无关） ---------- */
const bCanvas = $('buildings');
function renderBuildings(f) {
  const ctx = bCanvas.getContext('2d');
  const w = canvas.clientWidth, h = canvas.clientHeight;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (bCanvas.width !== w * dpr || bCanvas.height !== h * dpr) {
    bCanvas.width = w * dpr; bCanvas.height = h * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  // 小镇边界：25×25 格 × 2 米 = 0–50 米。
  const c0 = worldToScreen(0, 0), c1 = worldToScreen(50, 50);
  ctx.strokeStyle = 'rgba(160,180,200,0.25)';
  ctx.lineWidth = 1;
  ctx.strokeRect(c0[0], c0[1], c1[0] - c0[0], c1[1] - c0[1]);
  if (!f.rooms || !f.rooms.length) return;
  for (const r of f.rooms) {
    // tile 坐标 → 米：格 x 占 [x*2, x*2+2)；矩形为闭区间包围盒。
    const a = worldToScreen(r.x0 * 2, r.y0 * 2);
    const b = worldToScreen((r.x1 + 1) * 2, (r.y1 + 1) * 2);
    const col = ROOM_COLORS[r.kind] || [140, 150, 160];
    ctx.fillStyle = `rgba(${col[0]},${col[1]},${col[2]},0.30)`;
    ctx.fillRect(a[0], a[1], b[0] - a[0], b[1] - a[1]);
    ctx.strokeStyle = `rgba(${col[0]},${col[1]},${col[2]},0.9)`;
    ctx.strokeRect(a[0], a[1], b[0] - a[0], b[1] - a[1]);
    const label = `${ROOM_NAMES[r.kind] || '房间'} ${r.quality}分${r.resident >= 0 ? ' · 已入住' : ''}`;
    ctx.fillStyle = '#dfe6ee';
    ctx.font = '11px sans-serif';
    ctx.fillText(label, a[0] + 3, a[1] + 13);
  }
}

/* ---------- Smallville 式像素渲染（N≤64 的创始人录像专用） ---------- */
/* 诚实口径：草地/道路/树木是手绘装饰（确定性哈希，非引擎数据）；
 * 房间矩形、家具数量、品质、入住者、小人位置与状态全部来自录像；
 * 本录像中创始人几乎不动——10 人站在 y≈0 一线（±0.2 米抖动），
 * 未编造行走路径；气泡只显示引擎状态中文名，无对白内容。 */
let pixelMode = false;
let showCallouts = true;
let currentCallouts = []; // [{el, tx, ty}] 引线目标（米）
const TILE_M = 2; // 每格 2 米；小镇 25×25 格 = 0–50 米
const STATE_LABELS = ['待机', '行走中', '工作中', '休息中', '进食中', '交谈中', '逃离中', '战斗中'];
const ROOM_TITLES = { 1: '卧室落成', 2: '工坊落成', 6: '储藏室落成' };

function hash2(x, y) {
  let h = (x * 374761393 + y * 668265263) ^ 0x5bf03635;
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}
// 装饰道路（米）：南侧土路（创始人站立的 y≈0 一线）、纵路、东侧横路。
// 只作装饰，不代表引擎数据；道路不穿过任何房间（房间画在上层）。
const ROADS = [
  { x0: -10, y0: -1, x1: 60, y1: 1 },
  { x0: 15, y0: 0, x1: 17, y1: 50 },
  { x0: 15, y0: 27, x1: 50, y1: 29 },
];
function onRoad(x, y, pad) {
  return ROADS.some((r) => x >= r.x0 - pad && x <= r.x1 + pad && y >= r.y0 - pad && y <= r.y1 + pad);
}
let trees = [];
function buildTrees() {
  trees = [];
  const last = frames[frames.length - 1];
  const rooms = last.rooms || [];
  const inRoom = (x, y, pad) => rooms.some((r) =>
    x >= r.x0 * TILE_M - pad && x <= (r.x1 + 1) * TILE_M + pad &&
    y >= r.y0 * TILE_M - pad && y <= (r.y1 + 1) * TILE_M + pad);
  const f0 = frames[0];
  for (let gx = -10; gx <= 60; gx += 2) {
    for (let gy = -10; gy <= 60; gy += 2) {
      if (hash2(gx, gy) >= 0.09 || trees.length >= 80) continue;
      const x = gx + 1, y = gy + 1;
      if (inRoom(x, y, 2) || onRoad(x, y, 1.5)) continue;
      if (f0 && [...Array(N)].some((_, i) => Math.hypot(f0.x[i] - x, f0.y[i] - y) < 2.5)) continue;
      trees.push({ x, y, v: hash2(gx + 7, gy + 3) });
    }
  }
}
function screenToWorld(sx, sy) {
  return [(sx - canvas.clientWidth / 2) / view.scale + view.cx,
          (sy - canvas.clientHeight / 2) / view.scale + view.cy];
}
function roundRectPath(ctx, x, y, w, h, r) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + h, r);
  ctx.arcTo(x + w, y + h, x, y + h, r);
  ctx.arcTo(x, y + h, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.closePath();
}
function roomKey(r) { return r.kind + '-' + r.x0 + '-' + r.y0 + '-' + r.x1 + '-' + r.y1; }
function furnitureSummary(r) {
  const parts = [];
  if (r.beds) parts.push('床 ' + r.beds);
  if (r.workbenches) parts.push('工作台 ' + r.workbenches);
  if (r.shelves) parts.push('货架 ' + r.shelves);
  if (r.torches) parts.push('火把 ' + r.torches);
  if (r.tables) parts.push('桌 ' + r.tables);
  if (r.chairs) parts.push('椅 ' + r.chairs);
  if (r.stoves) parts.push('灶 ' + r.stoves);
  return parts.join(' · ');
}
function founderShortName(i) {
  const fd = (replay.founders || [])[i];
  return fd ? fd.name.slice(1) : ('#' + i);
}

function drawRoomInterior(ctx, r) {
  const a = worldToScreen(r.x0 * TILE_M, r.y0 * TILE_M);
  const b = worldToScreen((r.x1 + 1) * TILE_M, (r.y1 + 1) * TILE_M);
  const x = a[0], y = a[1], rw = b[0] - a[0], rh = b[1] - a[1];
  if (x + rw < 0 || x > canvas.clientWidth || y + rh < 0 || y > canvas.clientHeight) return;
  const col = ROOM_COLORS[r.kind] || [140, 150, 160];
  // 地板：木板
  ctx.fillStyle = '#c89b6a';
  ctx.fillRect(x, y, rw, rh);
  const plankH = Math.max(3, rh / 5);
  for (let py = y + plankH; py < y + rh - 1; py += plankH) {
    ctx.fillStyle = 'rgba(120,84,50,0.35)';
    ctx.fillRect(x, py, rw, 1);
  }
  ctx.fillStyle = `rgba(${col[0]},${col[1]},${col[2]},0.18)`;
  ctx.fillRect(x, y, rw, rh);
  if (rw < 30 || rh < 24) {
    ctx.strokeStyle = '#6b4a2f'; ctx.lineWidth = 2;
    ctx.strokeRect(x, y, rw, rh);
    return;
  }
  const ix = x + 3, iy = y + 3, iw = rw - 6, ih = rh - 6;
  // 床：沿顶墙排布（数量来自录像真实字段）
  const bedW = Math.min(iw * 0.32, 26), bedH = Math.min(ih * 0.52, 30);
  for (let k = 0; k < (r.beds || 0); k++) {
    const bx = ix + k * (bedW + 4), by = iy;
    ctx.fillStyle = '#8d6e63'; ctx.fillRect(bx, by, bedW, bedH);
    ctx.fillStyle = '#f5f0e6'; ctx.fillRect(bx + 2, by + 2, bedW - 4, bedH * 0.42);
    ctx.fillStyle = '#7fb069'; ctx.fillRect(bx + 2, by + 2 + bedH * 0.42, bedW - 4, bedH * 0.58 - 2);
  }
  // 工作台：左下
  for (let k = 0; k < (r.workbenches || 0); k++) {
    const bw = Math.min(iw * 0.42, 34), bh = Math.min(ih * 0.34, 16);
    const bx = ix, by = iy + ih - bh;
    ctx.fillStyle = '#6d4c41'; ctx.fillRect(bx, by, bw, bh);
    ctx.fillStyle = '#a1887f'; ctx.fillRect(bx, by, bw, 4);
    ctx.fillStyle = '#4e342e'; ctx.fillRect(bx + bw - 8, by + 5, 5, 5);
  }
  // 货架：右列
  for (let k = 0; k < (r.shelves || 0); k++) {
    const sw = Math.min(iw * 0.2, 14), sh = Math.min(ih * 0.62, 34);
    const sx = ix + iw - sw, sy = iy + k * (sh + 3);
    if (sy + sh > iy + ih) break;
    ctx.fillStyle = '#6d4c41'; ctx.fillRect(sx, sy, sw, sh);
    ctx.fillStyle = '#8d6e63';
    ctx.fillRect(sx + 1, sy + sh * 0.3, sw - 2, 2);
    ctx.fillRect(sx + 1, sy + sh * 0.65, sw - 2, 2);
    ctx.fillStyle = '#d7ccc8';
    ctx.fillRect(sx + 2, sy + 2, sw - 4, 4);
    ctx.fillRect(sx + 2, sy + sh * 0.32, sw - 4, 4);
  }
  // 火把：顶墙
  for (let k = 0; k < (r.torches || 0); k++) {
    const txp = ix + iw * (0.55 + k * 0.2), typ = iy + 2;
    ctx.fillStyle = '#ffca28';
    ctx.beginPath(); ctx.arc(txp, typ + 3, 3, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = '#ff8f00';
    ctx.beginPath(); ctx.arc(txp, typ + 3, 1.5, 0, Math.PI * 2); ctx.fill();
  }
  // 墙：外框 + 顶墙加厚 + 墙角
  ctx.strokeStyle = '#6b4a2f'; ctx.lineWidth = 2;
  ctx.strokeRect(x + 1, y + 1, rw - 2, rh - 2);
  ctx.fillStyle = '#7a5636';
  ctx.fillRect(x, y, rw, 4);
  ctx.fillStyle = '#4e342e';
  ctx.fillRect(x, y, 4, 4); ctx.fillRect(x + rw - 4, y, 4, 4);
}

function drawFounder(ctx, i, f0, f1, alpha) {
  const x = f0.x[i] + (f1.x[i] - f0.x[i]) * alpha;
  const y = f0.y[i] + (f1.y[i] - f0.y[i]) * alpha;
  const s = worldToScreen(x, y);
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (s[0] < -30 || s[0] > w + 30 || s[1] < -40 || s[1] > h + 30) return;
  const c = entityColor(i, f0, alpha);
  const body = `rgb(${c[0] * 255 | 0},${c[1] * 255 | 0},${c[2] * 255 | 0})`;
  const u = Math.max(6, 0.55 * view.scale); // 小人约 0.55 米宽
  const bob = f0.state[i] === 1 ? (lastFrameIdx % 2 === 0 ? 0 : -1) : 0;
  const cx = s[0], base = s[1] + bob;
  ctx.fillStyle = 'rgba(0,0,0,0.28)';
  ctx.beginPath(); ctx.ellipse(cx, s[1] + u * 0.55, u * 0.45, u * 0.16, 0, 0, Math.PI * 2); ctx.fill();
  ctx.fillStyle = '#3e2723';
  ctx.fillRect(cx - u * 0.28, base + u * 0.28, u * 0.2, u * 0.28);
  ctx.fillRect(cx + u * 0.08, base + u * 0.28, u * 0.2, u * 0.28);
  ctx.fillStyle = body;
  ctx.fillRect(cx - u * 0.32, base - u * 0.28, u * 0.64, u * 0.56);
  ctx.fillStyle = '#f2c79b';
  ctx.fillRect(cx - u * 0.22, base - u * 0.72, u * 0.44, u * 0.44);
  ctx.fillStyle = '#4a3226';
  ctx.fillRect(cx - u * 0.22, base - u * 0.72, u * 0.44, u * 0.16);
  if (i === selected) {
    ctx.strokeStyle = '#ffd479'; ctx.lineWidth = 2;
    ctx.strokeRect(cx - u * 0.45, base - u * 0.85, u * 0.9, u * 1.5);
  }
  // 名字 + 状态气泡（只在够大时画，避免重叠；气泡只显示引擎状态）
  if (view.scale >= 8) {
    ctx.font = 'bold 10px sans-serif';
    ctx.textAlign = 'center';
    const name = founderShortName(i);
    const ny = base - u * 0.95;
    ctx.lineWidth = 3; ctx.strokeStyle = 'rgba(255,255,255,0.85)';
    ctx.strokeText(name, cx, ny);
    ctx.fillStyle = '#1c2733';
    ctx.fillText(name, cx, ny);
    const label = STATE_LABELS[f0.state[i] % 8];
    const bw = ctx.measureText(label).width + 12;
    const bx = cx - bw / 2, by = ny - 20 - (i % 2) * 12;
    ctx.fillStyle = 'rgba(255,253,245,0.95)';
    roundRectPath(ctx, bx, by, bw, 15, 7); ctx.fill();
    ctx.strokeStyle = 'rgba(90,110,130,0.6)'; ctx.lineWidth = 1;
    roundRectPath(ctx, bx, by, bw, 15, 7); ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(cx - 4, by + 15); ctx.lineTo(cx + 4, by + 15); ctx.lineTo(cx, by + 20);
    ctx.closePath(); ctx.fillStyle = 'rgba(255,253,245,0.95)'; ctx.fill();
    ctx.fillStyle = '#33414f';
    ctx.fillText(label, cx, by + 11);
    ctx.textAlign = 'left';
  }
}

function renderPixel(f0, f1, alpha) {
  const ctx = canvas.getContext('2d');
  const w = canvas.clientWidth, h = canvas.clientHeight;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
    canvas.width = w * dpr; canvas.height = h * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.imageSmoothingEnabled = false;
  ctx.fillStyle = '#79c25f';
  ctx.fillRect(0, 0, w, h);
  const tl = screenToWorld(0, 0), br = screenToWorld(w, h);
  const x0 = Math.max(-20, Math.floor(tl[0] / TILE_M)), x1 = Math.min(70, Math.ceil(br[0] / TILE_M));
  const y0 = Math.max(-20, Math.floor(tl[1] / TILE_M)), y1 = Math.min(70, Math.ceil(br[1] / TILE_M));
  const tilePx = TILE_M * view.scale;
  const GRASS = ['#79c25f', '#74bd59', '#7fc866', '#6fb654', '#82cc6b'];
  if (tilePx >= 3) {
    for (let ty = y0; ty <= y1; ty++) for (let tx = x0; tx <= x1; tx++) {
      const s = worldToScreen(tx * TILE_M, ty * TILE_M);
      ctx.fillStyle = GRASS[Math.floor(hash2(tx, ty) * GRASS.length)];
      ctx.fillRect(s[0], s[1], Math.ceil(tilePx) + 1, Math.ceil(tilePx) + 1);
    }
  }
  if (tilePx >= 6) {
    ctx.fillStyle = 'rgba(46,125,50,0.5)';
    for (let ty = y0; ty <= y1; ty++) for (let tx = x0; tx <= x1; tx++) {
      if (hash2(tx * 3 + 1, ty * 3 + 1) < 0.18) {
        const s = worldToScreen(tx * TILE_M + 0.6, ty * TILE_M + 1.2);
        ctx.fillRect(s[0], s[1], 2, 3);
      }
    }
  }
  for (const r of ROADS) {
    const a = worldToScreen(r.x0, r.y0), b = worldToScreen(r.x1, r.y1);
    ctx.fillStyle = '#d3b578';
    ctx.fillRect(a[0], a[1], b[0] - a[0], b[1] - a[1]);
    ctx.fillStyle = '#c4a468';
    ctx.fillRect(a[0], a[1], b[0] - a[0], 2);
    ctx.fillRect(a[0], b[1] - 2, b[0] - a[0], 2);
  }
  for (const t of trees) {
    const s = worldToScreen(t.x, t.y);
    if (s[0] < -20 || s[0] > w + 20 || s[1] < -20 || s[1] > h + 20) continue;
    const sz = Math.max(4, 1.6 * view.scale);
    if (sz < 7) {
      ctx.fillStyle = '#2f7d32';
      ctx.fillRect(s[0] - sz / 2, s[1] - sz / 2, sz, sz);
      continue;
    }
    ctx.fillStyle = '#6d4c41';
    ctx.fillRect(s[0] - 1.5, s[1] + sz * 0.18, 3, sz * 0.32);
    ctx.fillStyle = t.v < 0.5 ? '#2f7d32' : '#388e3c';
    ctx.fillRect(s[0] - sz / 2, s[1] - sz / 2, sz, sz * 0.62);
    ctx.fillStyle = '#43a047';
    ctx.fillRect(s[0] - sz * 0.28, s[1] - sz * 0.42, sz * 0.56, sz * 0.3);
  }
  for (const r of f0.rooms || []) drawRoomInterior(ctx, r);
  for (let i = 0; i < N; i++) drawFounder(ctx, i, f0, f1, alpha);
}

/* 像素模式叠加层：小镇边界 + 房间标签 + 标注引线 */
function renderPixelOverlay(f) {
  const ctx = bCanvas.getContext('2d');
  const w = canvas.clientWidth, h = canvas.clientHeight;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  if (bCanvas.width !== w * dpr || bCanvas.height !== h * dpr) {
    bCanvas.width = w * dpr; bCanvas.height = h * dpr;
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const c0 = worldToScreen(0, 0), c1 = worldToScreen(50, 50);
  ctx.strokeStyle = 'rgba(255,255,255,0.45)';
  ctx.lineWidth = 1.5;
  ctx.setLineDash([6, 4]);
  ctx.strokeRect(c0[0], c0[1], c1[0] - c0[0], c1[1] - c0[1]);
  ctx.setLineDash([]);
  for (const r of f.rooms || []) {
    const a = worldToScreen(r.x0 * TILE_M, r.y0 * TILE_M);
    const label = `${ROOM_NAMES[r.kind] || '房间'} ${r.quality}分${r.resident >= 0 ? ' · 已入住' : ''}`;
    ctx.font = 'bold 11px sans-serif';
    const tw = ctx.measureText(label).width + 8;
    ctx.fillStyle = 'rgba(20,26,34,0.85)';
    ctx.fillRect(a[0] - 2, a[1] - 16, tw, 14);
    ctx.fillStyle = '#ffe9b0';
    ctx.fillText(label, a[0] + 2, a[1] - 5);
  }
  if (showCallouts) {
    const wrap = $('mapWrap').getBoundingClientRect();
    ctx.strokeStyle = 'rgba(255,255,255,0.6)';
    ctx.lineWidth = 1.5;
    for (const co of currentCallouts) {
      if (co.tx == null) continue;
      const rect = co.el.getBoundingClientRect();
      if (!rect.width) continue;
      const cx = rect.left - wrap.left + rect.width / 2;
      const cy = rect.top - wrap.top + rect.height / 2;
      const t = worldToScreen(co.tx, co.ty);
      const dx = t[0] - cx, dy = t[1] - cy;
      let ax = cx, ay = cy;
      if (Math.abs(dx) > Math.abs(dy)) ax = cx + Math.sign(dx) * rect.width / 2;
      else ay = cy + Math.sign(dy) * rect.height / 2;
      ctx.beginPath(); ctx.moveTo(ax, ay); ctx.lineTo(t[0], t[1]); ctx.stroke();
      ctx.fillStyle = 'rgba(255,255,255,0.85)';
      ctx.beginPath(); ctx.arc(t[0], t[1], 3, 0, Math.PI * 2); ctx.fill();
    }
  }
}

/* ---------- 活动标注（Smallville 图外标注框风格） ---------- */
/* 内容只由真实帧数据推导：房间（种类/品质/入住者/家具）、建造计数器、
 * 创始人状态计数。不编造对白、不画不存在的建筑。 */
function updateCallouts(f) {
  const left = $('coLeft'), right = $('coRight'), bottom = $('coBottomLeft');
  if (!pixelMode || !showCallouts) {
    left.innerHTML = ''; right.innerHTML = ''; bottom.innerHTML = '';
    currentCallouts = [];
    return;
  }
  currentCallouts = [];
  let htmlL = '';
  for (const r of f.rooms || []) {
    const fd = r.resident >= 0 ? (replay.founders || [])[r.resident] : null;
    const furn = furnitureSummary(r);
    const body = `${r.quality}分 · ${fd ? '已入住（' + fd.name + '）' : '未入住'}${furn ? ' · ' + furn : ''}`;
    htmlL += `<div class="callout k${r.kind}" data-key="${roomKey(r)}"><h5>${ROOM_TITLES[r.kind] || ROOM_NAMES[r.kind]}</h5><p>${body}</p></div>`;
  }
  left.innerHTML = htmlL;
  const b = f.build;
  right.innerHTML = b
    ? `<div class="callout progress"><h5>建造进度</h5><p>蓝图 ${b.blueprints} · 已完工 ${b.buildings_completed} · 房间 ${b.rooms} · 已翻格 ${b.cells_done}</p></div>`
    : '';
  const counts = {};
  for (let i = 0; i < N; i++) counts[f.state[i]] = (counts[f.state[i]] || 0) + 1;
  const parts = Object.keys(counts).sort().map((k) => `${STATE_LABELS[k]} ${counts[k]} 人`);
  let cx = 0, cy = 0;
  for (let i = 0; i < N; i++) { cx += f.x[i]; cy += f.y[i]; }
  bottom.innerHTML = `<div class="callout activity"><h5>创始人在做什么</h5><p>${parts.join(' · ')}</p></div>`;
  for (const el of left.children) {
    const r = (f.rooms || []).find((x) => roomKey(x) === el.dataset.key);
    if (r) currentCallouts.push({ el, tx: r.x0 + r.x1 + 1, ty: r.y0 + r.y1 + 1 });
  }
  const actEl = bottom.querySelector('.callout');
  if (actEl) currentCallouts.push({ el: actEl, tx: cx / N, ty: cy / N });
}

/* ---------- 主循环 ---------- */
let glOK = false, lastT = 0;
function frameAt(pos) {
  const i = Math.min(frames.length - 1, Math.floor(pos));
  const j = Math.min(frames.length - 1, i + 1);
  const alpha = Math.min(1, pos - i);
  return { f0: frames[i], f1: frames[j], alpha, idx: i };
}
function tick() {
  const now = performance.now();
  const dt = Math.min(0.1, (now - lastT) / 1000 || 0);
  lastT = now;
  if (playing && frames.length) {
    framePos += dt * speed * 4; // 1× = 每秒 4 帧（每帧 30 tick，200 帧约 50 秒播完）
    if (framePos >= frames.length - 1) framePos = 0; // 循环
  }
  const { f0, f1, alpha, idx } = frameAt(framePos);
  if (followHero >= 0) {
    view.cx = f0.x[followHero] + (f1.x[followHero] - f0.x[followHero]) * alpha;
    view.cy = f0.y[followHero] + (f1.y[followHero] - f0.y[followHero]) * alpha;
  }
  if (pixelMode) renderPixel(f0, f1, alpha);
  else if (glOK) renderGL(f0, f1, alpha); else render2D(f0, f1, alpha);
  if (pixelMode) renderPixelOverlay(f0); else renderBuildings(f0);
  if (idx !== lastFrameIdx) { lastFrameIdx = idx; updatePanels(f0, idx); updateCallouts(f0); }
  const tickNow = f0.tick + (f1.tick - f0.tick) * alpha;
  $('clock').textContent = `tick ${tickNow.toFixed(1)} · ${(tickNow / 20).toFixed(2)} s`;
  $('frameLabel').textContent = `帧 ${idx + 1}/${frames.length}`;
  if (playing) $('scrub').value = String(idx);
  requestAnimationFrame(tick);
}

/* ---------- 面板 ---------- */
function row(k, v) { return `<div class="row"><span>${k}</span><b>${v}</b></div>`; }
function updatePanels(f, idx) {
  const h = f.hud;
  $('hudPop').textContent = `人口 ${h.hot + h.cold}（热 ${h.hot} / 冷 ${h.cold}）`;
  $('hudTick').textContent = `tick ${f.tick} · hash ${f.hash.slice(0, 10)}…`;
  $('hudMode').textContent = '着色：' + { species: '物种', needs: '饥饿', state: '状态', heroes: '英雄' }[colorMode];
  $('popStats').innerHTML =
    row('热 / 冷', `${h.hot} / ${h.cold}`) +
    row('可见 / 剔除 / 溢出', `${h.visible} / ${h.culled} / ${h.overflow_dropped}`) +
    row('可见热 / 冷', `${h.visible_hot} / ${h.visible_cold}`) +
    row('脏实体', h.dirty) +
    row('LOD 三档', `[${h.lod.join(', ')}]`) +
    row('Draw 主/总', `${h.main_draws} / ${h.total_draws}`) +
    row('write_calls', h.write_calls) +
    row('抽取耗时', `${h.extract_us} µs`) +
    row('tick 墙钟', `${h.wall_us} µs（录制机）`) +
    (f.build
      ? row('蓝图 / 已完工建筑', `${f.build.blueprints} / ${f.build.buildings_completed}`) +
        row('房间数', f.build.rooms) +
        row('已翻格', f.build.cells_done) +
        row('坍塌 / 脱队', `${f.build.collapses} / ${f.build.desertions}`)
      : '');
  drawPerf();
  // 需求直方图
  const names = ['饥饿', '口渴', '精力', '心情'];
  let html = '';
  for (let k = 0; k < 4; k++) {
    let sum = 0; const buckets = new Array(10).fill(0);
    for (let i = 0; i < N; i++) {
      const v = f.needs[i * 4 + k]; sum += v;
      buckets[Math.min(9, Math.floor(v / 10))]++;
    }
    const mean = (sum / N).toFixed(1);
    const peak = buckets.indexOf(Math.max(...buckets));
    html += `<div class="bar-row"><label>${names[k]}</label><div class="bar"><i style="width:${mean}%"></i></div><span>均值 ${mean} · 众数 ${peak * 10}–${peak * 10 + 9}</span></div>`;
  }
  $('needsBars').innerHTML = html;
  // 创始人（占位名单 + 真实派生技能）；槽位 0–7 同时是引擎英雄槽。
  const foundersHtml = (replay.founders || []).map((fd) => {
    const e = fd.slot;
    const st = STATE_NAMES[f.state[e] % 8];
    const nd = [0, 1, 2, 3].map((k) => f.needs[e * 4 + k]).join(' / ');
    return `<div class="hero-card"><b>${fd.name}</b> · ${fd.profession} · ${fd.family} · 槽位 ${e}<br>` +
      `位置 (${f.x[e].toFixed(1)}, ${f.y[e].toFixed(1)}) · 状态 ${st}<br>` +
      `需求 饥/渴/精/心 ${nd}<br>擅长 ${fd.skills_top.map((s) => s.skill + ' ' + s.level).join(' · ')} · 热情 ${fd.passions.join('、')}</div>`;
  }).join('');
  const heroesHtml = replay.heroes.map((hero) => {
    const e = hero.entity;
    const st = STATE_NAMES[f.state[e] % 8];
    const nd = [0, 1, 2, 3].map((k) => f.needs[e * 4 + k]).join(' / ');
    return `<div class="hero-card"><b>英雄 #${hero.slot}</b> · 实体 ${e} · 年龄 ${hero.age} 岁 · 序号 ${hero.seq}<br>` +
      `位置 (${f.x[e].toFixed(1)}, ${f.y[e].toFixed(1)}) · 状态 ${st}<br>` +
      `需求 饥/渴/精/心 ${nd}<br>血统掩码 0x${hero.lineage_mask.toString(16)} · F_life 年数 ${hero.f_life_years}</div>`;
  }).join('');
  $('heroList').innerHTML = foundersHtml +
    (foundersHtml ? '<h4>引擎英雄槽（与创始人槽位 0–7 为同一批实体）</h4>' : '') + heroesHtml;
  // 遗传
  const sp = replay.species;
  $('genStats').innerHTML =
    row('物种数（合并后）', sp.merged_count) +
    row('各物种数量', JSON.stringify(sp.counts.filter((c) => c > 0))) +
    row('主导物种占比', (sp.dominant_share * 100).toFixed(1) + '%') +
    row('F_year 六分量', '无（须年结）') +
    row('Qst', '无（须年结；第 0 年报告值 0.0 = 尚无去年值）') +
    row('新颖度饱和度', '无（须年结）');
  // 事件
  const evs = [];
  for (let k = 0; k <= idx; k++) {
    for (const e of frames[k].events) evs.push({ tick: frames[k].tick, id: e });
    for (const t of frames[k].tasks) evs.push({ tick: frames[k].tick, id: t + '（任务完成）' });
  }
  $('eventLog').innerHTML = evs.length
    ? evs.slice(-60).map((e) => `<div class="ev"><span class="t">tick ${e.tick}</span>${e.id}</div>`).join('')
    : '<div class="ev">本帧之前无事件。</div>';
  $('determinism').innerHTML =
    row('种子', replay.seed) +
    row('帧哈希（当前）', f.hash) +
    row('终点哈希', replay.end_hash) +
    row('tick 均值/p95', `${replay.timing_record_machine.tick_mean_us} / ${replay.timing_record_machine.tick_p95_us} µs（录制机，非验收数）`) +
    row('commit', replay.commit);
}
function drawPerf() {
  const c = $('perfChart'), ctx = c.getContext('2d');
  const w = c.width, h = c.height;
  ctx.fillStyle = '#0d1218'; ctx.fillRect(0, 0, w, h);
  const vals = frames.map((f) => f.hud.wall_us);
  const max = Math.max(...vals, 1);
  ctx.fillStyle = '#4da3ff';
  vals.forEach((v, i) => {
    const bh = Math.max(1, (v / max) * (h - 8));
    ctx.fillRect((i / vals.length) * w, h - bh, Math.max(1, w / vals.length - 1), bh);
  });
}

/* ---------- 点选与跟随 ---------- */
function pick(sx, sy) {
  const rect = canvas.getBoundingClientRect();
  const px = sx - rect.left, py = sy - rect.top;
  const { f0, f1, alpha } = frameAt(framePos);
  let best = -1, bestD = 14;
  for (let i = 0; i < N; i++) {
    const x = f0.x[i] + (f1.x[i] - f0.x[i]) * alpha;
    const y = f0.y[i] + (f1.y[i] - f0.y[i]) * alpha;
    const s = worldToScreen(x, y);
    const d = Math.hypot(s[0] - px, s[1] - py);
    if (d < bestD) { bestD = d; best = i; }
  }
  return best;
}
function showDetail(id) {
  selected = id;
  const { f0 } = frameAt(framePos);
  if (id < 0) { $('detail').classList.add('hidden'); return; }
  const pNames = ['好奇', '勤奋', '外向', '共情', '贪婪', '勇敢', '野心', '谨慎'];
  const top = [0, 1, 2, 3, 4, 5, 6, 7]
    .map((k) => [pNames[k], traitsP[id * 8 + k]])
    .sort((a, b) => b[1] - a[1]).slice(0, 3)
    .map(([n, v]) => `${n} ${v}`).join(' · ');
  $('detailTitle').textContent = `实体 #${id}${id < 8 ? '（英雄槽 ' + id + '）' : ''}`;
  $('detailBody').innerHTML =
    row('位置', `(${f0.x[id].toFixed(2)}, ${f0.y[id].toFixed(2)})`) +
    row('状态', STATE_NAMES[f0.state[id] % 8]) +
    row('种类', 'kind ' + (id % 12)) +
    row('物种', '物种 ' + species[id]) +
    row('热/冷', ((f0.hot[id >> 3] >> (id & 7)) & 1) ? '热' : '冷') +
    row('需求 饥/渴/精/心', [0, 1, 2, 3].map((k) => f0.needs[id * 4 + k]).join(' / ')) +
    row('性格前三', top);
  $('detail').classList.remove('hidden');
}

/* ---------- 输入 ---------- */
function initInput() {
  $('btnPlay').onclick = () => {
    playing = !playing;
    $('btnPlay').textContent = playing ? '⏸' : '▶';
  };
  $('selSpeed').onchange = (e) => { speed = Number(e.target.value); };
  $('selColor').onchange = (e) => { colorMode = e.target.value; };
  $('scrub').oninput = (e) => {
    playing = false; $('btnPlay').textContent = '▶';
    framePos = Number(e.target.value);
  };
  $('btnZoomIn').onclick = () => { view.scale = Math.min(40, view.scale * 1.4); };
  $('btnZoomOut').onclick = () => { view.scale = Math.max(0.3, view.scale / 1.4); };
  $('btnResetView').onclick = () => { followHero = -1; fitView(); };
  $('btnCallouts').onclick = () => {
    showCallouts = !showCallouts;
    $('btnCallouts').classList.toggle('on', showCallouts);
    const { f0 } = frameAt(framePos);
    updateCallouts(f0);
  };
  $('btnCloseDetail').onclick = () => { selected = -1; $('detail').classList.add('hidden'); };
  $('btnFollow').onclick = () => {
    if (selected >= 0 && selected < 8) { followHero = selected; $('detail').classList.add('hidden'); }
    else alert('只有英雄槽 0–7 的实体可以跟随。');
  };
  document.querySelectorAll('#tabs button').forEach((b) => {
    b.onclick = () => {
      document.querySelectorAll('#tabs button').forEach((x) => x.classList.remove('active'));
      document.querySelectorAll('.tabpage').forEach((x) => x.classList.remove('active'));
      b.classList.add('active');
      $('tab-' + b.dataset.tab).classList.add('active');
    };
  });
  // 平移（单指/鼠标）+ 双指缩放
  const pointers = new Map();
  let pinchD = 0;
  canvas.addEventListener('pointerdown', (e) => {
    canvas.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      pinchD = Math.hypot(a.x - b.x, a.y - b.y);
    }
  });
  canvas.addEventListener('pointermove', (e) => {
    if (!pointers.has(e.pointerId)) return;
    const prev = pointers.get(e.pointerId);
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 1) {
      view.cx -= (e.clientX - prev.x) / view.scale;
      view.cy -= (e.clientY - prev.y) / view.scale;
      followHero = -1;
    } else if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      const d = Math.hypot(a.x - b.x, a.y - b.y);
      if (pinchD > 0) view.scale = Math.max(0.3, Math.min(40, view.scale * d / pinchD));
      pinchD = d;
    }
  });
  const up = (e) => { pointers.delete(e.pointerId); pinchD = 0; };
  canvas.addEventListener('pointerup', up);
  canvas.addEventListener('pointercancel', up);
  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    view.scale = Math.max(0.3, Math.min(40, view.scale * (e.deltaY < 0 ? 1.15 : 1 / 1.15)));
  }, { passive: false });
  let downAt = null;
  canvas.addEventListener('pointerdown', (e) => { downAt = { x: e.clientX, y: e.clientY, t: performance.now() }; });
  canvas.addEventListener('pointerup', (e) => {
    if (!downAt) return;
    const moved = Math.hypot(e.clientX - downAt.x, e.clientY - downAt.y);
    if (moved < 6 && performance.now() - downAt.t < 400) showDetail(pick(e.clientX, e.clientY));
    downAt = null;
  });
  window.addEventListener('resize', fitView);
}

/* ---------- 启动 ---------- */
(async () => {
  try {
    await loadReplay();
    // 一个 canvas 只能有一种 context：像素模式用 #map 的 2D context，
    // 若先调 initGL 抢占了 WebGL2，renderPixel 的 getContext('2d')
    // 会返回 null，首帧抛错、播放冻结（2026-12-30 三浏览器复现：
    // 帧 0/200、黑画布、播放键无反应）。故像素模式跳过 initGL；
    // 大 N 录像仍走 WebGL2。
    glOK = pixelMode ? false : initGL();
    if (!glOK) console.warn('WebGL2 不可用，降级为 Canvas 2D');
    initInput();
    $('loading').remove();
    lastT = performance.now();
    requestAnimationFrame(tick);
  } catch (err) {
    $('loading').remove();
    const box = $('errBox');
    box.textContent = '加载失败：' + err.message;
    box.classList.remove('hidden');
    console.error(err);
  }
})();
