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

//! Unrestricted custom WGSL / 2D / 3D command-driven GPU canvas renderer.
//!
//! Runs inside NSH's dedicated `wgpu` render thread as a `GpuRenderer` and
//! isolates every shader, pipeline, resource and pass validation error inside
//! `wgpu` error scopes so malformed plugin WGSL reports to `onError` instead
//! of crashing the host process.

use std::collections::{HashMap, HashSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use nsh_core::{JsonValue, gpu::GpuSource};
use serde::{Deserialize, Serialize};

use crate::{GpuContext, GpuFrame, GpuRenderer, renderer_source};

/// Built-in `GpuView` renderer name used by `<GpuCanvas>`.
pub const GPU_CANVAS_RENDERER: &str = "nsh/gpu-canvas";

/// Returns a `GpuSource` that constructs a fresh `GpuCanvasRenderer`.
pub fn gpu_canvas_source() -> GpuSource {
    renderer_source(GpuCanvasRenderer::new)
}

/// Registers the built-in `<GpuCanvas>` renderer with `nsh_core::gpu`.
pub fn register_builtin_gpu_canvas() {
    nsh_core::gpu::register_builtin_renderer(GPU_CANVAS_RENDERER, gpu_canvas_source());
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuCommandBatch {
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub ops: Vec<GpuCommand>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum GpuCommand {
    #[serde(rename_all = "camelCase")]
    CreateShaderModule {
        id: String,
        wgsl: String,
    },
    #[serde(rename_all = "camelCase")]
    DestroyShaderModule {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateBuffer {
        id: String,
        size: u64,
        #[serde(default)]
        usage: Vec<String>,
        #[serde(default)]
        data: Option<Vec<u8>>,
        #[serde(default)]
        data_base64: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    WriteBuffer {
        id: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        data: Option<Vec<u8>>,
        #[serde(default)]
        data_base64: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    DestroyBuffer {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateTexture {
        id: String,
        width: u32,
        height: u32,
        #[serde(default)]
        format: Option<String>,
        #[serde(default)]
        usage: Vec<String>,
        #[serde(default)]
        data: Option<Vec<u8>>,
        #[serde(default)]
        data_base64: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    WriteTexture {
        id: String,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        bytes_per_row: Option<u32>,
        #[serde(default)]
        data: Option<Vec<u8>>,
        #[serde(default)]
        data_base64: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    DestroyTexture {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateSampler {
        id: String,
        #[serde(default)]
        mag_filter: Option<String>,
        #[serde(default)]
        min_filter: Option<String>,
        #[serde(default)]
        mipmap_filter: Option<String>,
        #[serde(default)]
        address_mode_u: Option<String>,
        #[serde(default)]
        address_mode_v: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    DestroySampler {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateRenderPipeline(RenderPipelineDesc),
    #[serde(rename_all = "camelCase")]
    DestroyRenderPipeline {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateComputePipeline {
        id: String,
        shader: String,
        #[serde(default)]
        entry: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    DestroyComputePipeline {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateBindGroup(BindGroupDesc),
    #[serde(rename_all = "camelCase")]
    DestroyBindGroup {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    SubmitFrame(FrameDesc),
    #[serde(rename_all = "camelCase")]
    SetAnimating {
        animating: bool,
    },
    Reset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VertexAttributeDesc {
    pub format: String,
    pub offset: u64,
    pub shader_location: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VertexBufferLayoutDesc {
    pub array_stride: u64,
    #[serde(default)]
    pub step_mode: Option<String>,
    #[serde(default)]
    pub attributes: Vec<VertexAttributeDesc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderPipelineDesc {
    pub id: String,
    pub vertex_shader: String,
    #[serde(default)]
    pub vertex_entry: Option<String>,
    #[serde(default)]
    pub fragment_shader: Option<String>,
    #[serde(default)]
    pub fragment_entry: Option<String>,
    #[serde(default)]
    pub vertex_buffers: Vec<VertexBufferLayoutDesc>,
    #[serde(default)]
    pub topology: Option<String>,
    #[serde(default)]
    pub cull_mode: Option<String>,
    #[serde(default)]
    pub front_face: Option<String>,
    #[serde(default)]
    pub depth_test: bool,
    #[serde(default)]
    pub depth_write: bool,
    #[serde(default)]
    pub depth_compare: Option<String>,
    #[serde(default)]
    pub blend: Option<String>,
    #[serde(default)]
    pub target_format: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindGroupEntryDesc {
    pub binding: u32,
    #[serde(default)]
    pub buffer: Option<String>,
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub texture: Option<String>,
    #[serde(default)]
    pub sampler: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindGroupDesc {
    pub id: String,
    pub pipeline: String,
    #[serde(default)]
    pub pipeline_kind: Option<String>,
    #[serde(default)]
    pub group_index: u32,
    #[serde(default)]
    pub entries: Vec<BindGroupEntryDesc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDesc {
    #[serde(default)]
    pub clear_color: Option<[f64; 4]>,
    #[serde(default)]
    pub clear_depth: Option<f32>,
    #[serde(default)]
    pub passes: Vec<PassDesc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PassDesc {
    #[serde(rename_all = "camelCase")]
    Compute {
        #[serde(default)]
        ops: Vec<ComputeOp>,
    },
    #[serde(rename_all = "camelCase")]
    Render {
        #[serde(default)]
        clear_color: Option<[f64; 4]>,
        #[serde(default)]
        clear_depth: Option<f32>,
        #[serde(default)]
        use_depth: bool,
        #[serde(default)]
        ops: Vec<RenderOp>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ComputeOp {
    #[serde(rename_all = "camelCase")]
    SetPipeline { id: String },
    #[serde(rename_all = "camelCase")]
    SetBindGroup { index: u32, id: String },
    #[serde(rename_all = "camelCase")]
    Dispatch {
        x: u32,
        #[serde(default = "one")]
        y: u32,
        #[serde(default = "one")]
        z: u32,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum RenderOp {
    #[serde(rename_all = "camelCase")]
    SetPipeline { id: String },
    #[serde(rename_all = "camelCase")]
    SetBindGroup { index: u32, id: String },
    #[serde(rename_all = "camelCase")]
    SetVertexBuffer {
        slot: u32,
        id: String,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        size: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    SetIndexBuffer {
        id: String,
        #[serde(default)]
        format: Option<String>,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        size: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    SetViewport {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        #[serde(default)]
        min_depth: f32,
        #[serde(default = "one_f32")]
        max_depth: f32,
    },
    #[serde(rename_all = "camelCase")]
    SetScissorRect {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    #[serde(rename_all = "camelCase")]
    Draw {
        vertex_count: u32,
        #[serde(default = "one")]
        instance_count: u32,
        #[serde(default)]
        first_vertex: u32,
        #[serde(default)]
        first_instance: u32,
    },
    #[serde(rename_all = "camelCase")]
    DrawIndexed {
        index_count: u32,
        #[serde(default = "one")]
        instance_count: u32,
        #[serde(default)]
        first_index: u32,
        #[serde(default)]
        base_vertex: i32,
        #[serde(default)]
        first_instance: u32,
    },
}

fn one() -> u32 {
    1
}

fn one_f32() -> f32 {
    1.0
}

struct TextureEntry {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
}

struct CompiledRenderPipeline {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uses_depth: bool,
}

struct DepthAttachment {
    width: u32,
    height: u32,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuCanvasError {
    pub command: String,
    pub id: Option<String>,
    pub message: String,
}

pub struct GpuCanvasRenderer {
    pending_ops: Vec<GpuCommand>,
    last_seq: Option<u64>,
    animating: bool,
    shaders: HashMap<String, wgpu::ShaderModule>,
    buffers: HashMap<String, wgpu::Buffer>,
    textures: HashMap<String, TextureEntry>,
    samplers: HashMap<String, wgpu::Sampler>,
    render_pipeline_descs: HashMap<String, RenderPipelineDesc>,
    render_pipelines: HashMap<String, CompiledRenderPipeline>,
    compute_pipelines: HashMap<String, wgpu::ComputePipeline>,
    bind_group_descs: HashMap<String, BindGroupDesc>,
    bind_groups: HashMap<String, wgpu::BindGroup>,
    invalid_resources: HashSet<String>,
    last_frame: Option<FrameDesc>,
    depth: Option<DepthAttachment>,
    pending_errors: Vec<GpuCanvasError>,
}

impl Default for GpuCanvasRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuCanvasRenderer {
    pub fn new() -> Self {
        Self {
            pending_ops: Vec::new(),
            last_seq: None,
            animating: false,
            shaders: HashMap::new(),
            buffers: HashMap::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            render_pipeline_descs: HashMap::new(),
            render_pipelines: HashMap::new(),
            compute_pipelines: HashMap::new(),
            bind_group_descs: HashMap::new(),
            bind_groups: HashMap::new(),
            invalid_resources: HashSet::new(),
            last_frame: None,
            depth: None,
            pending_errors: Vec::new(),
        }
    }

    /// Queues commands directly (used by native Rust callers and tests).
    pub fn enqueue(&mut self, ops: impl IntoIterator<Item = GpuCommand>) {
        self.pending_ops.extend(ops);
    }

    /// Returns a reference to a created buffer (primarily for readback tests).
    pub fn buffer(&self, id: &str) -> Option<&wgpu::Buffer> {
        self.buffers.get(id)
    }

    /// Drains accumulated errors without requiring a frame event sink.
    pub fn take_errors(&mut self) -> Vec<GpuCanvasError> {
        std::mem::take(&mut self.pending_errors)
    }

    fn push_error(&mut self, command: &str, id: Option<&str>, message: impl Into<String>) {
        self.pending_errors.push(GpuCanvasError {
            command: command.to_owned(),
            id: id.map(str::to_owned),
            message: message.into(),
        });
    }

    fn reset_resources(&mut self) {
        self.shaders.clear();
        self.buffers.clear();
        self.textures.clear();
        self.samplers.clear();
        self.render_pipeline_descs.clear();
        self.render_pipelines.clear();
        self.compute_pipelines.clear();
        self.bind_group_descs.clear();
        self.bind_groups.clear();
        self.invalid_resources.clear();
        self.last_frame = None;
        self.depth = None;
    }

    fn ensure_depth(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> &wgpu::TextureView {
        let needs_new = self
            .depth
            .as_ref()
            .is_none_or(|d| d.width != width || d.height != height);
        if needs_new {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("nsh-gpu-canvas-depth"),
                size: wgpu::Extent3d {
                    width: width.max(1),
                    height: height.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.depth = Some(DepthAttachment {
                width,
                height,
                _texture: texture,
                view,
            });
        }
        &self.depth.as_ref().expect("depth just initialized").view
    }

    fn apply_commands(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: Option<wgpu::TextureFormat>,
    ) {
        let ops = std::mem::take(&mut self.pending_ops);
        for op in ops {
            self.apply_one(device, queue, surface_format, op);
        }
        if let Some(format) = surface_format {
            self.ensure_pipelines_and_bind_groups(device, format);
        }
    }

    fn apply_one(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: Option<wgpu::TextureFormat>,
        cmd: GpuCommand,
    ) {
        match cmd {
            GpuCommand::Reset => {
                self.reset_resources();
            }
            GpuCommand::SetAnimating { animating } => {
                self.animating = animating;
            }
            GpuCommand::CreateShaderModule { id, wgsl } => {
                self.invalid_resources.remove(&id);
                let (module, err) = scoped(device, || {
                    device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some(&id),
                        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
                    })
                });
                if let Some(err) = err {
                    self.shaders.remove(&id);
                    self.invalid_resources.insert(id.clone());
                    self.push_error("createShaderModule", Some(&id), err);
                } else {
                    self.shaders.insert(id, module);
                }
            }
            GpuCommand::DestroyShaderModule { id } => {
                self.shaders.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::CreateBuffer {
                id,
                size,
                usage,
                data,
                data_base64,
            } => {
                self.invalid_resources.remove(&id);
                let bytes = match decode_bytes(data, data_base64) {
                    Ok(bytes) => bytes,
                    Err(msg) => {
                        self.push_error("createBuffer", Some(&id), msg);
                        return;
                    }
                };
                let mut flags = parse_buffer_usages(&usage);
                if bytes.is_some() {
                    flags |= wgpu::BufferUsages::COPY_DST;
                }
                if flags.is_empty() {
                    flags = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                }
                let raw_size = size
                    .max(bytes.as_ref().map_or(0, |b| b.len() as u64))
                    .max(4);
                let aligned_size = (raw_size + 3) & !3;
                let (buffer, err) = scoped(device, || {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&id),
                        size: aligned_size,
                        usage: flags,
                        mapped_at_creation: false,
                    })
                });
                if let Some(err) = err {
                    self.buffers.remove(&id);
                    self.invalid_resources.insert(id.clone());
                    self.push_error("createBuffer", Some(&id), err);
                    return;
                }
                if let Some(mut payload) = bytes {
                    let rem = payload.len() % 4;
                    if rem != 0 {
                        payload.resize(payload.len() + (4 - rem), 0);
                    }
                    let (_, write_err) = scoped(device, || {
                        queue.write_buffer(&buffer, 0, &payload);
                    });
                    if let Some(err) = write_err {
                        self.push_error("createBuffer", Some(&id), err);
                    }
                }
                self.buffers.insert(id, buffer);
            }
            GpuCommand::WriteBuffer {
                id,
                offset,
                data,
                data_base64,
            } => {
                let bytes = match decode_bytes(data, data_base64) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => return,
                    Err(msg) => {
                        self.push_error("writeBuffer", Some(&id), msg);
                        return;
                    }
                };
                let Some(buffer) = self.buffers.get(&id) else {
                    self.push_error("writeBuffer", Some(&id), format!("unknown buffer: {id}"));
                    return;
                };
                let mut payload = bytes;
                let rem = payload.len() % 4;
                if rem != 0 {
                    payload.resize(payload.len() + (4 - rem), 0);
                }
                let (_, err) = scoped(device, || {
                    queue.write_buffer(buffer, offset, &payload);
                });
                if let Some(err) = err {
                    self.push_error("writeBuffer", Some(&id), err);
                }
            }
            GpuCommand::DestroyBuffer { id } => {
                self.buffers.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::CreateTexture {
                id,
                width,
                height,
                format,
                usage,
                data,
                data_base64,
            } => {
                self.invalid_resources.remove(&id);
                if width == 0 || height == 0 {
                    self.push_error(
                        "createTexture",
                        Some(&id),
                        "texture width and height must be > 0",
                    );
                    return;
                }
                let bytes = match decode_bytes(data, data_base64) {
                    Ok(bytes) => bytes,
                    Err(msg) => {
                        self.push_error("createTexture", Some(&id), msg);
                        return;
                    }
                };
                let (tex_format, bpp) = parse_texture_format(format.as_deref());
                let mut flags = parse_texture_usages(&usage);
                if bytes.is_some() {
                    flags |= wgpu::TextureUsages::COPY_DST;
                }
                if flags.is_empty() {
                    flags = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
                }
                let (texture, err) = scoped(device, || {
                    device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(&id),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: tex_format,
                        usage: flags,
                        view_formats: &[],
                    })
                });
                if let Some(err) = err {
                    self.textures.remove(&id);
                    self.invalid_resources.insert(id.clone());
                    self.push_error("createTexture", Some(&id), err);
                    return;
                }
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                if let Some(payload) = bytes {
                    let bpr = width * bpp;
                    let (_, write_err) = scoped(device, || {
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &payload,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(bpr),
                                rows_per_image: Some(height),
                            },
                            wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                        );
                    });
                    if let Some(err) = write_err {
                        self.push_error("createTexture", Some(&id), err);
                    }
                }
                self.textures.insert(
                    id,
                    TextureEntry {
                        texture,
                        view,
                        width,
                        height,
                        bytes_per_pixel: bpp,
                    },
                );
            }
            GpuCommand::WriteTexture {
                id,
                width,
                height,
                bytes_per_row,
                data,
                data_base64,
            } => {
                let bytes = match decode_bytes(data, data_base64) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => return,
                    Err(msg) => {
                        self.push_error("writeTexture", Some(&id), msg);
                        return;
                    }
                };
                let Some(entry) = self.textures.get(&id) else {
                    self.push_error("writeTexture", Some(&id), format!("unknown texture: {id}"));
                    return;
                };
                let w = width.unwrap_or(entry.width);
                let h = height.unwrap_or(entry.height);
                let bpr = bytes_per_row.unwrap_or(w * entry.bytes_per_pixel);
                let (_, err) = scoped(device, || {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &entry.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(bpr),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                });
                if let Some(err) = err {
                    self.push_error("writeTexture", Some(&id), err);
                }
            }
            GpuCommand::DestroyTexture { id } => {
                self.textures.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::CreateSampler {
                id,
                mag_filter,
                min_filter,
                mipmap_filter,
                address_mode_u,
                address_mode_v,
            } => {
                let (sampler, err) = scoped(device, || {
                    device.create_sampler(&wgpu::SamplerDescriptor {
                        label: Some(&id),
                        address_mode_u: parse_address_mode(address_mode_u.as_deref()),
                        address_mode_v: parse_address_mode(address_mode_v.as_deref()),
                        address_mode_w: wgpu::AddressMode::ClampToEdge,
                        mag_filter: parse_filter_mode(mag_filter.as_deref()),
                        min_filter: parse_filter_mode(min_filter.as_deref()),
                        mipmap_filter: parse_mipmap_filter(mipmap_filter.as_deref()),
                        ..Default::default()
                    })
                });
                if let Some(err) = err {
                    self.push_error("createSampler", Some(&id), err);
                } else {
                    self.samplers.insert(id, sampler);
                }
            }
            GpuCommand::DestroySampler { id } => {
                self.samplers.remove(&id);
            }
            GpuCommand::CreateRenderPipeline(desc) => {
                let id = desc.id.clone();
                self.invalid_resources.remove(&id);
                self.render_pipelines.remove(&id);
                self.render_pipeline_descs.insert(id.clone(), desc);
                if let Some(format) = surface_format {
                    self.compile_render_pipeline(device, &id, format);
                }
            }
            GpuCommand::DestroyRenderPipeline { id } => {
                self.render_pipeline_descs.remove(&id);
                self.render_pipelines.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::CreateComputePipeline { id, shader, entry } => {
                self.invalid_resources.remove(&id);
                let Some(module) = self.shaders.get(&shader) else {
                    self.invalid_resources.insert(id.clone());
                    self.push_error(
                        "createComputePipeline",
                        Some(&id),
                        format!("unknown shader module: {shader}"),
                    );
                    return;
                };
                let (pipeline, err) = scoped(device, || {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(&id),
                        layout: None,
                        module,
                        entry_point: entry.as_deref(),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        cache: None,
                    })
                });
                if let Some(err) = err {
                    self.compute_pipelines.remove(&id);
                    self.invalid_resources.insert(id.clone());
                    self.push_error("createComputePipeline", Some(&id), err);
                } else {
                    self.compute_pipelines.insert(id, pipeline);
                }
            }
            GpuCommand::DestroyComputePipeline { id } => {
                self.compute_pipelines.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::CreateBindGroup(desc) => {
                let id = desc.id.clone();
                self.invalid_resources.remove(&id);
                self.bind_groups.remove(&id);
                self.bind_group_descs.insert(id.clone(), desc);
                if let Some(format) = surface_format {
                    self.ensure_pipelines_and_bind_groups(device, format);
                }
            }
            GpuCommand::DestroyBindGroup { id } => {
                self.bind_group_descs.remove(&id);
                self.bind_groups.remove(&id);
                self.invalid_resources.remove(&id);
            }
            GpuCommand::SubmitFrame(frame) => {
                self.last_frame = Some(frame);
            }
        }
    }

    fn ensure_pipelines_and_bind_groups(
        &mut self,
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
    ) {
        let ids: Vec<String> = self.render_pipeline_descs.keys().cloned().collect();
        let mut rebuilt_pipelines = HashSet::new();
        for id in ids {
            if self.invalid_resources.contains(&id) {
                continue;
            }
            let target_format = self
                .render_pipeline_descs
                .get(&id)
                .and_then(|d| d.target_format.as_deref())
                .map(|f| parse_texture_format(Some(f)).0)
                .unwrap_or(surface_format);
            let needs_compile = self
                .render_pipelines
                .get(&id)
                .is_none_or(|compiled| compiled.format != target_format);
            if needs_compile {
                self.compile_render_pipeline(device, &id, target_format);
                rebuilt_pipelines.insert(id);
            }
        }

        let bg_ids: Vec<String> = self.bind_group_descs.keys().cloned().collect();
        for id in bg_ids {
            if self.invalid_resources.contains(&id) {
                continue;
            }
            let needs_build = !self.bind_groups.contains_key(&id)
                || self
                    .bind_group_descs
                    .get(&id)
                    .is_some_and(|d| rebuilt_pipelines.contains(&d.pipeline));
            if needs_build {
                self.compile_bind_group(device, &id);
            }
        }
    }

    fn compile_render_pipeline(
        &mut self,
        device: &wgpu::Device,
        id: &str,
        target_format: wgpu::TextureFormat,
    ) {
        let Some(desc) = self.render_pipeline_descs.get(id).cloned() else {
            return;
        };
        let Some(vertex_module) = self.shaders.get(&desc.vertex_shader) else {
            self.invalid_resources.insert(id.to_owned());
            self.push_error(
                "createRenderPipeline",
                Some(id),
                format!("unknown vertex shader module: {}", desc.vertex_shader),
            );
            return;
        };
        let frag_shader_id = desc
            .fragment_shader
            .as_deref()
            .unwrap_or(&desc.vertex_shader);
        let Some(fragment_module) = self.shaders.get(frag_shader_id) else {
            self.invalid_resources.insert(id.to_owned());
            self.push_error(
                "createRenderPipeline",
                Some(id),
                format!("unknown fragment shader module: {frag_shader_id}"),
            );
            return;
        };

        let owned_attrs: Vec<Vec<wgpu::VertexAttribute>> = desc
            .vertex_buffers
            .iter()
            .map(|vb| {
                vb.attributes
                    .iter()
                    .map(|a| wgpu::VertexAttribute {
                        format: parse_vertex_format(&a.format),
                        offset: a.offset,
                        shader_location: a.shader_location,
                    })
                    .collect()
            })
            .collect();
        let buffer_layouts: Vec<Option<wgpu::VertexBufferLayout<'_>>> = desc
            .vertex_buffers
            .iter()
            .zip(owned_attrs.iter())
            .map(|(vb, attrs)| {
                Some(wgpu::VertexBufferLayout {
                    array_stride: vb.array_stride,
                    step_mode: match vb.step_mode.as_deref() {
                        Some("instance") => wgpu::VertexStepMode::Instance,
                        _ => wgpu::VertexStepMode::Vertex,
                    },
                    attributes: attrs,
                })
            })
            .collect();

        let blend = match desc.blend.as_deref() {
            Some("none") => None,
            Some("additive") => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            }),
            _ => Some(wgpu::BlendState::ALPHA_BLENDING),
        };
        let color_targets = [Some(wgpu::ColorTargetState {
            format: target_format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })];

        let uses_depth = desc.depth_test || desc.depth_write;
        let depth_stencil = uses_depth.then(|| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(desc.depth_write),
            depth_compare: Some(if desc.depth_test {
                parse_compare_function(desc.depth_compare.as_deref())
            } else {
                wgpu::CompareFunction::Always
            }),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });

        let (pipeline, err) = scoped(device, || {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(id),
                layout: None,
                vertex: wgpu::VertexState {
                    module: vertex_module,
                    entry_point: desc.vertex_entry.as_deref(),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &buffer_layouts,
                },
                primitive: wgpu::PrimitiveState {
                    topology: parse_topology(desc.topology.as_deref()),
                    strip_index_format: None,
                    front_face: match desc.front_face.as_deref() {
                        Some("cw") => wgpu::FrontFace::Cw,
                        _ => wgpu::FrontFace::Ccw,
                    },
                    cull_mode: match desc.cull_mode.as_deref() {
                        Some("front") => Some(wgpu::Face::Front),
                        Some("back") => Some(wgpu::Face::Back),
                        _ => None,
                    },
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: fragment_module,
                    entry_point: desc.fragment_entry.as_deref(),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &color_targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        });

        if let Some(err) = err {
            self.render_pipelines.remove(id);
            self.invalid_resources.insert(id.to_owned());
            self.push_error("createRenderPipeline", Some(id), err);
        } else {
            self.render_pipelines.insert(
                id.to_owned(),
                CompiledRenderPipeline {
                    format: target_format,
                    pipeline,
                    uses_depth,
                },
            );
        }
    }

    fn compile_bind_group(&mut self, device: &wgpu::Device, id: &str) {
        let Some(desc) = self.bind_group_descs.get(id).cloned() else {
            return;
        };
        let is_compute = desc.pipeline_kind.as_deref() == Some("compute")
            || (desc.pipeline_kind.is_none()
                && !self.render_pipelines.contains_key(&desc.pipeline)
                && self.compute_pipelines.contains_key(&desc.pipeline));

        let (layout, layout_err) = if is_compute {
            let Some(pipe) = self.compute_pipelines.get(&desc.pipeline) else {
                self.invalid_resources.insert(id.to_owned());
                self.push_error(
                    "createBindGroup",
                    Some(id),
                    format!("unknown compute pipeline: {}", desc.pipeline),
                );
                return;
            };
            scoped(device, || pipe.get_bind_group_layout(desc.group_index))
        } else {
            let Some(pipe) = self.render_pipelines.get(&desc.pipeline) else {
                self.invalid_resources.insert(id.to_owned());
                self.push_error(
                    "createBindGroup",
                    Some(id),
                    format!("unknown render pipeline: {}", desc.pipeline),
                );
                return;
            };
            scoped(device, || {
                pipe.pipeline.get_bind_group_layout(desc.group_index)
            })
        };

        if let Some(err) = layout_err {
            self.invalid_resources.insert(id.to_owned());
            self.push_error("createBindGroup", Some(id), err);
            return;
        }

        let mut entries = Vec::with_capacity(desc.entries.len());
        for entry in &desc.entries {
            let resource = if let Some(buf_id) = entry.buffer.as_deref() {
                let Some(buffer) = self.buffers.get(buf_id) else {
                    self.invalid_resources.insert(id.to_owned());
                    self.push_error(
                        "createBindGroup",
                        Some(id),
                        format!("unknown buffer in bind group: {buf_id}"),
                    );
                    return;
                };
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: entry.offset.unwrap_or(0),
                    size: entry.size.and_then(std::num::NonZeroU64::new),
                })
            } else if let Some(tex_id) = entry.texture.as_deref() {
                let Some(tex) = self.textures.get(tex_id) else {
                    self.invalid_resources.insert(id.to_owned());
                    self.push_error(
                        "createBindGroup",
                        Some(id),
                        format!("unknown texture in bind group: {tex_id}"),
                    );
                    return;
                };
                wgpu::BindingResource::TextureView(&tex.view)
            } else if let Some(samp_id) = entry.sampler.as_deref() {
                let Some(sampler) = self.samplers.get(samp_id) else {
                    self.invalid_resources.insert(id.to_owned());
                    self.push_error(
                        "createBindGroup",
                        Some(id),
                        format!("unknown sampler in bind group: {samp_id}"),
                    );
                    return;
                };
                wgpu::BindingResource::Sampler(sampler)
            } else {
                self.invalid_resources.insert(id.to_owned());
                self.push_error(
                    "createBindGroup",
                    Some(id),
                    "bind group entry must specify buffer, texture, or sampler",
                );
                return;
            };
            entries.push(wgpu::BindGroupEntry {
                binding: entry.binding,
                resource,
            });
        }

        let (group, err) = scoped(device, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(id),
                layout: &layout,
                entries: &entries,
            })
        });

        if let Some(err) = err {
            self.bind_groups.remove(id);
            self.invalid_resources.insert(id.to_owned());
            self.push_error("createBindGroup", Some(id), err);
        } else {
            self.bind_groups.insert(id.to_owned(), group);
        }
    }

    fn encode_frame(
        &mut self,
        device: &wgpu::Device,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let Some(plan) = self.last_frame.clone() else {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nsh-gpu-canvas-empty"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            drop(pass);
            return;
        };
        let needs_depth = plan.passes.iter().any(|p| match p {
            PassDesc::Render { use_depth, ops, .. } => {
                *use_depth
                    || ops.iter().any(|op| match op {
                        RenderOp::SetPipeline { id } => self
                            .render_pipelines
                            .get(id)
                            .is_some_and(|rp| rp.uses_depth),
                        _ => false,
                    })
            }
            PassDesc::Compute { .. } => false,
        });
        if needs_depth {
            let _ = self.ensure_depth(device, width, height);
        }

        let mut frame_errors: Vec<(Option<String>, String)> = Vec::new();
        let mut first_render = true;
        for pass_desc in &plan.passes {
            match pass_desc {
                PassDesc::Compute { ops } => {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("nsh-gpu-canvas-compute"),
                        timestamp_writes: None,
                    });
                    let mut has_pipeline = false;
                    for op in ops {
                        match op {
                            ComputeOp::SetPipeline { id } => {
                                if let Some(pipe) = self.compute_pipelines.get(id) {
                                    pass.set_pipeline(pipe);
                                    has_pipeline = true;
                                } else {
                                    has_pipeline = false;
                                }
                            }
                            ComputeOp::SetBindGroup { index, id } => {
                                if let Some(bg) = self.bind_groups.get(id) {
                                    pass.set_bind_group(*index, bg, &[]);
                                }
                            }
                            ComputeOp::Dispatch { x, y, z } => {
                                if has_pipeline && *x > 0 && *y > 0 && *z > 0 {
                                    pass.dispatch_workgroups(*x, *y, *z);
                                }
                            }
                        }
                    }
                }
                PassDesc::Render {
                    clear_color,
                    clear_depth,
                    use_depth,
                    ops,
                } => {
                    let pass_uses_depth = *use_depth
                        || ops.iter().any(|op| match op {
                            RenderOp::SetPipeline { id } => self
                                .render_pipelines
                                .get(id)
                                .is_some_and(|rp| rp.uses_depth),
                            _ => false,
                        });
                    let load_color = if let Some([r, g, b, a]) =
                        clear_color.or(if first_render { plan.clear_color } else { None })
                    {
                        wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
                    } else if first_render {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    } else {
                        wgpu::LoadOp::Load
                    };
                    let depth_attachment = if pass_uses_depth {
                        let depth_load = if let Some(d) = clear_depth.or(plan.clear_depth) {
                            wgpu::LoadOp::Clear(d)
                        } else if first_render {
                            wgpu::LoadOp::Clear(1.0)
                        } else {
                            wgpu::LoadOp::Load
                        };
                        self.depth
                            .as_ref()
                            .map(|d| wgpu::RenderPassDepthStencilAttachment {
                                view: &d.view,
                                depth_ops: Some(wgpu::Operations {
                                    load: depth_load,
                                    store: wgpu::StoreOp::Store,
                                }),
                                stencil_ops: None,
                            })
                    } else {
                        None
                    };
                    first_render = false;
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("nsh-gpu-canvas-render"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: load_color,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: depth_attachment,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });

                    let mut has_pipeline = false;
                    for op in ops {
                        match op {
                            RenderOp::SetPipeline { id } => {
                                if let Some(rp) = self.render_pipelines.get(id) {
                                    if rp.uses_depth == pass_uses_depth {
                                        pass.set_pipeline(&rp.pipeline);
                                        has_pipeline = true;
                                    } else {
                                        has_pipeline = false;
                                    }
                                } else {
                                    has_pipeline = false;
                                }
                            }
                            RenderOp::SetBindGroup { index, id } => {
                                if let Some(bg) = self.bind_groups.get(id) {
                                    pass.set_bind_group(*index, bg, &[]);
                                }
                            }
                            RenderOp::SetVertexBuffer {
                                slot,
                                id,
                                offset,
                                size,
                            } => {
                                let Some(buf) = self.buffers.get(id) else {
                                    frame_errors.push((
                                        Some(id.clone()),
                                        format!("unknown vertex buffer: {id}"),
                                    ));
                                    continue;
                                };
                                match checked_buffer_slice(buf, *offset, *size) {
                                    Ok(slice) => pass.set_vertex_buffer(*slot, slice),
                                    Err(msg) => frame_errors.push((Some(id.clone()), msg)),
                                }
                            }
                            RenderOp::SetIndexBuffer {
                                id,
                                format,
                                offset,
                                size,
                            } => {
                                let Some(buf) = self.buffers.get(id) else {
                                    frame_errors.push((
                                        Some(id.clone()),
                                        format!("unknown index buffer: {id}"),
                                    ));
                                    continue;
                                };
                                let fmt = match format.as_deref() {
                                    Some("uint16") => wgpu::IndexFormat::Uint16,
                                    _ => wgpu::IndexFormat::Uint32,
                                };
                                match checked_buffer_slice(buf, *offset, *size) {
                                    Ok(slice) => pass.set_index_buffer(slice, fmt),
                                    Err(msg) => frame_errors.push((Some(id.clone()), msg)),
                                }
                            }
                            RenderOp::SetViewport {
                                x,
                                y,
                                width,
                                height,
                                min_depth,
                                max_depth,
                            } => {
                                if *width > 0.0 && *height > 0.0 {
                                    pass.set_viewport(
                                        *x, *y, *width, *height, *min_depth, *max_depth,
                                    );
                                }
                            }
                            RenderOp::SetScissorRect {
                                x,
                                y,
                                width,
                                height,
                            } => {
                                if *width > 0 && *height > 0 {
                                    pass.set_scissor_rect(*x, *y, *width, *height);
                                }
                            }
                            RenderOp::Draw {
                                vertex_count,
                                instance_count,
                                first_vertex,
                                first_instance,
                            } => {
                                if has_pipeline && *vertex_count > 0 && *instance_count > 0 {
                                    let Some(end_vertex) = first_vertex.checked_add(*vertex_count)
                                    else {
                                        frame_errors
                                            .push((None, "draw vertex range overflow".into()));
                                        continue;
                                    };
                                    let Some(end_instance) =
                                        first_instance.checked_add(*instance_count)
                                    else {
                                        frame_errors
                                            .push((None, "draw instance range overflow".into()));
                                        continue;
                                    };
                                    pass.draw(
                                        *first_vertex..end_vertex,
                                        *first_instance..end_instance,
                                    );
                                }
                            }
                            RenderOp::DrawIndexed {
                                index_count,
                                instance_count,
                                first_index,
                                base_vertex,
                                first_instance,
                            } => {
                                if has_pipeline && *index_count > 0 && *instance_count > 0 {
                                    let Some(end_index) = first_index.checked_add(*index_count)
                                    else {
                                        frame_errors.push((
                                            None,
                                            "drawIndexed index range overflow".into(),
                                        ));
                                        continue;
                                    };
                                    let Some(end_instance) =
                                        first_instance.checked_add(*instance_count)
                                    else {
                                        frame_errors.push((
                                            None,
                                            "drawIndexed instance range overflow".into(),
                                        ));
                                        continue;
                                    };
                                    pass.draw_indexed(
                                        *first_index..end_index,
                                        *base_vertex,
                                        *first_instance..end_instance,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        for (id, msg) in frame_errors {
            self.push_error("submitFrame", id.as_deref(), msg);
        }
    }

    fn flush_errors(&mut self, frame: &mut GpuFrame<'_>) {
        for err in self.pending_errors.drain(..) {
            frame.emit(
                "error",
                serde_json::json!({
                    "command": err.command,
                    "id": err.id,
                    "message": err.message,
                }),
            );
        }
    }
}

impl GpuRenderer for GpuCanvasRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        self.apply_commands(cx.device(), cx.queue(), None);
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "animating" => {
                self.animating = value.and_then(JsonValue::as_bool).unwrap_or(false);
            }
            "commands" => {
                let Some(value) = value else {
                    return;
                };
                if value.is_null() {
                    return;
                }
                if value.is_array() {
                    match serde_json::from_value::<Vec<GpuCommand>>(value.clone()) {
                        Ok(ops) => self.pending_ops.extend(ops),
                        Err(err) => self.push_error("commands", None, err.to_string()),
                    }
                } else {
                    match serde_json::from_value::<GpuCommandBatch>(value.clone()) {
                        Ok(batch) => {
                            if let Some(seq) = batch.seq
                                && self.last_seq.is_some_and(|prev| seq <= prev)
                            {
                                return;
                            }
                            if let Some(seq) = batch.seq {
                                self.last_seq = Some(seq);
                            }
                            self.pending_ops.extend(batch.ops);
                        }
                        Err(err) => self.push_error("commands", None, err.to_string()),
                    }
                }
            }
            _ => {}
        }
    }

    fn animating(&self) -> bool {
        self.animating
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let format = frame.format();
        let device = frame.device();
        let queue = frame.queue();
        let target = frame.target();
        let width = frame.width();
        let height = frame.height();
        self.apply_commands(device, queue, Some(format));

        // Encode, finish, and submit on a dedicated local encoder inside error scopes so
        // wgpu-core validation errors deferred to encoder.finish() / queue.submit() report
        // cleanly to onError without contaminating or crashing the shared surface device.
        let scopes = push_error_scopes(device);
        let mut local_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nsh-gpu-canvas-frame"),
        });
        self.encode_frame(device, target, width, height, &mut local_encoder);
        let cmd = local_encoder.finish();
        queue.submit([cmd]);
        if let Some(err) = pop_error_scopes(scopes) {
            self.push_error("submitFrame", None, err);
        }

        self.flush_errors(frame);
    }
}

struct ErrorScopes {
    oom: wgpu::ErrorScopeGuard,
    internal: wgpu::ErrorScopeGuard,
    validation: wgpu::ErrorScopeGuard,
}

fn push_error_scopes(device: &wgpu::Device) -> ErrorScopes {
    ErrorScopes {
        oom: device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
        internal: device.push_error_scope(wgpu::ErrorFilter::Internal),
        validation: device.push_error_scope(wgpu::ErrorFilter::Validation),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn pop_error_scopes(scopes: ErrorScopes) -> Option<String> {
    let validation = pollster::block_on(scopes.validation.pop());
    let internal = pollster::block_on(scopes.internal.pop());
    let oom = pollster::block_on(scopes.oom.pop());
    validation.or(internal).or(oom).map(|err| err.to_string())
}

#[cfg(target_arch = "wasm32")]
fn pop_error_scopes(scopes: ErrorScopes) -> Option<String> {
    drop(scopes.validation.pop());
    drop(scopes.internal.pop());
    drop(scopes.oom.pop());
    None
}

fn checked_buffer_slice(
    buf: &wgpu::Buffer,
    offset: u64,
    size: Option<u64>,
) -> Result<wgpu::BufferSlice<'_>, String> {
    let total = buf.size();
    if offset > total {
        return Err(format!(
            "buffer slice offset {offset} exceeds buffer size {total}"
        ));
    }
    match size {
        Some(len) => {
            let end = offset
                .checked_add(len)
                .ok_or_else(|| format!("buffer slice range overflow: {offset} + {len}"))?;
            if end > total {
                return Err(format!(
                    "buffer slice {offset}..{end} exceeds buffer size {total}"
                ));
            }
            Ok(buf.slice(offset..end))
        }
        None => Ok(buf.slice(offset..)),
    }
}

fn scoped<T>(device: &wgpu::Device, f: impl FnOnce() -> T) -> (T, Option<String>) {
    let scopes = push_error_scopes(device);
    let value = f();
    let err = pop_error_scopes(scopes);
    (value, err)
}

fn decode_bytes(
    data: Option<Vec<u8>>,
    data_base64: Option<String>,
) -> Result<Option<Vec<u8>>, String> {
    if let Some(b64) = data_base64 {
        BASE64
            .decode(b64)
            .map(Some)
            .map_err(|e| format!("invalid base64 payload: {e}"))
    } else {
        Ok(data)
    }
}

fn parse_buffer_usages(usages: &[String]) -> wgpu::BufferUsages {
    let mut flags = wgpu::BufferUsages::empty();
    for u in usages {
        match u.as_str() {
            "vertex" => flags |= wgpu::BufferUsages::VERTEX,
            "index" => flags |= wgpu::BufferUsages::INDEX,
            "uniform" => flags |= wgpu::BufferUsages::UNIFORM,
            "storage" => flags |= wgpu::BufferUsages::STORAGE,
            "copySrc" => flags |= wgpu::BufferUsages::COPY_SRC,
            "copyDst" => flags |= wgpu::BufferUsages::COPY_DST,
            "mapRead" => flags |= wgpu::BufferUsages::MAP_READ,
            "mapWrite" => flags |= wgpu::BufferUsages::MAP_WRITE,
            "indirect" => flags |= wgpu::BufferUsages::INDIRECT,
            _ => {}
        }
    }
    flags
}

fn parse_texture_usages(usages: &[String]) -> wgpu::TextureUsages {
    let mut flags = wgpu::TextureUsages::empty();
    for u in usages {
        match u.as_str() {
            "textureBinding" => flags |= wgpu::TextureUsages::TEXTURE_BINDING,
            "storageBinding" => flags |= wgpu::TextureUsages::STORAGE_BINDING,
            "renderAttachment" => flags |= wgpu::TextureUsages::RENDER_ATTACHMENT,
            "copySrc" => flags |= wgpu::TextureUsages::COPY_SRC,
            "copyDst" => flags |= wgpu::TextureUsages::COPY_DST,
            _ => {}
        }
    }
    flags
}

fn parse_texture_format(format: Option<&str>) -> (wgpu::TextureFormat, u32) {
    match format {
        Some("rgba8unorm-srgb") => (wgpu::TextureFormat::Rgba8UnormSrgb, 4),
        Some("bgra8unorm") => (wgpu::TextureFormat::Bgra8Unorm, 4),
        Some("bgra8unorm-srgb") => (wgpu::TextureFormat::Bgra8UnormSrgb, 4),
        Some("depth32float") => (wgpu::TextureFormat::Depth32Float, 4),
        Some("r8unorm") => (wgpu::TextureFormat::R8Unorm, 1),
        Some("rgba16float") => (wgpu::TextureFormat::Rgba16Float, 8),
        Some("rgba32float") => (wgpu::TextureFormat::Rgba32Float, 16),
        _ => (wgpu::TextureFormat::Rgba8Unorm, 4),
    }
}

fn parse_vertex_format(format: &str) -> wgpu::VertexFormat {
    match format {
        "float32" => wgpu::VertexFormat::Float32,
        "float32x2" => wgpu::VertexFormat::Float32x2,
        "float32x3" => wgpu::VertexFormat::Float32x3,
        "float32x4" => wgpu::VertexFormat::Float32x4,
        "uint32" => wgpu::VertexFormat::Uint32,
        "uint32x2" => wgpu::VertexFormat::Uint32x2,
        "uint32x3" => wgpu::VertexFormat::Uint32x3,
        "uint32x4" => wgpu::VertexFormat::Uint32x4,
        "sint32" => wgpu::VertexFormat::Sint32,
        "unorm8x4" => wgpu::VertexFormat::Unorm8x4,
        _ => wgpu::VertexFormat::Float32x3,
    }
}

fn parse_topology(topology: Option<&str>) -> wgpu::PrimitiveTopology {
    match topology {
        Some("triangle-strip") => wgpu::PrimitiveTopology::TriangleStrip,
        Some("line-list") => wgpu::PrimitiveTopology::LineList,
        Some("line-strip") => wgpu::PrimitiveTopology::LineStrip,
        Some("point-list") => wgpu::PrimitiveTopology::PointList,
        _ => wgpu::PrimitiveTopology::TriangleList,
    }
}

fn parse_compare_function(cmp: Option<&str>) -> wgpu::CompareFunction {
    match cmp {
        Some("never") => wgpu::CompareFunction::Never,
        Some("equal") => wgpu::CompareFunction::Equal,
        Some("less-equal") => wgpu::CompareFunction::LessEqual,
        Some("greater") => wgpu::CompareFunction::Greater,
        Some("not-equal") => wgpu::CompareFunction::NotEqual,
        Some("greater-equal") => wgpu::CompareFunction::GreaterEqual,
        Some("always") => wgpu::CompareFunction::Always,
        _ => wgpu::CompareFunction::Less,
    }
}

fn parse_address_mode(mode: Option<&str>) -> wgpu::AddressMode {
    match mode {
        Some("repeat") => wgpu::AddressMode::Repeat,
        Some("mirror-repeat") => wgpu::AddressMode::MirrorRepeat,
        _ => wgpu::AddressMode::ClampToEdge,
    }
}

fn parse_filter_mode(mode: Option<&str>) -> wgpu::FilterMode {
    match mode {
        Some("nearest") => wgpu::FilterMode::Nearest,
        _ => wgpu::FilterMode::Linear,
    }
}

fn parse_mipmap_filter(mode: Option<&str>) -> wgpu::MipmapFilterMode {
    match mode {
        Some("nearest") => wgpu::MipmapFilterMode::Nearest,
        _ => wgpu::MipmapFilterMode::Linear,
    }
}

/// Renders one offscreen frame into an RGBA8 texture and returns the tightly packed pixels.
#[cfg(not(target_arch = "wasm32"))]
pub fn render_offscreen_rgba(
    renderer: &mut GpuCanvasRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
) -> (Vec<u8>, Vec<crate::GpuEvent>) {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nsh-gpu-canvas-offscreen"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("nsh-gpu-canvas-offscreen-encoder"),
    });
    let mut events = Vec::new();
    {
        let mut frame = GpuFrame::new(crate::GpuFrameParts::new(
            device,
            queue,
            &view,
            format,
            (width, height),
            1.0,
            std::time::Duration::ZERO,
            &mut encoder,
            &mut events,
        ));
        renderer.render(&mut frame);
    }

    let bytes_per_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("nsh-gpu-canvas-readback"),
        size: u64::from(bytes_per_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .expect("map_async callback")
        .expect("map_async ok");
    let mapped = slice.get_mapped_range().expect("mapped readback range");
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height as usize {
        let start = row * bytes_per_row as usize;
        pixels.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
    }
    drop(mapped);
    readback.unmap();
    (pixels, events)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn f32_bytes(values: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn u32_bytes(values: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn custom_wgsl_vertex_and_fragment_renders_pixels() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let wgsl = r#"
@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(pos[idx], 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.2, 0.6, 1.0, 1.0);
}
"#;
        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "s".into(),
                wgsl: wgsl.into(),
            },
            GpuCommand::CreateRenderPipeline(RenderPipelineDesc {
                id: "p".into(),
                vertex_shader: "s".into(),
                vertex_entry: Some("vs_main".into()),
                fragment_shader: Some("s".into()),
                fragment_entry: Some("fs_main".into()),
                vertex_buffers: vec![],
                topology: None,
                cull_mode: None,
                front_face: None,
                depth_test: false,
                depth_write: false,
                depth_compare: None,
                blend: Some("none".into()),
                target_format: None,
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: None,
                passes: vec![PassDesc::Render {
                    clear_color: None,
                    clear_depth: None,
                    use_depth: false,
                    ops: vec![
                        RenderOp::SetPipeline { id: "p".into() },
                        RenderOp::Draw {
                            vertex_count: 3,
                            instance_count: 1,
                            first_vertex: 0,
                            first_instance: 0,
                        },
                    ],
                }],
            }),
        ]);

        let (pixels, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 16, 16);
        assert!(events.is_empty(), "unexpected errors: {events:?}");
        let center = ((8 * 16 + 8) * 4) as usize;
        assert!((pixels[center] as i32 - 51).abs() <= 2);
        assert!((pixels[center + 1] as i32 - 153).abs() <= 2);
        assert!((pixels[center + 2] as i32 - 255).abs() <= 2);
        assert_eq!(pixels[center + 3], 255);
    }

    #[test]
    fn custom_wgsl_compute_shader_transforms_storage_buffer() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let wgsl = r#"
@group(0) @binding(0) var<storage, read_write> data: array<u32>;

@compute @workgroup_size(4)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&data)) {
        data[i] = data[i] * data[i] + 1u;
    }
}
"#;
        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "cs".into(),
                wgsl: wgsl.into(),
            },
            GpuCommand::CreateBuffer {
                id: "buf".into(),
                size: 16,
                usage: vec!["storage".into(), "copySrc".into(), "copyDst".into()],
                data: Some(u32_bytes(&[2, 3, 4, 5])),
                data_base64: None,
            },
            GpuCommand::CreateComputePipeline {
                id: "cp".into(),
                shader: "cs".into(),
                entry: Some("main".into()),
            },
            GpuCommand::CreateBindGroup(BindGroupDesc {
                id: "bg".into(),
                pipeline: "cp".into(),
                pipeline_kind: Some("compute".into()),
                group_index: 0,
                entries: vec![BindGroupEntryDesc {
                    binding: 0,
                    buffer: Some("buf".into()),
                    offset: None,
                    size: None,
                    texture: None,
                    sampler: None,
                }],
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: None,
                passes: vec![PassDesc::Compute {
                    ops: vec![
                        ComputeOp::SetPipeline { id: "cp".into() },
                        ComputeOp::SetBindGroup {
                            index: 0,
                            id: "bg".into(),
                        },
                        ComputeOp::Dispatch { x: 1, y: 1, z: 1 },
                    ],
                }],
            }),
        ]);

        let (_, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 4, 4);
        assert!(events.is_empty(), "unexpected errors: {events:?}");

        let src = renderer.buffer("buf").expect("storage buffer exists");
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compute-readback"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        enc.copy_buffer_to_buffer(src, 0, &readback, 0, 16);
        queue.submit([enc.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().expect("mapped compute readback");
        let out: Vec<u32> = mapped
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(out, vec![5, 10, 17, 26]);
    }

    #[test]
    fn invalid_wgsl_is_caught_by_error_scope_without_crashing_host() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "broken".into(),
                wgsl: "@vertex fn nope( -> @builtin(position) vec4<f32> { this is not wgsl }"
                    .into(),
            },
            GpuCommand::CreateRenderPipeline(RenderPipelineDesc {
                id: "broken_pipe".into(),
                vertex_shader: "broken".into(),
                vertex_entry: Some("nope".into()),
                fragment_shader: None,
                fragment_entry: None,
                vertex_buffers: vec![],
                topology: None,
                cull_mode: None,
                front_face: None,
                depth_test: false,
                depth_write: false,
                depth_compare: None,
                blend: None,
                target_format: None,
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: None,
                passes: vec![],
            }),
        ]);

        let (_, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 8, 8);
        assert!(
            events.iter().any(|e| &*e.name == "error"
                && e.data.get("command").and_then(JsonValue::as_str) == Some("createShaderModule")),
            "expected createShaderModule error event, got: {events:?}"
        );

        // A valid shader submitted afterwards on the same device must still succeed.
        renderer.enqueue([GpuCommand::CreateShaderModule {
            id: "good".into(),
            wgsl: "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0, 0.0, 0.0, 1.0); } @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }".into(),
        }]);
        let (_, events2) = render_offscreen_rgba(&mut renderer, &device, &queue, 8, 8);
        assert!(
            events2.is_empty(),
            "expected clean recovery, got: {events2:?}"
        );
    }

    #[test]
    fn depth32float_occlusion_keeps_near_triangle_over_later_far_triangle() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let wgsl = r#"
struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec3<f32>,
}
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
}
@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = vec4<f32>(v.pos, 1.0);
    out.color = v.color;
    return out;
}
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;
        // First triangle: near (z = 0.2), bright red.
        // Second triangle: far (z = 0.8), bright green, drawn AFTER near triangle.
        let vertices = f32_bytes(&[
            // Near red fullscreen triangle
            -1.0, -1.0, 0.2, 1.0, 0.0, 0.0, 3.0, -1.0, 0.2, 1.0, 0.0, 0.0, -1.0, 3.0, 0.2, 1.0, 0.0,
            0.0, // Far green fullscreen triangle
            -1.0, -1.0, 0.8, 0.0, 1.0, 0.0, 3.0, -1.0, 0.8, 0.0, 1.0, 0.0, -1.0, 3.0, 0.8, 0.0,
            1.0, 0.0,
        ]);

        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "depth_s".into(),
                wgsl: wgsl.into(),
            },
            GpuCommand::CreateBuffer {
                id: "vb".into(),
                size: vertices.len() as u64,
                usage: vec!["vertex".into()],
                data: Some(vertices),
                data_base64: None,
            },
            GpuCommand::CreateRenderPipeline(RenderPipelineDesc {
                id: "depth_p".into(),
                vertex_shader: "depth_s".into(),
                vertex_entry: Some("vs_main".into()),
                fragment_shader: Some("depth_s".into()),
                fragment_entry: Some("fs_main".into()),
                vertex_buffers: vec![VertexBufferLayoutDesc {
                    array_stride: 24,
                    step_mode: None,
                    attributes: vec![
                        VertexAttributeDesc {
                            format: "float32x3".into(),
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttributeDesc {
                            format: "float32x3".into(),
                            offset: 12,
                            shader_location: 1,
                        },
                    ],
                }],
                topology: None,
                cull_mode: None,
                front_face: None,
                depth_test: true,
                depth_write: true,
                depth_compare: Some("less".into()),
                blend: Some("none".into()),
                target_format: None,
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: Some(1.0),
                passes: vec![PassDesc::Render {
                    clear_color: None,
                    clear_depth: Some(1.0),
                    use_depth: true,
                    ops: vec![
                        RenderOp::SetPipeline {
                            id: "depth_p".into(),
                        },
                        RenderOp::SetVertexBuffer {
                            slot: 0,
                            id: "vb".into(),
                            offset: 0,
                            size: None,
                        },
                        RenderOp::Draw {
                            vertex_count: 6,
                            instance_count: 1,
                            first_vertex: 0,
                            first_instance: 0,
                        },
                    ],
                }],
            }),
        ]);

        let (pixels, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 16, 16);
        assert!(events.is_empty(), "unexpected errors: {events:?}");
        let center = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(pixels[center], 255, "near red triangle must win depth test");
        assert_eq!(pixels[center + 1], 0, "far green triangle must be occluded");
        assert_eq!(pixels[center + 2], 0);
        assert_eq!(pixels[center + 3], 255);
    }

    #[test]
    fn out_of_bounds_buffer_slice_and_overflow_draw_report_error_without_panic() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let wgsl = r#"
@vertex
fn vs_main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> {
    return vec4<f32>(p, 0.0, 1.0);
}
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 1.0, 1.0, 1.0);
}
"#;
        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "s".into(),
                wgsl: wgsl.into(),
            },
            GpuCommand::CreateBuffer {
                id: "vb".into(),
                size: 16,
                usage: vec!["vertex".into()],
                data: Some(vec![0u8; 16]),
                data_base64: None,
            },
            GpuCommand::CreateBuffer {
                id: "ib".into(),
                size: 12,
                usage: vec!["index".into()],
                data: Some(vec![0u8; 12]),
                data_base64: None,
            },
            GpuCommand::CreateRenderPipeline(RenderPipelineDesc {
                id: "p".into(),
                vertex_shader: "s".into(),
                vertex_entry: Some("vs_main".into()),
                fragment_shader: Some("s".into()),
                fragment_entry: Some("fs_main".into()),
                vertex_buffers: vec![VertexBufferLayoutDesc {
                    array_stride: 8,
                    step_mode: None,
                    attributes: vec![VertexAttributeDesc {
                        format: "float32x2".into(),
                        offset: 0,
                        shader_location: 0,
                    }],
                }],
                topology: None,
                cull_mode: None,
                front_face: None,
                depth_test: false,
                depth_write: false,
                depth_compare: None,
                blend: Some("none".into()),
                target_format: None,
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: None,
                passes: vec![PassDesc::Render {
                    clear_color: None,
                    clear_depth: None,
                    use_depth: false,
                    ops: vec![
                        RenderOp::SetPipeline { id: "p".into() },
                        // Out-of-bounds vertex slice + u64 overflow index slice + u32 draw overflow.
                        RenderOp::SetVertexBuffer {
                            slot: 0,
                            id: "vb".into(),
                            offset: 8,
                            size: Some(64),
                        },
                        RenderOp::SetIndexBuffer {
                            id: "ib".into(),
                            format: Some("uint32".into()),
                            offset: u64::MAX - 2,
                            size: Some(16),
                        },
                        RenderOp::Draw {
                            vertex_count: 10,
                            instance_count: 1,
                            first_vertex: u32::MAX - 2,
                            first_instance: 0,
                        },
                        RenderOp::DrawIndexed {
                            index_count: 10,
                            instance_count: 1,
                            first_index: u32::MAX - 2,
                            base_vertex: 0,
                            first_instance: 0,
                        },
                    ],
                }],
            }),
        ]);

        let (_, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 8, 8);
        let msgs: Vec<String> = events
            .iter()
            .filter(|e| &*e.name == "error")
            .filter_map(|e| {
                e.data
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
            })
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("exceeds buffer size")),
            "expected bounds error, got: {msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("overflow")),
            "expected overflow error, got: {msgs:?}"
        );
    }

    #[test]
    fn deferred_encoder_finish_validation_error_is_caught_and_emitted_to_on_error() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        // Pipeline requires bind group 0, but the render pass omits setBindGroup before draw.
        // wgpu-core validates missing bind groups at encoder.finish() / pass end.
        let wgsl = r#"
