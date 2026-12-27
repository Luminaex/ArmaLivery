#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autosave;
mod brushes;
mod bvh;
mod camera;
mod canvas;
mod catalogue;
mod export;
mod game_files;
mod gpu;
#[cfg(test)]
mod install_tests;
mod layers;
mod local_data;
mod mesh;
mod moving;
mod parts;
mod selecting;
mod steam;
mod strokes;
mod tasks;
mod textures;
mod transforming;
mod turntable;
mod vehicle;
mod views;
mod whole_file;

use eframe::egui;

/// `armapaint [class]`: opens that vehicle at start.
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1600.0, 950.0]).with_maximized(true),
        multisampling: gpu::SAMPLES as u16,
        depth_buffer: gpu::DEPTH_BITS,
        ..Default::default()
    };
    let class = std::env::args().nth(1);
    eframe::run_native(
        "ArmaPaint",
        options,
        Box::new(|creation| {
            let render = creation.wgpu_render_state.as_ref().ok_or("no graphics device")?;
            let gpu = gpu::Gpu::new(render.device.clone(), render.queue.clone(), render.target_format)?;
            Ok(Box::new(app::App::new(
                &creation.egui_ctx,
                gpu,
                class,
                local_data::file("autosave")?,
                local_data::file("brushes")?,
            )))
        }),
    )
}
