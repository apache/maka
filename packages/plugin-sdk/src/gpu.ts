/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

const GPU_B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

function encodeBytesBase64(bytes: Uint8Array): string {
  let out = '';
  const len = bytes.length;
  for (let i = 0; i < len; i += 3) {
    const a = bytes[i];
    const b = i + 1 < len ? bytes[i + 1] : 0;
    const c = i + 2 < len ? bytes[i + 2] : 0;
    const triple = (a << 16) | (b << 8) | c;
    out += GPU_B64[(triple >> 18) & 0x3f];
    out += GPU_B64[(triple >> 12) & 0x3f];
    out += i + 1 < len ? GPU_B64[(triple >> 6) & 0x3f] : '=';
    out += i + 2 < len ? GPU_B64[triple & 0x3f] : '=';
  }
  return out;
}

export type GpuBufferUsage =
  | 'vertex'
  | 'index'
  | 'uniform'
  | 'storage'
  | 'copySrc'
  | 'copyDst'
  | 'mapRead'
  | 'mapWrite'
  | 'indirect';

export type GpuTextureUsage =
  | 'textureBinding'
  | 'storageBinding'
  | 'renderAttachment'
  | 'copySrc'
  | 'copyDst';

export type GpuTextureFormat =
  | 'rgba8unorm'
  | 'rgba8unorm-srgb'
  | 'bgra8unorm'
  | 'bgra8unorm-srgb'
  | 'depth32float'
  | 'r8unorm'
  | 'rgba16float'
  | 'rgba32float';

export type GpuVertexFormat =
  | 'float32'
  | 'float32x2'
  | 'float32x3'
  | 'float32x4'
  | 'uint32'
  | 'uint32x2'
  | 'uint32x3'
  | 'uint32x4'
  | 'sint32'
  | 'unorm8x4';

export type GpuTopology =
  | 'triangle-list'
  | 'triangle-strip'
  | 'line-list'
  | 'line-strip'
  | 'point-list';

export type GpuCompareFunction =
  | 'never'
  | 'less'
  | 'equal'
  | 'less-equal'
  | 'greater'
  | 'not-equal'
  | 'greater-equal'
  | 'always';

export interface GpuVertexAttribute {
  format: GpuVertexFormat;
  offset: number;
  shaderLocation: number;
}

export interface GpuVertexBufferLayout {
  arrayStride: number;
  stepMode?: 'vertex' | 'instance';
  attributes: GpuVertexAttribute[];
}

export interface GpuRenderPipelineDescriptor {
  id?: string;
  vertexShader: string;
  vertexEntry?: string;
  fragmentShader?: string;
  fragmentEntry?: string;
  vertexBuffers?: GpuVertexBufferLayout[];
  topology?: GpuTopology;
  cullMode?: 'none' | 'front' | 'back';
  frontFace?: 'ccw' | 'cw';
  depthTest?: boolean;
  depthWrite?: boolean;
  depthCompare?: GpuCompareFunction;
  blend?: 'alpha' | 'additive' | 'none';
  targetFormat?: GpuTextureFormat;
}

export interface GpuBindGroupEntry {
  binding: number;
  buffer?: string;
  offset?: number;
  size?: number;
  texture?: string;
  sampler?: string;
}

export interface GpuBindGroupDescriptor {
  id?: string;
  pipeline: string;
  pipelineKind?: 'render' | 'compute';
  groupIndex?: number;
  entries: GpuBindGroupEntry[];
}

export type GpuComputeOp =
  | { op: 'setPipeline'; id: string }
  | { op: 'setBindGroup'; index: number; id: string }
  | { op: 'dispatch'; x: number; y?: number; z?: number };

export type GpuRenderOp =
  | { op: 'setPipeline'; id: string }
  | { op: 'setBindGroup'; index: number; id: string }
  | { op: 'setVertexBuffer'; slot: number; id: string; offset?: number; size?: number }
  | {
      op: 'setIndexBuffer';
      id: string;
      format?: 'uint16' | 'uint32';
      offset?: number;
      size?: number;
    }
  | {
      op: 'setViewport';
      x: number;
      y: number;
      width: number;
      height: number;
      minDepth?: number;
      maxDepth?: number;
    }
  | { op: 'setScissorRect'; x: number; y: number; width: number; height: number }
  | {
      op: 'draw';
      vertexCount: number;
      instanceCount?: number;
      firstVertex?: number;
      firstInstance?: number;
    }
  | {
      op: 'drawIndexed';
      indexCount: number;
      instanceCount?: number;
      firstIndex?: number;
      baseVertex?: number;
      firstInstance?: number;
    };

