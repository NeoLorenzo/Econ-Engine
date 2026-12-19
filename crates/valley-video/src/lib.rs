//! Headless `tiny-skia` RGBA renderer piping raw frames directly to `ffmpeg` for `.mp4` output.

pub mod renderer;

pub use renderer::{RenderConfig, ValleyRenderer, render_valley_mp4};

use std::fmt;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use valley_core::rng::{StreamKind, derive_stream_seed, random_int};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: u32,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            width: 640,
            height: 360,
            fps: 30,
            frames: 60,
        }
    }
}

impl VideoConfig {
    pub fn validate(&self) -> Result<(), VideoError> {
        if self.width < 16 || self.height < 16 {
            return Err(VideoError::InvalidConfig(
                "width and height must be at least 16 pixels".to_string(),
            ));
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(VideoError::InvalidConfig(
                "width and height must be even for yuv420p MP4 encoding".to_string(),
            ));
        }
        if self.fps == 0 || self.frames == 0 {
            return Err(VideoError::InvalidConfig(
                "fps and frames must be positive".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum VideoError {
    InvalidConfig(String),
    CanvasAllocFailed,
    FfmpegSpawn(std::io::Error),
    PipeWrite(std::io::Error),
    FfmpegFailed {
        status_code: Option<i32>,
        stderr: String,
    },
    EmptyOutput,
}

impl fmt::Display for VideoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid video configuration: {msg}"),
            Self::CanvasAllocFailed => write!(f, "failed to allocate RGBA pixmap"),
            Self::FfmpegSpawn(err) => write!(f, "failed to launch ffmpeg: {err}"),
            Self::PipeWrite(err) => write!(f, "failed piping RGBA frame to ffmpeg: {err}"),
            Self::FfmpegFailed {
                status_code,
                stderr,
            } => write!(f, "ffmpeg exited with {:?}: {}", status_code, stderr.trim()),
            Self::EmptyOutput => write!(f, "ffmpeg finished but produced no output bytes"),
        }
    }
}

impl std::error::Error for VideoError {}

fn solid_paint(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, a));
    paint.anti_alias = true;
    paint
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, paint: &Paint<'_>) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
        pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
    }
}