@group(0) @binding(0) var<uniform> color: vec4<f32>;

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(pos[idx], 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return color;
}
"#;
        let mut renderer = GpuCanvasRenderer::new();
        renderer.enqueue([
            GpuCommand::CreateShaderModule {
                id: "need_bg".into(),
                wgsl: wgsl.into(),
            },
            GpuCommand::CreateRenderPipeline(RenderPipelineDesc {
                id: "need_bg_pipe".into(),
                vertex_shader: "need_bg".into(),
                vertex_entry: Some("vs_main".into()),
                fragment_shader: Some("need_bg".into()),
                fragment_entry: Some("fs_main".into()),
                vertex_buffers: vec![],
                topology: None,
                cull_mode: None,
                front_face: None,
                depth_test: false,
                depth_write: false,
                depth_compare: None,
                blend: Some("none".into()),
                target_format: None,
            }),
            GpuCommand::SubmitFrame(FrameDesc {
                clear_color: Some([0.0, 0.0, 0.0, 1.0]),
                clear_depth: None,
                passes: vec![PassDesc::Render {
                    clear_color: None,
                    clear_depth: None,
                    use_depth: false,
                    ops: vec![
                        RenderOp::SetPipeline {
                            id: "need_bg_pipe".into(),
                        },
                        RenderOp::Draw {
                            vertex_count: 3,
                            instance_count: 1,
                            first_vertex: 0,
                            first_instance: 0,
                        },
                    ],
                }],
            }),
        ]);

        let (_, events) = render_offscreen_rgba(&mut renderer, &device, &queue, 8, 8);
        assert!(
            events.iter().any(|e| &*e.name == "error"
                && e.data.get("command").and_then(JsonValue::as_str) == Some("submitFrame")),
            "expected deferred submitFrame validation error event, got: {events:?}"
        );
    }
}
