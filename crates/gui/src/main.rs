//! `sslicer-gui [model...]` - guided desktop slicer.

mod app;
mod camera;
mod holes;
mod inspect;
mod layer;
mod panels;
mod profiles;
mod render;
mod viewport;

use std::sync::Arc;

use eframe::egui;
use eframe::egui_wgpu::{WgpuSetup, wgpu};

fn main() -> std::process::ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("sslicer")
            .with_app_id("sslicer")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        renderer: eframe::Renderer::Wgpu,
        depth_buffer: 32,
        multisampling: render::SAMPLES as u16,
        ..Default::default()
    };
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter: &wgpu::Adapter| {
            // The default 256 MiB buffer limit is too small for big models.
            let mut d = base(adapter);
            d.required_limits.max_buffer_size = adapter.limits().max_buffer_size;
            d
        });
    }
    let files: Vec<_> = std::env::args_os().skip(1).map(Into::into).collect();
    let result = eframe::run_native(
        "sslicer",
        options,
        Box::new(|cc| {
            let mut app = app::App::new(&cc.egui_ctx);
            if let Some(rs) = &cc.wgpu_render_state {
                let gpu = render::Gpu::new(&rs.device, rs.target_format);
                rs.renderer.write().callback_resources.insert(gpu);
                app.max_triangles = render::max_triangles(&rs.device);
            }
            app.import(&cc.egui_ctx, files);
            Ok(Box::new(app))
        }),
    );
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "sslicer-gui could not open its window: {e}\n\
                 It needs Vulkan, Metal, DirectX 12 or OpenGL ES 3. Without them, use the \
                 `sslicer` command line."
            );
            std::process::ExitCode::FAILURE
        }
    }
}
