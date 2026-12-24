// ============ File: renderer.js - Shared WebGL2 surface and instanced relation graph layers ============

import { cssToken } from '../shared-styles.js';
import { hashKey } from './model.js';

const TONES = {
  primary: 'accent-1', muted: 'text-3', neutral: 'text-2', success: 'success',
  warning: 'warning', info: 'info', critical: 'danger',
};
const KINDS = new Map([
  ['note', 'data-1'], ['project', 'data-2'], ['tag', 'data-3'],
  ['person', 'data-5'], ['topic', 'accent-3'], ['organization', 'data-4'], ['entity', 'accent-3'],
]);
const COLORS = ['data-1', 'data-2', 'data-3', 'data-4', 'data-5', 'accent-3', 'text-2'];

export function nodeColor(node, colorBy) {
  if (colorBy === 'nodeType') {
    if (Object.hasOwn(TONES, node.tone)) return TONES[node.tone];
    return KINDS.get(node.nodeType) ?? COLORS[hashKey(String(node.nodeType)) % COLORS.length];
  }
  const key = node[colorBy];
  return key == null ? 'text-3' : COLORS[hashKey(String(key)) % COLORS.length];
}

function edgeStyle(edge, rgb) {
  const tone = Object.hasOwn(TONES, edge.tone) ? TONES[edge.tone] : 'text-3';
  const c = rgb[tone];
  const strength = Math.round(Math.max(0, Math.min(1, edge.weight ?? 0.6)) * 127);
  const dashed = edge.dashed || edge.edgeType === 'bridge' || edge.edgeType === 'similarity';
  return c[0] | c[1] << 8 | c[2] << 16 | strength << 24 | (dashed ? 1 << 31 : 0);
}

// Palette resolution happens on theme changes, never during a draw. Canvas
// also resolves modern CSS color functions in customised dashboard themes.
export function readPalette(host) {
  const c = host.ownerDocument.createElement('canvas');
  c.width = c.height = 1;
  const ctx = c.getContext('2d', { willReadFrequently: true });
  const css = {};
  const rgb = {};
  for (const token of ['bg', 'text', 'text-3', 'accent-1', 'accent-2', ...Object.values(TONES), ...COLORS]) {
    css[token] = cssToken('--tf-' + token, '#818cf8', host);
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = css[token];
    ctx.fillRect(0, 0, 1, 1);
    rgb[token] = ctx.getImageData(0, 0, 1, 1).data;
  }
  return { css, rgb };
}

// Two position components per node. The same texel drives both endpoints
// of every incident edge, so a layout tick transfers only O(nodes) bytes.
const VERTEX = `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;
precision highp usampler2D;
uniform sampler2D xy;
uniform usampler2D state;
uniform vec3 camera;
uniform vec2 viewport;
uniform bool focus;
uniform float density;
uniform vec3 accent;
ivec2 cell(uint i) { return ivec2(int(i & 255u), int(i >> 8u)); }
vec2 project(ivec2 uv) { return texelFetch(xy, uv, 0).rg * camera.z + camera.xy; }
vec4 clip(vec2 p) { return vec4(p / viewport * vec2(2., -2.) + vec2(-1., 1.), 0., 1.); }
vec2 corner() { return vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2. - 1.; }
`;

const NODES = VERTEX + `
uniform usampler2D paint;
out vec2 offset;
flat out vec3 color;
flat out float radius;
flat out uint flags;
flat out float opacity;
void main() {
  ivec2 uv = cell(uint(gl_InstanceID));
  uvec4 style = texelFetch(paint, uv, 0);
  flags = texelFetch(state, uv, 0).r;
  radius = max(2., float(style.a) * camera.z);
  bool marked = (flags & 28u) != 0u;
  offset = corner() * (radius + (marked ? 5. : 1.));
  color = vec3(style.rgb) / 255.;
  opacity = focus && (flags & 30u) == 0u ? 0.19 : 1.;
  gl_Position = (flags & 1u) == 0u ? vec4(2., 2., 0., 1.) : clip(project(uv) + offset);
}`;