export type GpuPassDescriptor =
  | { kind: 'compute'; ops: GpuComputeOp[] }
  | {
      kind: 'render';
      clearColor?: [number, number, number, number];
      clearDepth?: number;
      useDepth?: boolean;
      ops: GpuRenderOp[];
    };

export interface GpuFrameDescriptor {
  clearColor?: [number, number, number, number];
  clearDepth?: number;
  passes: GpuPassDescriptor[];
}

export type GpuCommand =
  | { op: 'createShaderModule'; id: string; wgsl: string }
  | { op: 'destroyShaderModule'; id: string }
  | {
      op: 'createBuffer';
      id: string;
      size: number;
      usage: GpuBufferUsage[];
      dataBase64?: string;
    }
  | { op: 'writeBuffer'; id: string; offset?: number; dataBase64: string }
  | { op: 'destroyBuffer'; id: string }
  | {
      op: 'createTexture';
      id: string;
      width: number;
      height: number;
      format?: GpuTextureFormat;
      usage?: GpuTextureUsage[];
      dataBase64?: string;
    }
  | {
      op: 'writeTexture';
      id: string;
      width?: number;
      height?: number;
      bytesPerRow?: number;
      dataBase64: string;
    }
  | { op: 'destroyTexture'; id: string }
  | {
      op: 'createSampler';
      id: string;
      magFilter?: 'nearest' | 'linear';
      minFilter?: 'nearest' | 'linear';
      mipmapFilter?: 'nearest' | 'linear';
      addressModeU?: 'clamp-to-edge' | 'repeat' | 'mirror-repeat';
      addressModeV?: 'clamp-to-edge' | 'repeat' | 'mirror-repeat';
    }
  | { op: 'destroySampler'; id: string }
  | ({ op: 'createRenderPipeline'; id: string } & Omit<GpuRenderPipelineDescriptor, 'id'>)
  | { op: 'destroyRenderPipeline'; id: string }
  | { op: 'createComputePipeline'; id: string; shader: string; entry?: string }
  | { op: 'destroyComputePipeline'; id: string }
  | ({ op: 'createBindGroup'; id: string } & Omit<GpuBindGroupDescriptor, 'id'>)
  | { op: 'destroyBindGroup'; id: string }
  | ({ op: 'submitFrame' } & GpuFrameDescriptor)
  | { op: 'setAnimating'; animating: boolean }
  | { op: 'reset' };

export interface GpuCommandBatch {
  seq: number;
  ops: GpuCommand[];
}

export type GpuBinaryData = Uint8Array | ArrayBuffer | ArrayBufferView;

function toUint8Array(data: GpuBinaryData): Uint8Array {
  if (data instanceof Uint8Array) return data;
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
}

/**
 * Layer 1: Unrestricted raw wgpu command encoder targeting `<GpuCanvas>`.
 *
 * Accumulates shader, buffer, texture, render/compute pipeline, bind group, and
 * frame commands and emits monotonically sequenced `GpuCommandBatch` objects
 * ready for `<GpuCanvas commands={device.flush()} />`.
 */
export class GpuDevice {
  private nextId = 1;
  private seq = 1;
  private queue: GpuCommand[] = [];

  private allocId(prefix: string, explicit?: string): string {
    return explicit ?? `${prefix}_${this.nextId++}`;
  }

  createShaderModule(wgsl: string, id?: string): string {
    const handle = this.allocId('shader', id);
    this.queue.push({ op: 'createShaderModule', id: handle, wgsl });
    return handle;
  }

  destroyShaderModule(id: string): void {
    this.queue.push({ op: 'destroyShaderModule', id });
  }

  createBuffer(options: {
    id?: string;
    size?: number;
    usage: GpuBufferUsage[];
    data?: GpuBinaryData;
  }): string {
    const handle = this.allocId('buf', options.id);
    const bytes = options.data ? toUint8Array(options.data) : undefined;
    const size = Math.max(options.size ?? 0, bytes?.byteLength ?? 0, 4);
    this.queue.push({
      op: 'createBuffer',
      id: handle,
      size,
      usage: options.usage,
      ...(bytes ? { dataBase64: encodeBytesBase64(bytes) } : {}),
    });
    return handle;
  }

  writeBuffer(id: string, data: GpuBinaryData, offset = 0): void {
    const bytes = toUint8Array(data);
    this.queue.push({
      op: 'writeBuffer',
      id,
      offset,
      dataBase64: encodeBytesBase64(bytes),
    });
  }

  destroyBuffer(id: string): void {
    this.queue.push({ op: 'destroyBuffer', id });
  }

