#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod catalogue;
mod export;
mod export_window;
mod identity;
#[cfg(test)]
mod install_tests;
mod material;
mod object;
mod places;
mod programs;
mod publish_window;
mod steam;
mod tabs;
mod tasks;
mod vehicle;

use std::process::ExitCode;

use anyhow::{Result, anyhow};
use eframe::egui;
use paint_ui::gpu::{DEPTH_BITS, Gpu, SAMPLES};

use crate::places::Places;

/// `armalivery-reforger [prefab]`: opens that vehicle at start.
fn main() -> ExitCode {
    let Err(error) = run() else { return ExitCode::SUCCESS };
    // there is no window that could show it, and no console either
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("ArmaLivery Reforger cannot start")
        .set_description(format!("{error:#}"))
        .show();
    ExitCode::FAILURE
}

fn run() -> Result<()> {
    let places = Places::of_user()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1600.0, 950.0]).with_maximized(true),
        multisampling: SAMPLES as u16,
        depth_buffer: DEPTH_BITS,
        ..Default::default()
    };
    let prefab = std::env::args().nth(1);
    eframe::run_native(
        "ArmaLivery Reforger",
        options,
        Box::new(|creation| {
            let render = creation.wgpu_render_state.as_ref().ok_or("no graphics device")?;
            let gpu = Gpu::new(render.device.clone(), render.queue.clone(), render.target_format)?;
            Ok(Box::new(app::App::new(&creation.egui_ctx, gpu, prefab, places)))
        }),
    )
    .map_err(|error| anyhow!("{error}"))
}
