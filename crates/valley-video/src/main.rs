use clap::{Parser, Subcommand};
use std::path::PathBuf;
use valley_video::{VideoConfig, render_smoke_mp4};

#[derive(Parser)]
#[command(
    name = "valley-video",
    about = "Headless MP4 video renderer for Econ-Engine (Life)"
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
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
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
            match render_smoke_mp4(&cfg, seed, &output) {
                Ok(bytes) => {
                    println!(
                        "Rendered {frames} frames ({width}x{height} @ {fps} fps) to {} ({bytes} bytes)",
                        output.display()
                    );
                }
                Err(err) => {
                    eprintln!("Error: {err}");
                    std::process::exit(1);
                }
            }
        }
    }
}