  createTexture(options: {
    id?: string;
    width: number;
    height: number;
    format?: GpuTextureFormat;
    usage?: GpuTextureUsage[];
    data?: GpuBinaryData;
  }): string {
    const handle = this.allocId('tex', options.id);
    const bytes = options.data ? toUint8Array(options.data) : undefined;
    this.queue.push({
      op: 'createTexture',
      id: handle,
      width: options.width,
      height: options.height,
      format: options.format,
      usage: options.usage,
      ...(bytes ? { dataBase64: encodeBytesBase64(bytes) } : {}),
    });
    return handle;
  }

  writeTexture(
    id: string,
    data: GpuBinaryData,
    options?: { width?: number; height?: number; bytesPerRow?: number },
  ): void {
    const bytes = toUint8Array(data);
    this.queue.push({
      op: 'writeTexture',
      id,
      width: options?.width,
      height: options?.height,
      bytesPerRow: options?.bytesPerRow,
      dataBase64: encodeBytesBase64(bytes),
    });
  }

  destroyTexture(id: string): void {
    this.queue.push({ op: 'destroyTexture', id });
  }

  createSampler(options?: {
    id?: string;
    magFilter?: 'nearest' | 'linear';
    minFilter?: 'nearest' | 'linear';
    mipmapFilter?: 'nearest' | 'linear';
    addressModeU?: 'clamp-to-edge' | 'repeat' | 'mirror-repeat';
    addressModeV?: 'clamp-to-edge' | 'repeat' | 'mirror-repeat';
  }): string {
    const handle = this.allocId('sampler', options?.id);
    this.queue.push({
      op: 'createSampler',
      id: handle,
      magFilter: options?.magFilter,
      minFilter: options?.minFilter,
      mipmapFilter: options?.mipmapFilter,
      addressModeU: options?.addressModeU,
      addressModeV: options?.addressModeV,
    });
    return handle;
  }

  destroySampler(id: string): void {
    this.queue.push({ op: 'destroySampler', id });
  }

  createRenderPipeline(desc: GpuRenderPipelineDescriptor): string {
    const handle = this.allocId('rpipe', desc.id);
    const { id: _ignored, ...rest } = desc;
    this.queue.push({ op: 'createRenderPipeline', id: handle, ...rest });
    return handle;
  }

  destroyRenderPipeline(id: string): void {
    this.queue.push({ op: 'destroyRenderPipeline', id });
  }

  createComputePipeline(shader: string, entry = 'main', id?: string): string {
    const handle = this.allocId('cpipe', id);
    this.queue.push({ op: 'createComputePipeline', id: handle, shader, entry });
    return handle;
  }

  destroyComputePipeline(id: string): void {
    this.queue.push({ op: 'destroyComputePipeline', id });
  }

  createBindGroup(desc: GpuBindGroupDescriptor): string {
    const handle = this.allocId('bg', desc.id);
    const { id: _ignored, ...rest } = desc;
    this.queue.push({ op: 'createBindGroup', id: handle, ...rest });
    return handle;
  }

  destroyBindGroup(id: string): void {
    this.queue.push({ op: 'destroyBindGroup', id });
  }

  submitFrame(frame: GpuFrameDescriptor): void {
    this.queue.push({ op: 'submitFrame', ...frame });
  }

  setAnimating(animating: boolean): void {
    this.queue.push({ op: 'setAnimating', animating });
  }

  reset(): void {
    this.queue.push({ op: 'reset' });
  }

  /** Drains queued commands into a sequenced batch for `<GpuCanvas commands={...} />`. */
  flush(): GpuCommandBatch {
    const ops = this.queue;
    this.queue = [];
    return { seq: this.seq++, ops };
  }
}

// --- Layer 2: Lightweight 2D / 3D GpuScene SDK ---------------------------------------------

export type Vec3 = readonly [number, number, number];
export type RgbaColor = readonly [number, number, number, number];
export type Mat4 = Float32Array;

export interface PerspectiveCamera {
  kind: 'perspective';
  position: Vec3;
  target: Vec3;
  up?: Vec3;
  fovYRad: number;
  aspect: number;
  near: number;
  far: number;
}

export interface OrthographicCamera {
  kind: 'orthographic';
  position: Vec3;
  target: Vec3;
  up?: Vec3;
  left: number;
  right: number;
  bottom: number;
  top: number;
  near: number;
  far: number;
}

export type SceneCamera = PerspectiveCamera | OrthographicCamera;

export interface SceneDirectionalLight {
  direction: Vec3;
  color: readonly [number, number, number];
  intensity?: number;
}

export interface SceneAmbientLight {
  color: readonly [number, number, number];
  intensity?: number;
}

export interface SceneMeshData {
  /** Interleaved float32 vertices: [px, py, pz, nx, ny, nz, r, g, b] (9 floats / vertex). */
  vertices: Float32Array;
  indices: Uint32Array;
}

