#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod appearance;
mod catalogue;
mod crash;
mod detail_finder;
mod details;
mod export;
mod family;
mod former_name;
mod game_files;
mod gif_window;
mod guided;
#[cfg(test)]
mod install_tests;
mod layouts;
mod live;
mod local_data;
mod log;
mod material_panel;
mod materials;
mod mesh;
mod moving;
mod own_model;
mod panels_file;
mod parts;
mod patterns;
mod raster;
mod remembered;
mod report;
mod settings;
mod steam;
mod tabs;
mod tasks;
mod textures;
mod turntable;
mod update;
mod vehicle;

use std::process::ExitCode;

use anyhow::{Result, anyhow};
use eframe::egui;
use paint_ui::{
    autosave, brushes, camera, canvas, community, controls, decals, editor, gpu, job, kept, local_files, model, open,
    palettes, samples, shine, shortcuts, theme, views, whole_file, widgets,
};

/// `armalivery [class]`: opens that vehicle at start.
fn main() -> ExitCode {
    let Err(error) = run() else { return ExitCode::SUCCESS };
    // there is no window that could show it, and no console either
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("ArmaLivery cannot start")
        .set_description(format!("{error:#}"))
        .show();
    ExitCode::FAILURE
}

fn run() -> Result<()> {
    let places = local_data::Places::of_user()?;
    crash::report_to(places.data.clone());
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/logo/icon.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1600.0, 950.0])
            .with_maximized(true)
            .with_icon(icon),
        multisampling: gpu::SAMPLES as u16,
        depth_buffer: gpu::DEPTH_BITS,
        ..Default::default()
    };
    let class = std::env::args().nth(1);
    eframe::run_native(
        "ArmaLivery",
        options,
        Box::new(|creation| {
            let render = creation.wgpu_render_state.as_ref().ok_or("no graphics device")?;
            let gpu = gpu::Gpu::new(render.device.clone(), render.queue.clone(), render.target_format)?;
            Ok(Box::new(app::App::new(&creation.egui_ctx, gpu, class, places)))
        }),
    )
    .map_err(|error| anyhow!("{error}"))
}
