//! wgpu drawing of the 3D view inside egui's render pass.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui_wgpu::{self, wgpu};
use glam::{Mat4, Vec3};
use sslicer_core::Mesh;
use wgpu::util::DeviceExt;

/// Must match `NativeOptions` in `main.rs`.
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const SAMPLES: u32 = 4;

const SHADER: &str = r#"
struct Uniforms {
    view: mat4x4<f32>,
    model: mat4x4<f32>,
    color: vec4<f32>,
    eye: vec4<f32>,    // w: hide everything above this height
    volume: vec4<f32>, // w: 1 = mark parts outside, 2 = also mark overhangs
}
@group(0) @binding(0) var<uniform> u: Uniforms;

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
}

@vertex fn vs(@location(0) p: vec3<f32>) -> Out {
    let w = u.model * vec4(p, 1.0);
    return Out(u.view * w, w.xyz);
}

@fragment fn fs_line() -> @location(0) vec4<f32> {
    return u.color;
}

@fragment fn fs(v: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Flat shading from screen-space derivatives: no normals to upload.
    let to_eye = normalize(u.eye.xyz - v.world);
    var n = normalize(cross(dpdx(v.world), dpdy(v.world)));
    if dot(n, to_eye) < 0.0 {
        n = -n;
    }
    if v.world.z > u.eye.w {
        discard;
    }
    var c = u.color.rgb;
    let half = u.volume.xy * 0.5 + 0.001;
    if u.volume.w > 0.5 && (any(abs(v.world.xy) > half) || v.world.z > u.volume.z + 0.001) {
        c = vec3(0.86, 0.24, 0.20);
    } else if !front {
        if u.eye.w < 1e30 {
            // Cut open: the back of a face shows where the cut goes through solid.
            // Light and flat, like the solid areas of the cross-section.
            return vec4(0.92, 0.92, 0.92, 1.0);
        }
        return vec4(c * 0.45, 1.0);
    } else if u.volume.w > 1.5 && n.z < -0.7072 && v.world.z > 0.05 {
        c = mix(c, vec3(0.93, 0.58, 0.20), 0.65);
    }
    let sky = 0.5 + 0.5 * n.z;
    let light = 0.30 + 0.30 * sky + 0.45 * max(dot(n, to_eye), 0.0);
    return vec4(c * light, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    color: [f32; 4],
    eye: [f32; 4],
    volume: [f32; 4],
}

/// What to mark on a surface.
#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    Nothing = 0,
    Outside = 1,
    OutsideAndOverhang = 2,
}

pub struct Draw {
    pub mesh: Arc<Mesh>,
    pub model: Mat4,
    pub color: [f32; 3],
    pub mark: Mark,
}

/// One frame of the 3D view.
pub struct Scene3d {
    pub view: Mat4,
    pub eye: Vec3,
    /// Surfaces above this height are hidden.
    pub clip_z: f32,
    pub volume: [f32; 3],
    pub draws: Vec<Draw>,
    /// Point pairs and their colour.
    pub lines: Vec<(Vec<Vec3>, [f32; 3])>,
}

struct Buffers {
    /// Keeps the address used as the cache key from being reused.
    _mesh: Arc<Mesh>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

enum Geometry {
    Mesh(usize),
    Lines(wgpu::Buffer, u32),
}

/// Pipelines and buffers, kept in egui's callback resources.
pub struct Gpu {
    surfaces: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    meshes: HashMap<usize, Buffers>,
    ready: Vec<(Geometry, wgpu::BindGroup)>,
}

impl Gpu {
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("view"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view"),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("view"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |topology, entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("view"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(target.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Gpu {
            surfaces: pipeline(wgpu::PrimitiveTopology::TriangleList, "fs"),
            lines: pipeline(wgpu::PrimitiveTopology::LineList, "fs_line"),
            layout,
            meshes: HashMap::new(),
            ready: Vec::new(),
        }
    }
}

/// Largest mesh the view can show on this device, in triangles.
pub fn max_triangles(device: &wgpu::Device) -> usize {
    (device.limits().max_buffer_size / 12) as usize
}

fn key(mesh: &Arc<Mesh>) -> usize {
    Arc::as_ptr(mesh) as usize
}

impl egui_wgpu::CallbackTrait for Scene3d {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = resources.get_mut::<Gpu>() else {
            return Vec::new();
        };
        let buffer = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("view"),
                contents,
                usage,
            })
        };
        let bind = |model: Mat4, [r, g, b]: [f32; 3], mark: f32| {
            let [x, y, z] = self.volume;
            let uniforms = Uniforms {
                view: self.view.to_cols_array_2d(),
                model: model.to_cols_array_2d(),
                color: [r, g, b, 1.0],
                eye: self.eye.extend(self.clip_z).to_array(),
                volume: [x, y, z, mark],
            };
            let buffer = buffer(bytemuck::bytes_of(&uniforms), wgpu::BufferUsages::UNIFORM);
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("view"),
                layout: &gpu.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            })
        };

        let limit = max_triangles(device);
        gpu.meshes
            .retain(|k, _| self.draws.iter().any(|d| key(&d.mesh) == *k));
        gpu.ready.clear();
        for d in &self.draws {
            let m = &d.mesh;
            if m.triangles.is_empty() || m.triangles.len() > limit || m.vertices.len() > limit {
                continue; // The app tells the user when a part is too big to show.
            }
            gpu.meshes.entry(key(m)).or_insert_with(|| {
                let points: Vec<[f32; 3]> = m.vertices.iter().map(|v| v.to_array()).collect();
                Buffers {
                    _mesh: m.clone(),
                    vertices: buffer(bytemuck::cast_slice(&points), wgpu::BufferUsages::VERTEX),
                    indices: buffer(
                        bytemuck::cast_slice(&m.triangles),
                        wgpu::BufferUsages::INDEX,
                    ),
                    count: m.triangles.len() as u32 * 3,
                }
            });
            gpu.ready.push((
                Geometry::Mesh(key(m)),
                bind(d.model, d.color, d.mark as u8 as f32),
            ));
        }
        for (points, color) in &self.lines {
            if points.is_empty() {
                continue;
            }
            let data: Vec<[f32; 3]> = points.iter().map(|v| v.to_array()).collect();
            let vertices = buffer(bytemuck::cast_slice(&data), wgpu::BufferUsages::VERTEX);
            gpu.ready.push((
                Geometry::Lines(vertices, points.len() as u32),
                bind(Mat4::IDENTITY, *color, 0.0),
            ));
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: eframe::egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(gpu) = resources.get::<Gpu>() else {
            return;
        };
        for (geometry, bind) in &gpu.ready {
            match geometry {
                Geometry::Mesh(k) => {
                    let b = &gpu.meshes[k];
                    pass.set_pipeline(&gpu.surfaces);
                    pass.set_bind_group(0, bind, &[]);
                    pass.set_vertex_buffer(0, b.vertices.slice(..));
                    pass.set_index_buffer(b.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..b.count, 0, 0..1);
                }
                Geometry::Lines(vertices, count) => {
                    pass.set_pipeline(&gpu.lines);
                    pass.set_bind_group(0, bind, &[]);
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
        }
    }
}