export interface SceneMeshTransform {
  position?: Vec3;
  rotation?: Vec3;
  scale?: Vec3;
  color?: RgbaColor;
}

export interface SceneSprite {
  x: number;
  y: number;
  width: number;
  height: number;
  color: RgbaColor;
  rotation?: number;
}

export function mat4Identity(): Mat4 {
  const m = new Float32Array(16);
  m[0] = 1;
  m[5] = 1;
  m[10] = 1;
  m[15] = 1;
  return m;
}

export function mat4Multiply(a: Mat4, b: Mat4): Mat4 {
  const out = new Float32Array(16);
  for (let col = 0; col < 4; col++) {
    const b0 = b[col * 4];
    const b1 = b[col * 4 + 1];
    const b2 = b[col * 4 + 2];
    const b3 = b[col * 4 + 3];
    for (let row = 0; row < 4; row++) {
      out[col * 4 + row] = a[row] * b0 + a[4 + row] * b1 + a[8 + row] * b2 + a[12 + row] * b3;
    }
  }
  return out;
}

export function mat4Perspective(fovYRad: number, aspect: number, near: number, far: number): Mat4 {
  const f = 1.0 / Math.tan(fovYRad * 0.5);
  const out = new Float32Array(16);
  out[0] = f / Math.max(aspect, 1e-4);
  out[5] = f;
  out[10] = far / (near - far);
  out[11] = -1;
  out[14] = (far * near) / (near - far);
  return out;
}

export function mat4Ortho(
  left: number,
  right: number,
  bottom: number,
  top: number,
  near: number,
  far: number,
): Mat4 {
  const out = new Float32Array(16);
  const lr = 1 / (left - right);
  const bt = 1 / (bottom - top);
  const nf = 1 / (near - far);
  out[0] = -2 * lr;
  out[5] = -2 * bt;
  out[10] = nf;
  out[12] = (left + right) * lr;
  out[13] = (top + bottom) * bt;
  out[14] = near * nf;
  out[15] = 1;
  return out;
}

export function mat4LookAt(eye: Vec3, target: Vec3, up: Vec3 = [0, 1, 0]): Mat4 {
  let zx = eye[0] - target[0];
  let zy = eye[1] - target[1];
  let zz = eye[2] - target[2];
  const zLen = Math.hypot(zx, zy, zz) || 1;
  zx /= zLen;
  zy /= zLen;
  zz /= zLen;

  let xx = up[1] * zz - up[2] * zy;
  let xy = up[2] * zx - up[0] * zz;
  let xz = up[0] * zy - up[1] * zx;
  const xLen = Math.hypot(xx, xy, xz) || 1;
  xx /= xLen;
  xy /= xLen;
  xz /= xLen;

  const yx = zy * xz - zz * xy;
  const yy = zz * xx - zx * xz;
  const yz = zx * xy - zy * xx;

  const out = new Float32Array(16);
  out[0] = xx;
  out[1] = yx;
  out[2] = zx;
  out[4] = xy;
  out[5] = yy;
  out[6] = zy;
  out[8] = xz;
  out[9] = yz;
  out[10] = zz;
  out[12] = -(xx * eye[0] + xy * eye[1] + xz * eye[2]);
  out[13] = -(yx * eye[0] + yy * eye[1] + yz * eye[2]);
  out[14] = -(zx * eye[0] + zy * eye[1] + zz * eye[2]);
  out[15] = 1;
  return out;
}

export function mat4TRS(
  position: Vec3 = [0, 0, 0],
  rotation: Vec3 = [0, 0, 0],
  scale: Vec3 = [1, 1, 1],
): Mat4 {
  const [rx, ry, rz] = rotation;
  const cx = Math.cos(rx);
  const sx = Math.sin(rx);
  const cy = Math.cos(ry);
  const sy = Math.sin(ry);
  const cz = Math.cos(rz);
  const sz = Math.sin(rz);

  const m = new Float32Array(16);
  m[0] = cy * cz * scale[0];
  m[1] = cy * sz * scale[0];
  m[2] = -sy * scale[0];
  m[4] = (sx * sy * cz - cx * sz) * scale[1];
  m[5] = (sx * sy * sz + cx * cz) * scale[1];
  m[6] = sx * cy * scale[1];
  m[8] = (cx * sy * cz + sx * sz) * scale[2];
  m[9] = (cx * sy * sz - sx * cz) * scale[2];
  m[10] = cx * cy * scale[2];
  m[12] = position[0];
  m[13] = position[1];
  m[14] = position[2];
  m[15] = 1;
  return m;
}

