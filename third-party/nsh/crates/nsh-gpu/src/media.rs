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

use nsh_core::JsonValue;

use crate::{GpuContext, GpuFrame, GpuRenderer, GpuWaker};

/// One tightly packed RGBA8 frame. A generation identifies its pixels within a track.
#[non_exhaustive]
pub struct MediaFrame<B> {
    width: u32,
    height: u32,
    generation: u64,
    rgba: B,
}

impl<B: AsRef<[u8]>> MediaFrame<B> {
    /// Keeps the producer's buffer until the upload is enqueued.
    pub fn new(width: u32, height: u32, generation: u64, rgba: B) -> Self {
        Self {
            width,
            height,
            generation,
            rgba,
        }
    }
}

/// A renderer for `MediaSurface`. The returned reader owns the subscription
/// until the track changes or the view goes away. Wake it when a frame arrives
/// or the track ends, and return `None` to clear the view.
pub fn media_renderer<S, B>(
    listen: impl Fn(&str, GpuWaker) -> S + Send + 'static,
) -> impl GpuRenderer
where
    S: Fn() -> Option<MediaFrame<B>> + Send + 'static,
    B: AsRef<[u8]>,
{
    Media {
        listen,
        track: None,
        waker: None,
        subscription: None,
        cover: false,
        mirror: false,
        pipeline: None,
        image: None,
    }
}

struct Media<F, S> {
    listen: F,
    track: Option<String>,
    waker: Option<GpuWaker>,
    subscription: Option<S>,
    cover: bool,
    mirror: bool,
    pipeline: Option<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    image: Option<Image>,
}

impl<F, S, B> GpuRenderer for Media<F, S>
where
    F: Fn(&str, GpuWaker) -> S + Send + 'static,
    S: Fn() -> Option<MediaFrame<B>> + Send + 'static,
    B: AsRef<[u8]>,
{
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        self.waker = Some(cx.waker());
        self.pipeline = None;
        self.subscribe();
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "trackId" => {
                let id = value.and_then(JsonValue::as_str).filter(|s| !s.is_empty());
                if self.track.as_deref() != id {
                    self.track = id.map(str::to_owned);
                    self.subscribe();
                }
            }
            "fit" => self.cover = value.and_then(JsonValue::as_str) == Some("cover"),
            "mirror" => self.mirror = value.and_then(JsonValue::as_bool) == Some(true),
            _ => {}
        }
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        self.update(frame);
        let target = frame.target().clone();
        let mut pass = frame
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("MediaSurface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        if let (Some((_, pipeline)), Some(image)) = (&self.pipeline, &self.image) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &image.bindings, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}

impl<F: Fn(&str, GpuWaker) -> S, S> Media<F, S> {
    fn subscribe(&mut self) {
        self.image = None;
        self.subscription = self
            .track
            .as_deref()
            .zip(self.waker.as_ref())
            .map(|(track, wake)| (self.listen)(track, wake.clone()));
    }

    fn update<B: AsRef<[u8]>>(&mut self, frame: &GpuFrame<'_>)
    where
        S: Fn() -> Option<MediaFrame<B>>,
    {
        let Some(src) = self.subscription.as_ref().and_then(|latest| latest()) else {
            self.image = None;
            return;
        };
        let format = frame.format();
        if self.pipeline.take_if(|(old, _)| *old != format).is_some() {
            self.image = None;
        }
        let (_, pipeline) = self
            .pipeline
            .get_or_insert_with(|| (format, pipeline(frame.device(), format)));
        let (width, height) = (src.width, src.height);
        self.image
            .take_if(|image| image.texture.width() != width || image.texture.height() != height);
        if self.image.is_none() {
            let limit = frame.device().limits().max_texture_dimension_2d;
            if width == 0 || height == 0 || width.max(height) > limit {
                log::warn!(
                    "MediaSurface: invalid texture size {width}x{height} (device limit {limit})"
                );
                return;
            }
        }
        let image = self
            .image
            .get_or_insert_with(|| Image::new(frame.device(), pipeline, width, height));
        if image.generation != Some(src.generation) {
            frame.queue().write_texture(
                image.texture.as_image_copy(),
                src.rgba.as_ref(),
                wgpu::TexelCopyBufferLayout {
                    bytes_per_row: Some(4 * width),
                    ..Default::default()
                },
                image.texture.size(),
            );
            image.generation = Some(src.generation);
        }
        let x = width as f32 / frame.width() as f32;
        let y = height as f32 / frame.height() as f32;
        let divisor = if self.cover { x.min(y) } else { x.max(y) };
        let scale = [if self.mirror { -x } else { x } / divisor, y / divisor];
        if image.scale != scale {
            frame.queue().write_buffer(
                &image.uniform,
                0,
                scale.map(f32::to_ne_bytes).as_flattened(),
            );
            image.scale = scale;
        }
    }
}

struct Image {
    texture: wgpu::Texture,
    generation: Option<u64>,
    uniform: wgpu::Buffer,
    scale: [f32; 2],
    bindings: wgpu::BindGroup,
}

impl Image {
    fn new(
        device: &wgpu::Device,
        pipeline: &wgpu::RenderPipeline,
        width: u32,
        height: u32,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("MediaSurface"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("MediaSurface scale"),
            size: 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("MediaSurface"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        Self {
            texture,
            generation: None,
            uniform,
            scale: [0.0; 2],
            bindings,
        }
    }
}

fn pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("MediaSurface"),
        source: wgpu::ShaderSource::Wgsl(
            r#"
            @group(0) @binding(0) var image: texture_2d<f32>;
            @group(0) @binding(1) var filtering: sampler;
            @group(0) @binding(2) var<uniform> scale: vec2f;

            struct Vertex {
                @builtin(position) position: vec4f,
                @location(0) uv: vec2f,
            }

            @vertex fn vertex(@builtin(vertex_index) i: u32) -> Vertex {
                let uv = vec2f(f32(i & 1u), f32(i >> 1u));
                let pos = (uv - 0.5) * vec2f(2.0, -2.0) * scale;
                return Vertex(vec4f(pos, 0.0, 1.0), uv);
            }

            @fragment fn fragment(input: Vertex) -> @location(0) vec4f {
                let rgba = textureSample(image, filtering, input.uv);
                return vec4f(rgba.rgb * rgba.a, rgba.a);
            }
        "#
            .into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("MediaSurface"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}
