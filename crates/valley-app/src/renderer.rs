//! Custom `wgpu` 3D pipeline rendered inside egui via `egui_wgpu::CallbackTrait`.
//!
//! Renders into an offscreen 4x MSAA colour target + `Depth32Float` depth buffer
//! (sized cleanly to the viewport rect), resolves to a single-sample texture, and
//! blits directly into egui's render pass with zero stretching or UI bleed.

use std::sync::Arc;

use bytemuck::cast_slice;
use eframe::egui::PaintCallbackInfo;
use eframe::egui_wgpu::{CallbackResources, CallbackTrait, RenderState, ScreenDescriptor};
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt;
use glam::{Mat4, Quat, Vec3};
use valley_core::view::PlaceKind;

use crate::camera::Camera;
use crate::geometry::{
    INSTANCE_FLOATS, LINE_FLOATS_PER_VERT, MODEL_FLOATS_PER_VERT, ModelMeshData,
    TERRAIN_FLOATS_PER_VERT, build_terrain_vertices, mesh_berry_thicket, mesh_birch_tree,
    mesh_flame, mesh_hazel_thicket, mesh_hearth, mesh_hut_log, mesh_marker, mesh_nut_store,
    mesh_person, mesh_pine_tree, mesh_ring, mesh_stone_outcrop, push_instance, push_line_segment,
};
use crate::season::{atmosphere_at, group_rgb_f32};
use crate::snapshot::{LiveSnapshot, PersonSnap, StaticWorld};

const MSAA_SAMPLES: u32 = 4;
const UNIFORM_FLOATS: usize = 16 + 4 * 7 + 4 * 8; // mat4 + 7 vec4 + 8 fire vec4 = 76 floats (304 B)
const MESH_COUNT: usize = 12;

#[repr(usize)]
#[derive(Clone, Copy)]
enum MeshSlot {
    Berry = 0,
    Hazel = 1,
    Pine = 2,
    Birch = 3,
    Outcrop = 4,
    HutLog = 5,
    Hearth = 6,
    Flame = 7,
    NutStore = 8,
    Person = 9,
    Marker = 10,
    Ring = 11,
}

struct GpuMesh {
    vb: wgpu::Buffer,
    vert_count: u32,
}

struct OffscreenTargets {
    width: u32,
    height: u32,
    _msaa_color: wgpu::Texture,
    msaa_color_view: wgpu::TextureView,
    _resolve_color: wgpu::Texture,
    resolve_color_view: wgpu::TextureView,
    _depth: wgpu::Texture,
    depth_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
}

pub struct ValleyGpuState {
    target_format: wgpu::TextureFormat,
    uniform_buf: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    terrain_pipeline: wgpu::RenderPipeline,
    instanced_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    blit_layout: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    meshes: [GpuMesh; MESH_COUNT],
    terrain_vb: Option<wgpu::Buffer>,
    terrain_vert_count: u32,
    loaded_run_id: u64,
    instance_vb: wgpu::Buffer,
    instance_cap_bytes: u64,
    line_vb: wgpu::Buffer,
    line_cap_bytes: u64,
    offscreen: Option<OffscreenTargets>,
}

/// CPU-prepared frame payload handed to `ValleySceneCallback`.
pub struct FrameDrawData {
    pub run_id: u64,
    pub terrain_upload: Option<Arc<Vec<f32>>>,
    pub uniforms: [f32; UNIFORM_FLOATS],
    pub clear_color: [f64; 3],
    pub instances: Vec<f32>,
    pub mesh_ranges: [(u32, u32); MESH_COUNT], // (first_instance, count)
    pub line_verts: Vec<f32>,
    pub line_vert_count: u32,
}