const CIRCLE = `#version 300 es
precision highp float;
precision highp int;
in vec2 offset;
flat in vec3 color;
flat in float radius;
flat in uint flags;
flat in float opacity;
uniform vec3 textColor;
uniform vec3 background;
uniform float pixel;
out vec4 fragment;
void main() {
  float d = length(offset);
  float alpha = clamp((radius - d) / pixel + 0.5, 0., 1.);
  vec3 body = mix(color, background, smoothstep(radius - 1.5, radius, d) * 0.7);
  if ((flags & 32u) != 0u) body = mix(body, textColor, 1. - smoothstep(0.7, 1.9, d));
  if ((flags & 28u) != 0u) {
    float ring = clamp((1. - abs(d - radius - 2.5)) / pixel + 0.5, 0., 1.);
    body = mix(body, (flags & 4u) != 0u ? textColor : color, ring);
    alpha = max(alpha, ring);
  }
  fragment = vec4(body, 1.) * alpha * opacity;
}`;

const EDGES = VERTEX + `
layout(location=0) in uvec3 endpoints;
layout(location=1) in uint enabled;
flat out vec4 color;
flat out float dashed;
out vec3 line;
void main() {
  ivec2 a = cell(endpoints.x), b = cell(endpoints.y);
  uint fa = texelFetch(state, a, 0).r;
  uint fb = texelFetch(state, b, 0).r;
  vec2 p = project(a), q = project(b);
  vec2 delta = q - p;
  float len = length(delta);
  bool path = enabled == 2u;
  bool lit = path || ((fa & 30u) != 0u && (fb & 30u) != 0u);
  uint meta = endpoints.z;
  float weight = float((meta >> 24u) & 127u) / 127.;
  dashed = float(meta >> 31u);
  float opacity = path ? 1. : lit ? 0.8 : (0.25 + 0.32 * weight) * mix(1., 0.25, density);
  if (!lit) {
    float weak = density * (1. - smoothstep(0.12, 0.4, camera.z));
    opacity *= smoothstep(0., 0.15, 0.15 + weight - weak * 0.55);
    if (focus) opacity *= 0.12;
    vec2 overflow = min(abs(p / viewport - 0.5), abs(q / viewport - 0.5));
    opacity *= 1. - smoothstep(0.52, 0.9, max(overflow.x, overflow.y));
  }
  float width = path ? 1.6 : lit ? 0.95 : 0.33 + weight * 0.38;
  vec2 v = corner();
  vec2 normal = vec2(-delta.y, delta.x) / max(0.001, len);
  float along = (v.x + 1.) * 0.5;
  float across = v.y * (width + 0.65);
  line = vec3(across, along * len, width);
  vec3 rgb = vec3(meta & 255u, (meta >> 8u) & 255u, (meta >> 16u) & 255u) / 255.;
  color = vec4(path ? accent : rgb, opacity);
  gl_Position = enabled == 0u || opacity < 0.003 || len < 0.5
    ? vec4(2., 2., 0., 1.) : clip(mix(p, q, along) + normal * across);
}`;

const STROKE = `#version 300 es
precision highp float;
flat in vec4 color;
flat in float dashed;
in vec3 line;
uniform float pixel;
out vec4 fragment;
void main() {
  float cover = clamp((line.z - abs(line.x)) / pixel + 0.5, 0., 1.);
  if (dashed > 0.5) cover *= clamp((2.5 - abs(mod(line.y, 9.) - 4.5)) / pixel + 0.5, 0., 1.);
  fragment = vec4(color.rgb, 1.) * color.a * cover;
}`;

