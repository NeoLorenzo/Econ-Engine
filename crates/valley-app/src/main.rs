//! Native Windows 3D desktop viewer for Econ-Engine (Life 19).
#![forbid(unsafe_code)]

mod camera;
mod geometry;
mod metrics;
mod renderer;
mod season;
mod settings;
mod sim_thread;
mod snapshot;
mod ui;

use std::path::PathBuf;

use clap::Parser;
use eframe::egui;
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::wgpu::PowerPreference;

use crate::settings::RunSettings;
use crate::ui::{InitialPanel, ScreenshotConfig, ValleyApp};

#[derive(Debug, Parser)]
#[command(
    name = "valley-app",
    about = "Econ-Engine (Life 19) native 3D desktop viewer"
)]
struct Cli {
    #[arg(long)]
    seed: Option<u32>,
    #[arg(long)]
    days_per_year: Option<i32>,
    #[arg(long)]
    world_km: Option<u32>,
    #[arg(long)]
    founders: Option<i32>,
    #[arg(long)]
    scattered: Option<bool>,
    #[arg(long, default_value_t = 1440.0)]
    width: f32,
    #[arg(long, default_value_t = 900.0)]
    height: f32,
    /// Render N simulated days, save a PNG screenshot of the real native window/wgpu frame, and exit.
    #[arg(long)]
    screenshot: Option<PathBuf>,
    /// Number of days to advance before taking `--screenshot`.
    #[arg(long, default_value_t = 0)]
    sim_days: u32,
    /// Optional hour of day (0..=23) to advance to for `--screenshot` (defaults to 12:00 daylight when omitted).
    #[arg(long)]
    hour: Option<u32>,
    /// Optional panel to open at startup (`macro` or `person`).
    #[arg(long)]
    open_panel: Option<String>,
}

fn main() -> eframe::Result<()> {
    let cli = Cli::parse();
    let mut settings = RunSettings::default();
    if let Some(seed) = cli.seed {
        settings.seed = seed;
    }
    if let Some(dpy) = cli.days_per_year {
        settings.days_per_year = dpy;
    }
    if let Some(km) = cli.world_km {
        settings.world_km = km;
    }
    if let Some(f) = cli.founders {
        settings.founders = f;
    }
    if let Some(sc) = cli.scattered {
        settings.scattered = sc;
    }
    settings = settings.clamped();

    let open_panel = match cli.open_panel.as_deref() {
        Some("macro") => InitialPanel::Macro,
        Some("person") => InitialPanel::Person,
        _ => InitialPanel::None,
    };

    let screenshot = cli.screenshot.map(|path| ScreenshotConfig {
        path,
        sim_days: cli.sim_days,
        hour: cli.hour,
        open_panel,
    });

    let mut wgpu_cfg = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(ref mut create_new) = wgpu_cfg.wgpu_setup {
        create_new.power_preference = PowerPreference::HighPerformance;
    } else {
        let mut create_new = WgpuSetupCreateNew::without_display_handle();
        create_new.power_preference = PowerPreference::HighPerformance;
        wgpu_cfg.wgpu_setup = WgpuSetup::CreateNew(create_new);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([cli.width.max(640.0), cli.height.max(480.0)])
            .with_min_inner_size([800.0, 560.0])
            .with_title("Econ-Engine · Life 19 (3D Live Valley)"),
        wgpu_options: wgpu_cfg,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "Econ-Engine Valley",
        options,
        Box::new(move |cc| Ok(Box::new(ValleyApp::new(cc, settings, screenshot)))),
    )
}