export function createBoxMesh(
  width = 1,
  height = 1,
  depth = 1,
  color: readonly [number, number, number] = [1, 1, 1],
): SceneMeshData {
  const hx = width * 0.5;
  const hy = height * 0.5;
  const hz = depth * 0.5;
  const [r, g, b] = color;
  const faces: Array<{ n: Vec3; p: [Vec3, Vec3, Vec3, Vec3] }> = [
    {
      n: [0, 0, 1],
      p: [
        [-hx, -hy, hz],
        [hx, -hy, hz],
        [hx, hy, hz],
        [-hx, hy, hz],
      ],
    },
    {
      n: [0, 0, -1],
      p: [
        [hx, -hy, -hz],
        [-hx, -hy, -hz],
        [-hx, hy, -hz],
        [hx, hy, -hz],
      ],
    },
    {
      n: [1, 0, 0],
      p: [
        [hx, -hy, hz],
        [hx, -hy, -hz],
        [hx, hy, -hz],
        [hx, hy, hz],
      ],
    },
    {
      n: [-1, 0, 0],
      p: [
        [-hx, -hy, -hz],
        [-hx, -hy, hz],
        [-hx, hy, hz],
        [-hx, hy, -hz],
      ],
    },
    {
      n: [0, 1, 0],
      p: [
        [-hx, hy, hz],
        [hx, hy, hz],
        [hx, hy, -hz],
        [-hx, hy, -hz],
      ],
    },
    {
      n: [0, -1, 0],
      p: [
        [-hx, -hy, -hz],
        [hx, -hy, -hz],
        [hx, -hy, hz],
        [-hx, -hy, hz],
      ],
    },
  ];
  const verts: number[] = [];
  const indices: number[] = [];
  for (let f = 0; f < faces.length; f++) {
    const base = f * 4;
    const { n, p } = faces[f];
    for (const v of p) {
      verts.push(v[0], v[1], v[2], n[0], n[1], n[2], r, g, b);
    }
    indices.push(base, base + 1, base + 2, base, base + 2, base + 3);
  }
  return { vertices: new Float32Array(verts), indices: new Uint32Array(indices) };
}

export function createSphereMesh(
  radius = 0.5,
  segments = 16,
  rings = 12,
  color: readonly [number, number, number] = [1, 1, 1],
): SceneMeshData {
  const [r, g, b] = color;
  const verts: number[] = [];
  const indices: number[] = [];
  const segs = Math.max(4, segments);
  const rgs = Math.max(3, rings);
  for (let y = 0; y <= rgs; y++) {
    const v = y / rgs;
    const phi = v * Math.PI;
    const sinP = Math.sin(phi);
    const cosP = Math.cos(phi);
    for (let x = 0; x <= segs; x++) {
      const u = x / segs;
      const theta = u * Math.PI * 2;
      const nx = sinP * Math.cos(theta);
      const ny = cosP;
      const nz = sinP * Math.sin(theta);
      verts.push(nx * radius, ny * radius, nz * radius, nx, ny, nz, r, g, b);
    }
  }
  const stride = segs + 1;
  for (let y = 0; y < rgs; y++) {
    for (let x = 0; x < segs; x++) {
      const a = y * stride + x;
      const bIdx = a + stride;
      // Theta advances clockwise around +Y, so (a, a+1, bIdx) yields outward CCW winding.
      indices.push(a, a + 1, bIdx, a + 1, bIdx + 1, bIdx);
    }
  }
  return { vertices: new Float32Array(verts), indices: new Uint32Array(indices) };
}

export function createCapsuleMesh(
  radius = 0.35,
  height = 1.0,
  segments = 16,
  rings = 6,
  color: readonly [number, number, number] = [1, 1, 1],
): SceneMeshData {
  const [r, g, b] = color;
  const halfCyl = Math.max(0, height * 0.5 - radius);
  const segs = Math.max(4, segments);
  const hemi = Math.max(2, rings);
  const verts: number[] = [];
  const indices: number[] = [];
  const totalRings = hemi * 2 + 1;

  for (let y = 0; y <= totalRings; y++) {
    const isTop = y <= hemi;
    const phi = isTop
      ? (y / hemi) * (Math.PI * 0.5)
      : Math.PI * 0.5 + ((y - hemi - 1) / hemi) * (Math.PI * 0.5);
    const offsetY = isTop ? halfCyl : -halfCyl;
    const sinP = Math.sin(phi);
    const cosP = Math.cos(phi);
    for (let x = 0; x <= segs; x++) {
      const theta = (x / segs) * Math.PI * 2;
      const nx = sinP * Math.cos(theta);
      const ny = cosP;
      const nz = sinP * Math.sin(theta);
      verts.push(nx * radius, offsetY + ny * radius, nz * radius, nx, ny, nz, r, g, b);
    }
  }
  const stride = segs + 1;
  for (let y = 0; y < totalRings; y++) {
    for (let x = 0; x < segs; x++) {
      const a = y * stride + x;
      const bIdx = a + stride;
      indices.push(a, a + 1, bIdx, a + 1, bIdx + 1, bIdx);
    }
  }
  return { vertices: new Float32Array(verts), indices: new Uint32Array(indices) };
}