function program(gl, vertex, fragment) {
  const handle = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(handle, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(handle);
  if (!gl.getProgramParameter(handle, gl.LINK_STATUS)) {
    const message = gl.getAttachedShaders(handle).map(s => gl.getShaderInfoLog(s)).join(' ');
    gl.deleteProgram(handle);
    throw new Error('RelationGraph shader: ' + message);
  }
  const layer = { handle };
  gl.useProgram(handle);
  for (const key of ['viewport', 'camera', 'focus', 'density', 'textColor', 'background', 'accent', 'pixel']) {
    layer[key] = gl.getUniformLocation(handle, key);
  }
  ['xy', 'state', 'paint'].forEach((name, i) => gl.uniform1i(gl.getUniformLocation(handle, name), i));
  return layer;
}

const surfaces = new WeakMap();

// Only one graph owns the live WebGL drawing buffer on a page. An inactive
// split pane keeps a snapshot underneath its labels until its next update.
export function graphSurface(doc) {
  let surface = surfaces.get(doc);
  if (!surface) {
    surface = new GraphSurface(doc);
    surfaces.set(doc, surface);
  }
  return surface;
}

class GraphSurface {
  constructor(doc) {
    this.canvas = doc.createElement('canvas');
    this.canvas.className = 'tf-graph-gl';
    this.canvas.setAttribute('aria-hidden', 'true');
    this.gl = this.canvas.getContext('webgl2', {
      antialias: false, depth: false, stencil: false, preserveDrawingBuffer: true,
    });
    this.clients = new Set();
    if (!this.gl) return;
    this.canvas.addEventListener('webglcontextlost', event => {
      event.preventDefault();
      this._drop();
      for (const notify of this.clients) notify(false);
    });
    this.canvas.addEventListener('webglcontextrestored', () => {
      this._init();
      for (const notify of this.clients) notify(true);
    });
    this._init();
  }

  _init() {
    const gl = this.gl;
    this.lines = program(gl, EDGES, STROKE);
    this.circles = program(gl, NODES, CIRCLE);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  }

  release(overlay) {
    if (this.overlay !== overlay) return;
    this._drop();
    if (!this.gl.isContextLost()) this.gl.clear(this.gl.COLOR_BUFFER_BIT);
    this.canvas.remove();
    this.overlay = null;
  }

  _drop() {
    if (!this.graph) return;
    const gl = this.gl;
    if (!gl.isContextLost()) {
      gl.deleteVertexArray(this.vao);
      for (const buffer of this.buffers) gl.deleteBuffer(buffer);
      for (const texture of this.textures) gl.deleteTexture(texture);
    }
    this.graph = null;
    this.xy = this.flags = this.colors = this.palette = null;
    this.buffers = this.textures = this.vao = null;
    this.state = this.paint = this.mask = null;
  }

  _bind(graph) {
    this._drop();
    this.graph = graph;
    this.positionRevision = 0;
    const gl = this.gl;
    const rows = this.rows = Math.max(1, Math.ceil(graph.nodes.length / 256));
    this.xy = new Float32Array(rows * 256 * 2);
    this.flags = new Uint8Array(rows * 256);
    this.colors = new Uint8Array(rows * 256 * 4);
    this.textures = [gl.RG32F, gl.R8UI, gl.RGBA8UI].map((format, unit) => {
      const texture = gl.createTexture();
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texStorage2D(gl.TEXTURE_2D, 1, format, 256, rows);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      return texture;
    });
    this.vao = gl.createVertexArray();
    gl.bindVertexArray(this.vao);
    this.buffers = [gl.UNSIGNED_INT, gl.UNSIGNED_BYTE].map((type, i) => {
      const buffer = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.enableVertexAttribArray(i);
      gl.vertexAttribIPointer(i, i === 0 ? 3 : 1, type, 0, 0);
      gl.vertexAttribDivisor(i, 1);
      return buffer;
    });
    gl.bindVertexArray(null);
  }

  _paint(graph, palette, colorBy) {
    const gl = this.gl;
    const rgb = palette.rgb;
    for (let i = 0; i < graph.nodes.length; i++) {
      const c = rgb[nodeColor(graph.nodes[i], colorBy)];
      this.colors.set(c, i * 4);
      this.colors[i * 4 + 3] = graph.radii[i];
    }
    gl.activeTexture(gl.TEXTURE2);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 256, this.rows, gl.RGBA_INTEGER, gl.UNSIGNED_BYTE, this.colors);
  }

  _edges(graph, palette) {
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.buffers[0]);
    // Endpoints occupy the first two words. Update only the packed style
    // word for isolated edits, batching large changes into a single upload.
    if (this.palette === palette && graph.dirtyEdges.size <= 64) {
      const style = new Uint32Array(1);
      for (const i of graph.dirtyEdges) {
        style[0] = edgeStyle(graph.edges[i], palette.rgb);
        gl.bufferSubData(gl.ARRAY_BUFFER, 12 * i + 8, style);
      }
      graph.dirtyEdges.clear();
      return;
    }
    const instances = new Uint32Array(3 * graph.edges.length);
    for (let i = 0; i < graph.edges.length; i++) {
      instances[i * 3] = graph.pairs[i * 2];
      instances[i * 3 + 1] = graph.pairs[i * 2 + 1];
      instances[i * 3 + 2] = edgeStyle(graph.edges[i], palette.rgb);
    }
    gl.bufferData(gl.ARRAY_BUFFER, instances, gl.STATIC_DRAW);
    graph.dirtyEdges.clear();
    this.palette = palette;
  }

  draw(overlay, graph, view, size, palette, colorBy, state) {
    const gl = this.gl;
    if (!gl || gl.isContextLost()) return;
    if (this.overlay !== overlay) {
      if (this.overlay?.isConnected && this.graph) {
        const ctx = this.overlay.getContext('2d');
        ctx.save();
        ctx.resetTransform();
        ctx.globalCompositeOperation = 'destination-over';
        ctx.drawImage(this.canvas, 0, 0);
        ctx.restore();
      }
      overlay.before(this.canvas);
      this.overlay = overlay;
    }
    if (this.canvas.width !== overlay.width) this.canvas.width = overlay.width;
    if (this.canvas.height !== overlay.height) this.canvas.height = overlay.height;
    if (this.graph !== graph) this._bind(graph);
    if (this.palette !== palette || this.paint !== colorBy || this.colorRevision !== graph.colorRevision) {
      this._paint(graph, palette, colorBy);
      this.paint = colorBy;
      this.colorRevision = graph.colorRevision;
    }
    if (this.palette !== palette || graph.dirtyEdges.size) this._edges(graph, palette);
    if (graph.positionRevision !== this.positionRevision) {
      this.xy.set(graph.positions);
      gl.activeTexture(gl.TEXTURE0);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 256, this.rows, gl.RG, gl.FLOAT, this.xy);
      this.positionRevision = graph.positionRevision;
    }
    if (this.state !== state.nodes) {
      this.flags.set(state.nodes);
      gl.activeTexture(gl.TEXTURE1);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 256, this.rows, gl.RED_INTEGER, gl.UNSIGNED_BYTE, this.flags);
      this.state = state.nodes;
    }
    if (this.mask !== state.edges) {
      gl.bindBuffer(gl.ARRAY_BUFFER, this.buffers[1]);
      gl.bufferData(gl.ARRAY_BUFFER, state.edges, gl.DYNAMIC_DRAW);
      this.mask = state.edges;
    }
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const density = Math.min(1, graph.edgeCount / 40000);
    for (const layer of [this.lines, this.circles]) {
      const lines = layer === this.lines;
      gl.useProgram(layer.handle);
      gl.uniform2f(layer.viewport, size.w, size.h);
      gl.uniform3f(layer.camera, view.x, view.y, view.k);
      gl.uniform1f(layer.pixel, 1 / size.dpr);
      gl.uniform1i(layer.focus, Number(state.focus));
      gl.uniform1f(layer.density, density);
      const c = palette.rgb;
      setRgb(gl, layer.textColor, c.text);
      setRgb(gl, layer.background, c.bg);
      setRgb(gl, layer.accent, c['accent-2']);
      gl.bindVertexArray(lines ? this.vao : null);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, lines ? graph.edges.length : graph.nodes.length);
    }
  }
}

function setRgb(gl, uniform, c) {
  if (uniform) gl.uniform3f(uniform, c[0] / 255, c[1] / 255, c[2] / 255);
}