impl ValleyGpuState {
    pub fn new(render_state: &RenderState) -> Self {
        let device = &render_state.device;
        let target_format = render_state.target_format;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("valley-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("valley.wgsl").into()),
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("valley-uniforms"),
            size: (UNIFORM_FLOATS * std::mem::size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("valley-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("valley-uniform-bg"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let scene_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("valley-scene-layout"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });

        let model_vert_layout = wgpu::VertexBufferLayout {
            array_stride: (MODEL_FLOATS_PER_VERT * 4) as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 24,
                    shader_location: 2,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32,
                    offset: 36,
                    shader_location: 3,
                },
            ],
        };

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: (INSTANCE_FLOATS * 4) as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 0,
                    shader_location: 4,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 16,
                    shader_location: 5,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 32,
                    shader_location: 6,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 48,
                    shader_location: 7,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 64,
                    shader_location: 8,
                },
            ],
        };

        let terrain_vert_layout = wgpu::VertexBufferLayout {
            array_stride: (TERRAIN_FLOATS_PER_VERT * 4) as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: model_vert_layout.attributes,
        };

        let line_vert_layout = wgpu::VertexBufferLayout {
            array_stride: (LINE_FLOATS_PER_VERT * 4) as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 12,
                    shader_location: 1,
                },
            ],
        };

        let depth_stencil = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });

        let terrain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("valley-terrain-pipeline"),
            layout: Some(&scene_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain"),
                buffers: &[Some(terrain_vert_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_terrain"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: depth_stencil.clone(),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let instanced_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("valley-instanced-pipeline"),
            layout: Some(&scene_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_instanced"),
                buffers: &[Some(model_vert_layout), Some(instance_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_instanced"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil,
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("valley-line-pipeline"),
            layout: Some(&scene_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_line"),
                buffers: &[Some(line_vert_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_line"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("valley-blit-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blit_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("valley-blit-pipe-layout"),
            bind_group_layouts: &[Some(&blit_layout)],
            immediate_size: 0,
        });

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("valley-blit-pipeline"),
            layout: Some(&blit_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_blit"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("valley-blit-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let upload = |label: &str, data: ModelMeshData| -> GpuMesh {
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: cast_slice(&data.floats),
                usage: wgpu::BufferUsages::VERTEX,
            });
            GpuMesh {
                vb,
                vert_count: data.vertex_count(),
            }
        };

        let meshes = [
            upload("mesh-berry", mesh_berry_thicket()),
            upload("mesh-hazel", mesh_hazel_thicket()),
            upload("mesh-pine", mesh_pine_tree()),
            upload("mesh-birch", mesh_birch_tree()),
            upload("mesh-outcrop", mesh_stone_outcrop()),
            upload("mesh-hut-log", mesh_hut_log()),
            upload("mesh-hearth", mesh_hearth()),
            upload("mesh-flame", mesh_flame()),
            upload("mesh-nut-store", mesh_nut_store()),
            upload("mesh-person", mesh_person()),
            upload("mesh-marker", mesh_marker()),
            upload("mesh-ring", mesh_ring()),
        ];

        let init_inst_bytes = 64 * 1024;
        let instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("valley-instances"),
            size: init_inst_bytes,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let init_line_bytes = 32 * 1024;
        let line_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("valley-lines"),
            size: init_line_bytes,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            target_format,
            uniform_buf,
            uniform_bind_group,
            terrain_pipeline,
            instanced_pipeline,
            line_pipeline,
            blit_pipeline,
            blit_layout,
            blit_sampler,
            meshes,
            terrain_vb: None,
            terrain_vert_count: 0,
            loaded_run_id: 0,
            instance_vb,
            instance_cap_bytes: init_inst_bytes,
            line_vb,
            line_cap_bytes: init_line_bytes,
            offscreen: None,
        }
    }

    fn ensure_offscreen(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self
            .offscreen
            .as_ref()
            .is_some_and(|o| o.width == w && o.height == h)
        {
            return;
        }
        let msaa_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("valley-msaa-color"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_color_view = msaa_color.create_view(&Default::default());

        let resolve_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("valley-resolve-color"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let resolve_color_view = resolve_color.create_view(&Default::default());

        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("valley-depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&Default::default());

        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("valley-blit-bg"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve_color_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
            ],
        });

        self.offscreen = Some(OffscreenTargets {
            width: w,
            height: h,
            _msaa_color: msaa_color,
            msaa_color_view,
            _resolve_color: resolve_color,
            resolve_color_view,
            _depth: depth,
            depth_view,
            blit_bind_group,
        });
    }
}

/// Wrapper callback carrying viewport pixel dimensions so `prepare` resizes & renders the
/// offscreen 4x MSAA + `Depth32Float` pass right onto `egui_encoder` before egui draws.
pub struct SizedValleyCallback {
    pub width_px: u32,
    pub height_px: u32,
    pub data: Arc<FrameDrawData>,
}

impl CallbackTrait for SizedValleyCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = callback_resources.get_mut::<ValleyGpuState>() else {
            return Vec::new();
        };

        gpu.ensure_offscreen(device, self.width_px, self.height_px);

        if gpu.loaded_run_id != self.data.run_id
            && let Some(verts) = &self.data.terrain_upload
            && !verts.is_empty()
        {
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("valley-terrain-vb"),
                contents: cast_slice(verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            gpu.terrain_vb = Some(vb);
            gpu.terrain_vert_count = (verts.len() / TERRAIN_FLOATS_PER_VERT) as u32;
            gpu.loaded_run_id = self.data.run_id;
        }

        queue.write_buffer(&gpu.uniform_buf, 0, cast_slice(&self.data.uniforms));

        let inst_bytes: &[u8] = cast_slice(&self.data.instances);
        if !inst_bytes.is_empty() {
            if inst_bytes.len() as u64 > gpu.instance_cap_bytes {
                let new_cap = (inst_bytes.len() as u64).next_power_of_two().max(64 * 1024);
                gpu.instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("valley-instances"),
                    size: new_cap,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.instance_cap_bytes = new_cap;
            }
            queue.write_buffer(&gpu.instance_vb, 0, inst_bytes);
        }

        let line_bytes: &[u8] = cast_slice(&self.data.line_verts);
        if !line_bytes.is_empty() {
            if line_bytes.len() as u64 > gpu.line_cap_bytes {
                let new_cap = (line_bytes.len() as u64).next_power_of_two().max(32 * 1024);
                gpu.line_vb = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("valley-lines"),
                    size: new_cap,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.line_cap_bytes = new_cap;
            }
            queue.write_buffer(&gpu.line_vb, 0, line_bytes);
        }

        let Some(offscreen) = &gpu.offscreen else {
            return Vec::new();
        };

        let clear = wgpu::Color {
            r: self.data.clear_color[0],
            g: self.data.clear_color[1],
            b: self.data.clear_color[2],
            a: 1.0,
        };

        {
            let mut rpass = egui_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("valley-3d-offscreen-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &offscreen.msaa_color_view,
                    depth_slice: None,
                    resolve_target: Some(&offscreen.resolve_color_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &offscreen.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            rpass.set_bind_group(0, &gpu.uniform_bind_group, &[]);

            if let Some(tvb) = &gpu.terrain_vb
                && gpu.terrain_vert_count > 0
            {
                rpass.set_pipeline(&gpu.terrain_pipeline);
                rpass.set_vertex_buffer(0, tvb.slice(..));
                rpass.draw(0..gpu.terrain_vert_count, 0..1);
            }

            if !inst_bytes.is_empty() {
                rpass.set_pipeline(&gpu.instanced_pipeline);
                rpass.set_vertex_buffer(1, gpu.instance_vb.slice(..));
                for (slot, &(first, count)) in self.data.mesh_ranges.iter().enumerate() {
                    if count == 0 {
                        continue;
                    }
                    let mesh = &gpu.meshes[slot];
                    rpass.set_vertex_buffer(0, mesh.vb.slice(..));
                    rpass.draw(0..mesh.vert_count, first..first + count);
                }
            }

            if self.data.line_vert_count >= 2 {
                rpass.set_pipeline(&gpu.line_pipeline);
                rpass.set_vertex_buffer(0, gpu.line_vb.slice(..));
                rpass.draw(0..self.data.line_vert_count, 0..1);
            }
        }

        Vec::new()
    }

    fn paint(
        &self,
        info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        let Some(gpu) = callback_resources.get::<ValleyGpuState>() else {
            return;
        };
        let Some(offscreen) = &gpu.offscreen else {
            return;
        };
        let vp = info.viewport_in_pixels();
        if vp.width_px <= 0 || vp.height_px <= 0 {
            return;
        }
        render_pass.set_pipeline(&gpu.blit_pipeline);
        render_pass.set_bind_group(0, &offscreen.blit_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

/// Build an interpolated world position for a living person at `display_minute`.
pub fn interpolated_person_pos(
    person: &PersonSnap,
    all_persons: &[PersonSnap],
    display_minute: f64,
    allow_smooth: bool,
) -> Vec3 {
    if let Some(carrier_id) = person.carried_by
        && let Some(carrier) = all_persons.iter().find(|p| p.id == carrier_id)
    {
        let cpos = if allow_smooth
            && let Some(r) = &carrier.route
            && let Some(pt) = r.sample(display_minute)
        {
            Vec3::from_array(pt)
        } else {
            Vec3::from_array(carrier.world_pos)
        };
        // Position carried child snugly on the carrier's side/hip.
        return cpos + Vec3::new(0.45, 0.52, -0.22);
    }
    if allow_smooth
        && let Some(r) = &person.route
        && let Some(pt) = r.sample(display_minute)
    {
        return Vec3::from_array(pt);
    }
    Vec3::from_array(person.world_pos)
}

/// Build the complete per-frame GPU uniform + instance + line payload.
#[allow(clippy::too_many_arguments)]
pub fn build_frame_data(
    world: &StaticWorld,
    terrain_upload: Option<Arc<Vec<f32>>>,
    snap: &LiveSnapshot,
    camera: &Camera,
    aspect: f32,
    display_minute: f64,
    fast_mode: bool,
    followed_id: Option<usize>,
    time_sec: f32,
    target_is_srgb: bool,
) -> FrameDrawData {
    let atmo = atmosphere_at(world.sky, display_minute);
    let vp = camera.view_proj(aspect);
    let eye = camera.eye();
    let sun_dir = atmo.sun.direction_world();

    // Collect up to 8 closest lit campfires for warm local night glow.
    let mut fires: Vec<(f32, Vec3, f32)> = snap
        .groups
        .iter()
        .filter(|g| g.fire_lit)
        .map(|g| {
            let p = Vec3::from_array(g.flag_pos) + Vec3::new(0.0, 0.9, 0.0);
            let flicker = 0.92 + 0.16 * (time_sec * 6.0 + g.id as f32 * 1.7).sin();
            (p.distance_squared(eye), p, flicker)
        })
        .collect();
    fires.sort_by(|a, b| a.0.total_cmp(&b.0));
    fires.truncate(8);

    let mut uniforms = [0.0_f32; UNIFORM_FLOATS];
    uniforms[0..16].copy_from_slice(&vp.to_cols_array());
    uniforms[16..20].copy_from_slice(&[eye.x, eye.y, eye.z, time_sec]);
    uniforms[20..24].copy_from_slice(&[sun_dir.x, sun_dir.y, sun_dir.z, atmo.sun_intensity]);
    let fog_density = (0.000072 + 0.000065 * (1.0 - atmo.sun.light)).clamp(0.00005, 0.00022);
    uniforms[24..28].copy_from_slice(&[
        atmo.sun_color[0],
        atmo.sun_color[1],
        atmo.sun_color[2],
        fog_density,
    ]);
    let encode_srgb = if target_is_srgb { 0.0 } else { 1.0 };
    uniforms[28..32].copy_from_slice(&[
        atmo.sky_color[0],
        atmo.sky_color[1],
        atmo.sky_color[2],
        encode_srgb,
    ]);
    uniforms[32..36].copy_from_slice(&[
        atmo.ambient_sky[0],
        atmo.ambient_sky[1],
        atmo.ambient_sky[2],
        1.0,
    ]);
    uniforms[36..40].copy_from_slice(&[
        atmo.ambient_ground[0],
        atmo.ambient_ground[1],
        atmo.ambient_ground[2],
        atmo.sun.light,
    ]);
    uniforms[40..44].copy_from_slice(&[
        atmo.grass_tint[0],
        atmo.grass_tint[1],
        atmo.grass_tint[2],
        fires.len() as f32,
    ]);
    for (i, &(_, pos, inten)) in fires.iter().enumerate() {
        let base = 44 + i * 4;
        uniforms[base..base + 4].copy_from_slice(&[pos.x, pos.y, pos.z, 1.35 * inten]);
    }

    // Group instances per mesh slot so each mesh draws in one single instanced draw call!
    let mut buckets: [Vec<f32>; MESH_COUNT] = std::array::from_fn(|_| Vec::new());

    // Place distance culling generous enough for 4 km valley overview on RTX 4070.
    let target = camera.target;
    let place_draw_dist = (camera.distance * 2.2).clamp(900.0, world.valley_size_m * 1.5);
    let place_draw_d2 = place_draw_dist * place_draw_dist;

    for (idx, place) in world.places.iter().enumerate() {
        let p = Vec3::from_array(place.world_pos);
        if (p.x - target.x).powi(2) + (p.z - target.z).powi(2) > place_draw_d2 {
            continue;
        }
        let fill = snap.place_fill.get(idx).copied().unwrap_or(1.0);
        let rot = Quat::from_rotation_y(place.yaw_rad);
        let radius_scale = (place.radius_m * 0.42).clamp(0.75, 2.8);
        match place.kind {
            PlaceKind::BerryThicket => {
                let s = radius_scale * (0.55 + 0.55 * atmo.bilberry.scale) * (0.65 + 0.45 * fill);
                let sy = radius_scale * (0.55 + 0.45 * atmo.bilberry.scale);
                let m = Mat4::from_scale_rotation_translation(Vec3::new(s, sy, s), rot, p);
                let show_berries = if snap.berries_in_season && fill > 0.05 {
                    1.0
                } else {
                    0.0
                };
                push_instance(
                    &mut buckets[MeshSlot::Berry as usize],
                    m,
                    atmo.bilberry.color,
                    show_berries,
                );
            }
            PlaceKind::HazelThicket => {
                let s = radius_scale * (0.55 + 0.55 * atmo.hazel.scale) * (0.68 + 0.35 * fill);
                let sy = radius_scale * (0.65 + 0.35 * atmo.hazel.scale);
                let m = Mat4::from_scale_rotation_translation(Vec3::new(s, sy, s), rot, p);
                push_instance(
                    &mut buckets[MeshSlot::Hazel as usize],
                    m,
                    atmo.hazel.color,
                    if snap.hazel_in_season && fill > 0.05 {
                        1.0
                    } else {
                        0.0
                    },
                );
            }
            PlaceKind::WoodStand => {
                let s = (0.7 + 0.7 * fill) * (place.radius_m * 0.25).clamp(0.85, 2.0);
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(s), rot, p);
                if place.is_birch {
                    let sy = s * (0.72 + 0.28 * atmo.birch.scale);
                    let sx = s * (0.55 + 0.45 * atmo.birch.scale);
                    let bm = Mat4::from_scale_rotation_translation(Vec3::new(sx, sy, sx), rot, p);
                    push_instance(
                        &mut buckets[MeshSlot::Birch as usize],
                        bm,
                        atmo.birch.color,
                        0.0,
                    );
                } else {
                    push_instance(
                        &mut buckets[MeshSlot::Pine as usize],
                        m,
                        [1.0, 1.0, 1.0],
                        0.0,
                    );
                }
            }
            PlaceKind::StoneOutcrop => {
                let s = (0.45 + 0.85 * fill) * (place.radius_m * 0.28).clamp(0.85, 2.2);
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(s), rot, p);
                push_instance(
                    &mut buckets[MeshSlot::Outcrop as usize],
                    m,
                    [1.0, 1.0, 1.0],
                    0.0,
                );
            }
        }
    }

    // Group campfires, perimeter rings, and beacons.
    let marker_scale = (camera.distance * 0.0105).clamp(1.1, 18.0);
    for g in &snap.groups {
        let p = Vec3::from_array(g.flag_pos);
        let col = group_rgb_f32(Some(g.id));
        let h_m = Mat4::from_scale_rotation_translation(Vec3::splat(1.35), Quat::IDENTITY, p);
        push_instance(&mut buckets[MeshSlot::Hearth as usize], h_m, col, 0.0);
        if g.fire_lit {
            let flame_s = 1.0 + (g.fire_wood_kg.clamp(0, 60) as f32 / 60.0) * 0.9;
            let f_m =
                Mat4::from_scale_rotation_translation(Vec3::splat(flame_s), Quat::IDENTITY, p);
            push_instance(
                &mut buckets[MeshSlot::Flame as usize],
                f_m,
                [1.0, 1.0, 1.0],
                0.0,
            );
        }
        // Group perimeter ring scaled to camp size.
        let ring_r = (7.0 + g.living_members as f32 * 0.85).min(24.0)
            + if fast_mode { marker_scale * 0.6 } else { 0.0 };
        let r_m = Mat4::from_scale_rotation_translation(Vec3::splat(ring_r), Quat::IDENTITY, p);
        push_instance(&mut buckets[MeshSlot::Ring as usize], r_m, col, 0.0);
        if fast_mode || camera.distance > 900.0 {
            let mk_m = Mat4::from_scale_rotation_translation(
                Vec3::splat(marker_scale * 1.15),
                Quat::IDENTITY,
                p + Vec3::new(0.0, 4.0, 0.0),
            );
            push_instance(&mut buckets[MeshSlot::Marker as usize], mk_m, col, 0.0);
        }
    }

    // Huts (instanced individual logs growing visibly with `hut.logs`).
    let max_logs = world.hut_logs_max.max(1);
    for h in &snap.huts {
        if h.logs <= 0 || h.abandoned {
            continue;
        }
        let p = Vec3::from_array(h.world_pos);
        let draw_logs = h.logs.min(max_logs).min(18) as usize;
        for i in 0..draw_logs {
            let angle = (i as f32 / max_logs.min(18) as f32) * std::f32::consts::TAU;
            let lm = Mat4::from_scale_rotation_translation(
                Vec3::splat(1.25),
                Quat::from_rotation_y(angle),
                p,
            );
            push_instance(
                &mut buckets[MeshSlot::HutLog as usize],
                lm,
                [1.0, 1.0, 1.0],
                0.0,
            );
        }
    }

    // People + hearth nut stores.
    let person_visual_boost = (camera.distance * 0.0042).clamp(1.0, 9.5);
    let allow_smooth = !fast_mode;
    let mut followed_pos: Option<Vec3> = None;

    for person in &snap.persons {
        let p = interpolated_person_pos(person, &snap.persons, display_minute, allow_smooth);
        let col = group_rgb_f32(person.group_id);

        if followed_id == Some(person.id) {
            followed_pos = Some(p);
            let ring_s = (1.8 + camera.distance * 0.016).clamp(1.8, 28.0);
            let rm = Mat4::from_scale_rotation_translation(Vec3::splat(ring_s), Quat::IDENTITY, p);
            push_instance(
                &mut buckets[MeshSlot::Ring as usize],
                rm,
                [1.0, 0.85, 0.28],
                0.0,
            );
        }

        // Nut store heap beside hearth scaled smoothly by kcal^(1/3).
        if person.store_kcal > 500 {
            let s = ((person.store_kcal as f32 / 80_000.0).cbrt()).clamp(0.45, 3.2);
            let sp = Vec3::from_array(person.hearth_pos) + Vec3::new(2.4, 0.0, 1.6);
            let sm = Mat4::from_scale_rotation_translation(Vec3::splat(s), Quat::IDENTITY, sp);
            push_instance(
                &mut buckets[MeshSlot::NutStore as usize],
                sm,
                [1.0, 1.0, 1.0],
                0.0,
            );
        }

        if fast_mode {
            // Clean high-speed map markers without visual noise.
            let mk_m = Mat4::from_scale_rotation_translation(
                Vec3::splat((camera.distance * 0.009).clamp(1.8, 16.0)),
                Quat::IDENTITY,
                p,
            );
            push_instance(&mut buckets[MeshSlot::Marker as usize], mk_m, col, 0.0);
        } else {
            let h_scale = (person.height_cm as f32 / 172.0).clamp(0.45, 1.18) * person_visual_boost;
            let w_scale =
                (person.weight_kg as f32 / 68.0).cbrt().clamp(0.65, 1.25) * person_visual_boost;
            let bob = if person.walking {
                (time_sec * 8.0 + person.id as f32).sin().abs() * 0.14 * person_visual_boost
            } else {
                0.0
            };
            let carried_shrink = if person.carried_by.is_some() {
                0.65
            } else {
                1.0
            };
            let pm = Mat4::from_scale_rotation_translation(
                Vec3::new(
                    w_scale * carried_shrink,
                    h_scale * carried_shrink,
                    w_scale * carried_shrink,
                ),
                Quat::IDENTITY,
                p + Vec3::new(0.0, bob, 0.0),
            );
            push_instance(&mut buckets[MeshSlot::Person as usize], pm, col, 0.0);
        }
    }

    // Flatten instance buckets into one contiguous GPU buffer.
    let mut instances = Vec::new();
    let mut mesh_ranges = [(0u32, 0u32); MESH_COUNT];
    for (slot, bucket) in buckets.iter().enumerate() {
        let first = (instances.len() / INSTANCE_FLOATS) as u32;
        let count = (bucket.len() / INSTANCE_FLOATS) as u32;
        mesh_ranges[slot] = (first, count);
        instances.extend_from_slice(bucket);
    }

    // 3D Line Overlays: active walking trails + followed person overlays.
    let mut line_verts = Vec::new();
    let trail_alpha = if fast_mode { 0.42 } else { 0.24 };
    for trail in &snap.active_trails {
        for w in trail.windows(2) {
            push_line_segment(&mut line_verts, w[0], w[1], [0.96, 0.90, 0.72, trail_alpha]);
        }
    }
    if let Some(detail) = &snap.followed {
        // Remembered ways (soft sky-cyan).
        for way in &detail.remembered_ways {
            for w in way.windows(2) {
                push_line_segment(&mut line_verts, w[0], w[1], [0.42, 0.78, 0.96, 0.45]);
            }
        }
        // Active route (bright warm gold).
        for w in detail.active_route_line.windows(2) {
            push_line_segment(&mut line_verts, w[0], w[1], [1.0, 0.84, 0.24, 0.95]);
        }
        // Lines to top 5 closest living ties (warmer/redder for grievance).
        if let Some(fp) = followed_pos {
            let origin = [fp.x, fp.y + 1.8, fp.z];
            for tie in &detail.top_ties {
                if !tie.other_alive {
                    continue;
                }
                let g_t = (tie.grievance as f32 / 120.0).clamp(0.0, 1.0);
                let color = [
                    0.22 + 0.76 * g_t,
                    0.78 - 0.56 * g_t,
                    0.68 - 0.50 * g_t,
                    0.88,
                ];
                let dest = snap
                    .persons
                    .iter()
                    .find(|p| p.id == tie.other_id)
                    .map(|p| {
                        let op =
                            interpolated_person_pos(p, &snap.persons, display_minute, allow_smooth);
                        [op.x, op.y + 1.8, op.z]
                    })
                    .unwrap_or(tie.other_pos);
                push_line_segment(&mut line_verts, origin, dest, color);
            }
        }
    }

    let line_vert_count = (line_verts.len() / LINE_FLOATS_PER_VERT) as u32;
    let to_clear = |c: f32| {
        if target_is_srgb {
            f64::from(c.clamp(0.0, 1.0).powf(2.2))
        } else {
            f64::from(c.clamp(0.0, 1.0))
        }
    };
    let clear_color = [
        to_clear(atmo.sky_color[0]),
        to_clear(atmo.sky_color[1]),
        to_clear(atmo.sky_color[2]),
    ];

    FrameDrawData {
        run_id: world.run_id,
        terrain_upload,
        uniforms,
        clear_color,
        instances,
        mesh_ranges,
        line_verts,
        line_vert_count,
    }
}

/// Convert a `StaticWorld`'s triangles into a flat GPU-uploadable vertex buffer once per run.
pub fn build_terrain_upload(world: &StaticWorld) -> Arc<Vec<f32>> {
    Arc::new(build_terrain_vertices(&world.triangles))
}