export function createTileGridMesh(
  cols: number,
  rows: number,
  tileSize = 1,
  colorA: readonly [number, number, number] = [0.85, 0.87, 0.9],
  colorB: readonly [number, number, number] = [0.68, 0.72, 0.78],
): SceneMeshData {
  const verts: number[] = [];
  const indices: number[] = [];
  const originX = -(cols * tileSize) * 0.5;
  const originZ = -(rows * tileSize) * 0.5;
  let base = 0;
  for (let z = 0; z < rows; z++) {
    for (let x = 0; x < cols; x++) {
      const [r, g, b] = (x + z) % 2 === 0 ? colorA : colorB;
      const x0 = originX + x * tileSize;
      const z0 = originZ + z * tileSize;
      const x1 = x0 + tileSize;
      const z1 = z0 + tileSize;
      verts.push(
        x0,
        0,
        z1,
        0,
        1,
        0,
        r,
        g,
        b,
        x1,
        0,
        z1,
        0,
        1,
        0,
        r,
        g,
        b,
        x1,
        0,
        z0,
        0,
        1,
        0,
        r,
        g,
        b,
        x0,
        0,
        z0,
        0,
        1,
        0,
        r,
        g,
        b,
      );
      indices.push(base, base + 1, base + 2, base, base + 2, base + 3);
      base += 4;
    }
  }
  return { vertices: new Float32Array(verts), indices: new Uint32Array(indices) };
}

const DEFAULT_3D_WGSL = `
struct SceneUniforms {
  viewProj: mat4x4<f32>,
  model: mat4x4<f32>,
  lightDir: vec4<f32>,
  lightColor: vec4<f32>,
  ambientColor: vec4<f32>,
  tint: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: SceneUniforms;

struct VsIn {
  @location(0) pos: vec3<f32>,
  @location(1) normal: vec3<f32>,
  @location(2) color: vec3<f32>,
};

struct VsOut {
  @builtin(position) clipPos: vec4<f32>,
  @location(0) worldNormal: vec3<f32>,
  @location(1) color: vec3<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
  var out: VsOut;
  let worldPos = u.model * vec4<f32>(v.pos, 1.0);
  out.clipPos = u.viewProj * worldPos;
  out.worldNormal = normalize((u.model * vec4<f32>(v.normal, 0.0)).xyz);
  out.color = v.color;
  return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  let n = normalize(in.worldNormal);
  let l = normalize(-u.lightDir.xyz);
  let ndotl = max(dot(n, l), 0.0);
  let lit = u.ambientColor.rgb * u.ambientColor.w + u.lightColor.rgb * (ndotl * u.lightColor.w);
  let rgb = in.color * u.tint.rgb * lit;
  return vec4<f32>(rgb, u.tint.a);
}
`;

const DEFAULT_SPRITE_WGSL = `
struct VsIn {
  @location(0) pos: vec2<f32>,
  @location(1) color: vec4<f32>,
};

struct VsOut {
  @builtin(position) clipPos: vec4<f32>,
  @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
  var out: VsOut;
  out.clipPos = vec4<f32>(v.pos, 0.0, 1.0);
  out.color = v.color;
  return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  return in.color;
}
`;

interface RegisteredMesh {
  vb: string;
  ib: string;
  indexCount: number;
}

interface DrawItem {
  meshId: string;
  transform: SceneMeshTransform;
  uniformBuf: string;
  bindGroup: string;
}

/**
 * Layer 2: Lightweight batteries-included 2D/3D scene helper on top of `GpuDevice`.
 *
 * Developers can build a lit 3D scene or 2D sprite batch in ~30 lines and drop
 * down to `scene.device` at any point for custom WGSL render or compute passes.
 */
export class GpuScene {
  readonly device: GpuDevice;
  private clearColor: RgbaColor = [0.06, 0.07, 0.1, 1.0];
  private camera: SceneCamera = {
    kind: 'perspective',
    position: [0, 3, 6],
    target: [0, 0, 0],
    fovYRad: Math.PI / 3,
    aspect: 16 / 9,
    near: 0.1,
    far: 200,
  };
  private directionalLight: SceneDirectionalLight = {
    direction: [-0.5, -1.0, -0.4],
    color: [1, 0.98, 0.94],
    intensity: 0.9,
  };
  private ambientLight: SceneAmbientLight = {
    color: [0.32, 0.36, 0.44],
    intensity: 0.55,
  };
  private meshShaderId: string | null = null;
  private meshPipelineId: string | null = null;
  private spriteShaderId: string | null = null;
  private spritePipelineId: string | null = null;
  private spriteBufferId: string | null = null;
  private meshes = new Map<string, RegisteredMesh>();
  private draws: DrawItem[] = [];
  private sprites: SceneSprite[] = [];
  private customWgsl: string | null = null;

