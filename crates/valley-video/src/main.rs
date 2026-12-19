use clap::{ArgAction, Parser, Subcommand};
use std::path::PathBuf;
use valley_video::{RenderConfig, VideoConfig, render_smoke_mp4, render_valley_mp4};

#[derive(Parser)]
#[command(
    name = "valley-video",
    about = "Headless MP4 video renderer for Econ-Engine (Life 19)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render a short animated smoke MP4 directly through ffmpeg.
    Smoke {
        #[arg(long, default_value = "target/valley-smoke.mp4")]
        output: PathBuf,
        #[arg(long, default_value_t = 640)]
        width: u32,
        #[arg(long, default_value_t = 360)]
        height: u32,
        #[arg(long, default_value_t = 30)]
        fps: u32,
        #[arg(long, default_value_t = 60)]
        frames: u32,
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
    },
    /// Render a real Life 19 simulation directly to an H.264/yuv420p MP4 via ffmpeg.
    Render {
        #[arg(long, default_value_t = 20_260_813)]
        seed: u32,
        #[arg(long, default_value_t = 90)]
        days: u32,
        #[arg(long, default_value_t = 90)]
        days_per_year: i32,
        #[arg(long, default_value_t = 40)]
        founders: i32,
        #[arg(
            long,
            default_value_t = true,
            num_args = 0..=1,
            default_missing_value = "true",
            action = ArgAction::Set
        )]
        scattered: bool,
        #[arg(long, default_value_t = 4)]
        world_km: u32,
        #[arg(long, default_value_t = 1280)]
        width: u32,
        #[arg(long, default_value_t = 720)]
        height: u32,
        #[arg(long, default_value_t = 30)]
        fps: u32,
        #[arg(long, default_value_t = 60)]
        minutes_per_frame: i64,
        #[arg(long, default_value = "valley.mp4")]
        output: PathBuf,
    },
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Smoke {
            output,
            width,
            height,
            fps,
            frames,
            seed,
        } => {
            let cfg = VideoConfig {
                width,
                height,
                fps,
                frames,
            };
            render_smoke_mp4(&cfg, seed, &output).map(|bytes| {
                println!(
                    "Rendered {frames} frames ({width}x{height} @ {fps} fps) to {} ({bytes} bytes)",
                    output.display()
                );
            })
        }
        Command::Render {
            seed,
            days,
            days_per_year,
            founders,
            scattered,
            world_km,
            width,
            height,
            fps,
            minutes_per_frame,
            output,
        } => {
            let cfg = RenderConfig {
                seed,
                days,
                days_per_year,
                founders,
                scattered,
                world_km,
                width,
                height,
                fps,
                minutes_per_frame,
            };
            render_valley_mp4(&cfg, &output).map(|(frames, bytes)| {
                println!(
                    "Rendered {frames} frames ({width}x{height} @ {fps} fps, seed={seed}, founders={founders}, days={days}) to {} ({bytes} bytes)",
                    output.display()
                );
            })
        }
    };

    if let Err(err) = result {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}