/// Renders one deterministic animated valley frame into an opaque RGBA `Pixmap`.
pub fn render_smoke_frame(frame_index: u32, total_frames: u32, seed: u32, pixmap: &mut Pixmap) {
    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;

    // Warm sandstone background (opaque alpha = 255 keeps premultiplied == straight RGBA).
    pixmap.fill(Color::from_rgba8(244, 239, 230, 255));

    // Topographic contour ellipses.
    let contour_paint = solid_paint(224, 214, 198, 255);
    let contour_stroke = Stroke {
        width: 2.0,
        ..Default::default()
    };
    for ring in 1..=4 {
        let rx = w * (0.14 * ring as f32);
        let ry = h * (0.13 * ring as f32);
        if let Some(rect) = Rect::from_xywh(w * 0.45 - rx, h * 0.48 - ry, rx * 2.0, ry * 2.0) {
            let mut pb = PathBuilder::new();
            pb.push_oval(rect);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(
                    &path,
                    &contour_paint,
                    &contour_stroke,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    // Glacial lake oval.
    let shore_paint = solid_paint(208, 196, 178, 255);
    let water_paint = solid_paint(70, 122, 152, 255);
    if let Some(rect) = Rect::from_xywh(w * 0.54, h * 0.24, w * 0.28, h * 0.34) {
        let mut pb = PathBuilder::new();
        pb.push_oval(rect);
        if let Some(path) = pb.finish() {
            pixmap.fill_path(
                &path,
                &shore_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    if let Some(rect) = Rect::from_xywh(w * 0.555, h * 0.26, w * 0.25, h * 0.30) {
        let mut pb = PathBuilder::new();
        pb.push_oval(rect);
        if let Some(path) = pb.finish() {
            pixmap.fill_path(
                &path,
                &water_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // Deterministic thickets and stands seeded via valley-core RNG.
    let mut rng_state = derive_stream_seed(seed, StreamKind::Layout);
    let thicket_paint = solid_paint(92, 125, 78, 255);
    let hazel_paint = solid_paint(168, 114, 62, 255);
    for idx in 0..10 {
        let (rx, s1) = random_int(rng_state, 700);
        let (ry, s2) = random_int(s1, 650);
        rng_state = s2;
        let px = w * (0.12 + (rx as f32) / 1_000.0);
        let py = h * (0.14 + (ry as f32) / 1_000.0);
        let paint = if idx % 2 == 0 {
            &thicket_paint
        } else {
            &hazel_paint
        };
        fill_circle(pixmap, px, py, 6.0, paint);
    }

    // Animated individuals walking loops across the valley.
    let denom = total_frames.max(1) as f32;
    let progress = (frame_index as f32) / denom;
    let trail_paint = solid_paint(158, 91, 46, 120);
    let walker_paint = solid_paint(34, 30, 26, 255);
    let trail_stroke = Stroke {
        width: 1.5,
        ..Default::default()
    };

    for person in 0..8 {
        let phase = (person as f32) * std::f32::consts::TAU / 8.0;
        let angle = phase + progress * std::f32::consts::TAU;
        let cx = w * 0.36 + (person as f32 % 3.0) * 28.0;
        let cy = h * 0.50 + ((person / 3) as f32) * 22.0;
        let rx = w * (0.12 + (person as f32) * 0.015);
        let ry = h * (0.10 + (person as f32) * 0.012);

        let x = cx + angle.cos() * rx;
        let y = cy + angle.sin() * ry;

        let prev_angle = angle - 0.35;
        let px = cx + prev_angle.cos() * rx;
        let py = cy + prev_angle.sin() * ry;
        let mut pb = PathBuilder::new();
        pb.move_to(px, py);
        pb.line_to(x, y);
        if let Some(path) = pb.finish() {
            pixmap.stroke_path(
                &path,
                &trail_paint,
                &trail_stroke,
                Transform::identity(),
                None,
            );
        }

        fill_circle(pixmap, x, y, 4.5, &walker_paint);
    }

    // Bottom progress bar tracking elapsed simulation time.
    let bar_bg = solid_paint(218, 208, 192, 255);
    let bar_fg = solid_paint(158, 91, 46, 255);
    if let Some(bg_rect) = Rect::from_xywh(w * 0.05, h - 18.0, w * 0.90, 6.0) {
        pixmap.fill_rect(bg_rect, &bar_bg, Transform::identity(), None);
    }
    let fill_w = (w * 0.90 * ((frame_index + 1) as f32 / denom)).max(2.0);
    if let Some(fg_rect) = Rect::from_xywh(w * 0.05, h - 18.0, fill_w, 6.0) {
        pixmap.fill_rect(fg_rect, &bar_fg, Transform::identity(), None);
    }
}

/// Pipes raw RGBA frames generated by `render_frame` directly into `ffmpeg` to write an `.mp4`.
pub fn encode_mp4_with_ffmpeg<F>(
    config: &VideoConfig,
    output_path: &Path,
    mut render_frame: F,
) -> Result<u64, VideoError>
where
    F: FnMut(u32, &mut Pixmap),
{
    config.validate()?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut pixmap =
        Pixmap::new(config.width, config.height).ok_or(VideoError::CanvasAllocFailed)?;

    let size_arg = format!("{}x{}", config.width, config.height);
    let fps_arg = config.fps.to_string();

    let mut child = Command::new("ffmpeg")
        .args([
            "-y",
            "-nostats",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &size_arg,
            "-framerate",
            &fps_arg,
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-preset",
            "veryfast",
            "-crf",
            "18",
        ])
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(VideoError::FfmpegSpawn)?;

    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| VideoError::PipeWrite(std::io::Error::other("missing ffmpeg stdin")))?;
        for frame in 0..config.frames {
            render_frame(frame, &mut pixmap);
            stdin
                .write_all(pixmap.data())
                .map_err(VideoError::PipeWrite)?;
        }
        stdin.flush().map_err(VideoError::PipeWrite)?;
    }

    let output = child.wait_with_output().map_err(VideoError::PipeWrite)?;
    if !output.status.success() {
        return Err(VideoError::FfmpegFailed {
            status_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    let bytes = std::fs::metadata(output_path)
        .map_err(VideoError::PipeWrite)?
        .len();
    if bytes == 0 {
        return Err(VideoError::EmptyOutput);
    }
    Ok(bytes)
}

/// Renders and encodes the animated smoke `.mp4` end-to-end via `ffmpeg`.
pub fn render_smoke_mp4(
    config: &VideoConfig,
    seed: u32,
    output_path: &Path,
) -> Result<u64, VideoError> {
    encode_mp4_with_ffmpeg(config, output_path, |frame_idx, pixmap| {
        render_smoke_frame(frame_idx, config.frames, seed, pixmap);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_frames_are_deterministic_opaque_rgba_and_animated() {
        let mut a = Pixmap::new(320, 180).expect("pixmap");
        let mut b = Pixmap::new(320, 180).expect("pixmap");
        let mut later = Pixmap::new(320, 180).expect("pixmap");

        render_smoke_frame(0, 60, 20_260_813, &mut a);
        render_smoke_frame(0, 60, 20_260_813, &mut b);
        render_smoke_frame(20, 60, 20_260_813, &mut later);

        assert_eq!(a.data().len(), 320 * 180 * 4);
        assert_eq!(a.data(), b.data());
        assert_ne!(a.data(), later.data());
        let (chunks, rem) = a.data().as_chunks::<4>();
        assert!(rem.is_empty());
        assert!(chunks.iter().all(|px| px[3] == 255));
    }

    #[test]
    fn rejects_odd_video_dimensions() {
        let cfg = VideoConfig {
            width: 641,
            height: 360,
            fps: 30,
            frames: 10,
        };
        assert!(cfg.validate().is_err());
    }
}