  constructor(device: GpuDevice = new GpuDevice()) {
    this.device = device;
  }

  setClearColor(color: RgbaColor): this {
    this.clearColor = color;
    return this;
  }

  setCamera(camera: SceneCamera): this {
    this.camera = camera;
    return this;
  }

  setDirectionalLight(light: SceneDirectionalLight): this {
    this.directionalLight = light;
    return this;
  }

  setAmbientLight(light: SceneAmbientLight): this {
    this.ambientLight = light;
    return this;
  }

  /** Overrides the default 3D lighting WGSL while keeping the scene camera/mesh pipeline. */
  setCustomShader(wgsl: string): this {
    this.customWgsl = wgsl;
    if (this.meshPipelineId) {
      this.device.destroyRenderPipeline(this.meshPipelineId);
      this.meshPipelineId = null;
    }
    if (this.meshShaderId) {
      this.device.destroyShaderModule(this.meshShaderId);
      this.meshShaderId = null;
    }
    if (this.draws.length > 0) {
      this.ensureMeshPipeline();
      for (const item of this.draws) {
        this.device.destroyBindGroup(item.bindGroup);
        item.bindGroup = this.device.createBindGroup({
          pipeline: this.meshPipelineId!,
          pipelineKind: 'render',
          groupIndex: 0,
          entries: [{ binding: 0, buffer: item.uniformBuf }],
        });
      }
    }
    return this;
  }

  registerMesh(id: string, mesh: SceneMeshData): string {
    const vb = this.device.createBuffer({
      usage: ['vertex', 'copyDst'],
      data: mesh.vertices,
    });
    const ib = this.device.createBuffer({
      usage: ['index', 'copyDst'],
      data: mesh.indices,
    });
    this.meshes.set(id, { vb, ib, indexCount: mesh.indices.length });
    return id;
  }

  clearDraws(): this {
    for (const item of this.draws) {
      this.device.destroyBindGroup(item.bindGroup);
      this.device.destroyBuffer(item.uniformBuf);
    }
    this.draws = [];
    this.sprites = [];
    return this;
  }

  addMeshInstance(meshId: string, transform: SceneMeshTransform = {}): this {
    this.ensureMeshPipeline();
    const uniformBuf = this.device.createBuffer({
      size: 192,
      usage: ['uniform', 'copyDst'],
    });
    const bindGroup = this.device.createBindGroup({
      pipeline: this.meshPipelineId!,
      pipelineKind: 'render',
      groupIndex: 0,
      entries: [{ binding: 0, buffer: uniformBuf }],
    });
    this.draws.push({ meshId, transform, uniformBuf, bindGroup });
    return this;
  }

  drawSprite(sprite: SceneSprite): this {
    this.sprites.push(sprite);
    return this;
  }

  private ensureMeshPipeline(): void {
    if (this.meshPipelineId) return;
    const shader = this.device.createShaderModule(this.customWgsl ?? DEFAULT_3D_WGSL);
    this.meshShaderId = shader;
    this.meshPipelineId = this.device.createRenderPipeline({
      vertexShader: shader,
      vertexEntry: 'vs_main',
      fragmentShader: shader,
      fragmentEntry: 'fs_main',
      vertexBuffers: [
        {
          arrayStride: 36,
          attributes: [
            { format: 'float32x3', offset: 0, shaderLocation: 0 },
            { format: 'float32x3', offset: 12, shaderLocation: 1 },
            { format: 'float32x3', offset: 24, shaderLocation: 2 },
          ],
        },
      ],
      cullMode: 'back',
      depthTest: true,
      depthWrite: true,
      depthCompare: 'less',
      blend: 'alpha',
    });
  }

  private ensureSpritePipeline(): void {
    if (this.spritePipelineId) return;
    const shader = this.device.createShaderModule(DEFAULT_SPRITE_WGSL);
    this.spriteShaderId = shader;
    this.spritePipelineId = this.device.createRenderPipeline({
      vertexShader: shader,
      vertexEntry: 'vs_main',
      fragmentShader: shader,
      fragmentEntry: 'fs_main',
      vertexBuffers: [
        {
          arrayStride: 24,
          attributes: [
            { format: 'float32x2', offset: 0, shaderLocation: 0 },
            { format: 'float32x4', offset: 8, shaderLocation: 1 },
          ],
        },
      ],
      depthTest: false,
      depthWrite: false,
      blend: 'alpha',
    });
  }

  computeViewProjection(): Mat4 {
    const view = mat4LookAt(this.camera.position, this.camera.target, this.camera.up ?? [0, 1, 0]);
    const proj =
      this.camera.kind === 'perspective'
        ? mat4Perspective(
            this.camera.fovYRad,
            this.camera.aspect,
            this.camera.near,
            this.camera.far,
          )
        : mat4Ortho(
            this.camera.left,
            this.camera.right,
            this.camera.bottom,
            this.camera.top,
            this.camera.near,
            this.camera.far,
          );
    return mat4Multiply(proj, view);
  }

  /** Encodes the current 3D meshes and 2D sprite batch and returns a `GpuCommandBatch`. */
  render(extraPasses: GpuPassDescriptor[] = []): GpuCommandBatch {
    const passes: GpuPassDescriptor[] = [];

    if (this.draws.length > 0) {
      this.ensureMeshPipeline();
      const viewProj = this.computeViewProjection();
      const ops: GpuRenderOp[] = [{ op: 'setPipeline', id: this.meshPipelineId! }];
      for (const item of this.draws) {
        const mesh = this.meshes.get(item.meshId);
        if (!mesh) continue;
        const model = mat4TRS(
          item.transform.position,
          item.transform.rotation,
          item.transform.scale,
        );
        const tint = item.transform.color ?? [1, 1, 1, 1];
        const uniform = new Float32Array(48);
        uniform.set(viewProj, 0);
        uniform.set(model, 16);
        uniform.set(
          [
            this.directionalLight.direction[0],
            this.directionalLight.direction[1],
            this.directionalLight.direction[2],
            0,
          ],
          32,
        );
        uniform.set(
          [
            this.directionalLight.color[0],
            this.directionalLight.color[1],
            this.directionalLight.color[2],
            this.directionalLight.intensity ?? 1,
          ],
          36,
        );
        uniform.set(
          [
            this.ambientLight.color[0],
            this.ambientLight.color[1],
            this.ambientLight.color[2],
            this.ambientLight.intensity ?? 0.4,
          ],
          40,
        );
        uniform.set(tint, 44);
        this.device.writeBuffer(item.uniformBuf, uniform);

        ops.push(
          { op: 'setBindGroup', index: 0, id: item.bindGroup },
          { op: 'setVertexBuffer', slot: 0, id: mesh.vb },
          { op: 'setIndexBuffer', id: mesh.ib, format: 'uint32' },
          { op: 'drawIndexed', indexCount: mesh.indexCount },
        );
      }
      passes.push({
        kind: 'render',
        clearColor: [...this.clearColor],
        clearDepth: 1.0,
        useDepth: true,
        ops,
      });
    }

    if (this.sprites.length > 0) {
      this.ensureSpritePipeline();
      const verts = new Float32Array(this.sprites.length * 6 * 6);
      let cursor = 0;
      for (const sp of this.sprites) {
        const [r, g, b, a] = sp.color;
        const hw = sp.width * 0.5;
        const hh = sp.height * 0.5;
        const cos = sp.rotation ? Math.cos(sp.rotation) : 1;
        const sin = sp.rotation ? Math.sin(sp.rotation) : 0;
        const corner = (lx: number, ly: number): [number, number] => [
          sp.x + lx * cos - ly * sin,
          sp.y + lx * sin + ly * cos,
        ];
        const p0 = corner(-hw, -hh);
        const p1 = corner(hw, -hh);
        const p2 = corner(hw, hh);
        const p3 = corner(-hw, hh);
        const quad = [p0, p1, p2, p0, p2, p3];
        for (const [qx, qy] of quad) {
          verts[cursor++] = qx;
          verts[cursor++] = qy;
          verts[cursor++] = r;
          verts[cursor++] = g;
          verts[cursor++] = b;
          verts[cursor++] = a;
        }
      }
      if (this.spriteBufferId) {
        this.device.destroyBuffer(this.spriteBufferId);
      }
      this.spriteBufferId = this.device.createBuffer({
        usage: ['vertex', 'copyDst'],
        data: verts,
      });
      passes.push({
        kind: 'render',
        ...(passes.length === 0 ? { clearColor: [...this.clearColor] } : {}),
        useDepth: false,
        ops: [
          { op: 'setPipeline', id: this.spritePipelineId! },
          { op: 'setVertexBuffer', slot: 0, id: this.spriteBufferId },
          { op: 'draw', vertexCount: this.sprites.length * 6 },
        ],
      });
    }

    for (const extra of extraPasses) {
      passes.push(extra);
    }

    this.device.submitFrame({
      clearColor: [...this.clearColor],
      clearDepth: 1.0,
      passes,
    });
    return this.device.flush();
  }
}
