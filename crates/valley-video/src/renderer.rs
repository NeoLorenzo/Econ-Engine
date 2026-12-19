//! Top-down headless renderer for real `ValleyState` simulations piped directly to `ffmpeg`.

use std::path::Path;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use valley_core::calendar::{day_of, day_of_year, is_daylight, season_of, year_of};
use valley_core::config::ValleyConfig;
use valley_core::engine::{
    ValleyState, ValleyWorkspace, advance_valley_with_cache, create_valley_with_shore,
};
use valley_core::growth::{age_milli, age_years};
use valley_core::places::capacity_of;
use valley_core::stores::store_kcal;
use valley_core::tasks::TaskKind;
use valley_core::terrain::{DIRT, STONE, Terrain};
use valley_core::units::{Cm, MINUTES_PER_DAY, Minute};
use valley_core::view::PlaceKind;

use crate::{VideoConfig, VideoError, encode_mp4_with_ffmpeg};

/// Configuration for rendering a real Life 19 simulation to `.mp4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderConfig {
    pub seed: u32,
    pub days: u32,
    pub days_per_year: i32,
    pub founders: i32,
    pub scattered: bool,
    pub world_km: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub minutes_per_frame: i64,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            seed: 20_260_813,
            days: 90,
            days_per_year: 90,
            founders: 40,
            scattered: true,
            world_km: 4,
            width: 1280,
            height: 720,
            fps: 30,
            minutes_per_frame: 60,
        }
    }
}

impl RenderConfig {
    pub fn total_frames(&self) -> Result<u32, VideoError> {
        if self.days == 0 {
            return Err(VideoError::InvalidConfig(
                "days must be positive".to_string(),
            ));
        }
        if self.minutes_per_frame <= 0 {
            return Err(VideoError::InvalidConfig(
                "minutes_per_frame must be positive".to_string(),
            ));
        }
        if self.world_km == 0 {
            return Err(VideoError::InvalidConfig(
                "world_km must be positive".to_string(),
            ));
        }
        let total_minutes = i64::from(self.days) * MINUTES_PER_DAY;
        let frames = (total_minutes + self.minutes_per_frame - 1) / self.minutes_per_frame;
        u32::try_from(frames.max(1))
            .map_err(|_| VideoError::InvalidConfig("frame count overflows u32".to_string()))
    }

    pub fn video_config(&self) -> Result<VideoConfig, VideoError> {
        let cfg = VideoConfig {
            width: self.width,
            height: self.height,
            fps: self.fps,
            frames: self.total_frames()?,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn valley_config(&self) -> Result<ValleyConfig, VideoError> {
        let size_cm = self
            .world_km
            .checked_mul(100_000)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| VideoError::InvalidConfig("world_km overflows coordinates".into()))?;
        let mut cfg = ValleyConfig {
            seed: self.seed,
            days_per_year: self.days_per_year,
            founders: self.founders,
            scattered: self.scattered,
            valley_size_cm: Cm(size_cm),
            ..ValleyConfig::default()
        };
        if cfg.start_area_cm > cfg.valley_size_cm {
            cfg.start_area_cm = cfg.valley_size_cm;
        }
        cfg.validate()
            .map_err(|errs| VideoError::InvalidConfig(errs.join("; ")))?;
        Ok(cfg)
    }
}

#[derive(Debug, Clone, Copy)]
struct MapLayout {
    width: u32,
    height: u32,
    hud_h: u32,
    bar_h: u32,
    map_x: u32,
    map_y: u32,
    map_size: u32,
    valley_cm: f32,
}

impl MapLayout {
    fn new(width: u32, height: u32, valley_cm: i32) -> Self {
        let hud_h = (height / 14).clamp(24, 52);
        let bar_h = (height / 36).clamp(10, 20);
        let pad = (height / 72).clamp(4, 14);
        let avail_h = height.saturating_sub(hud_h + bar_h + pad * 2).max(16);
        let avail_w = width.saturating_sub(pad * 2).max(16);
        let map_size = avail_h.min(avail_w);
        let map_x = (width - map_size) / 2;
        let map_y = hud_h + pad + (avail_h - map_size) / 2;
        Self {
            width,
            height,
            hud_h,
            bar_h,
            map_x,
            map_y,
            map_size,
            valley_cm: valley_cm.max(1) as f32,
        }
    }

    #[inline]
    fn to_px(self, x_cm: i32, y_cm: i32) -> (f32, f32) {
        let scale = (self.map_size as f32) / self.valley_cm;
        (
            self.map_x as f32 + (x_cm as f32) * scale,
            self.map_y as f32 + (y_cm as f32) * scale,
        )
    }
}

const GROUP_PALETTE: [(u8, u8, u8); 8] = [
    (176, 82, 45),  // terracotta
    (42, 118, 128), // deep teal
    (138, 72, 112), // muted plum
    (172, 128, 38), // warm ochre
    (68, 124, 68),  // moss green
    (62, 92, 152),  // slate cobalt
    (158, 56, 62),  // oxide rust
    (112, 96, 68),  // umber bronze
];

fn solid_paint(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, a));
    paint.anti_alias = true;
    paint
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, paint: &Paint<'_>) {
    if radius <= 0.1 {
        return;
    }
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
        pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn stroke_circle(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    width: f32,
    paint: &Paint<'_>,
) {
    if radius <= 0.1 {
        return;
    }
    let stroke = Stroke {
        width,
        ..Default::default()
    };
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
        pixmap.stroke_path(&path, paint, &stroke, Transform::identity(), None);
    }
}

fn clamp_u8(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn lerp_u8(a: f32, b: f32, t: f32) -> u8 {
    clamp_u8(a + (b - a) * t)
}

fn sample_height(terrain: &Terrain, gx: f32, gy: f32) -> f32 {
    let max_idx = terrain.cells as f32;
    let cx = gx.clamp(0.0, max_idx);
    let cy = gy.clamp(0.0, max_idx);
    let x0 = (cx.floor() as usize).min(terrain.cells);
    let y0 = (cy.floor() as usize).min(terrain.cells);
    let x1 = (x0 + 1).min(terrain.cells);
    let y1 = (y0 + 1).min(terrain.cells);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;
    let stride = terrain.cells + 1;
    let h00 = terrain.height[y0 * stride + x0] as f32;
    let h10 = terrain.height[y0 * stride + x1] as f32;
    let h01 = terrain.height[y1 * stride + x0] as f32;
    let h11 = terrain.height[y1 * stride + x1] as f32;
    let h0 = h00 + (h10 - h00) * fx;
    let h1 = h01 + (h11 - h01) * fx;
    h0 + (h1 - h0) * fy
}

fn season_tint_dry(rgb: [f32; 3], season: u8) -> [u8; 3] {
    match season {
        // Spring: subtle fresh sage.
        0 => [
            lerp_u8(rgb[0], 178.0, 0.14),
            lerp_u8(rgb[1], 204.0, 0.18),
            lerp_u8(rgb[2], 150.0, 0.14),
        ],
        // Summer: sunlit warm olive-gold.
        1 => [
            lerp_u8(rgb[0], 218.0, 0.16),
            lerp_u8(rgb[1], 202.0, 0.14),
            lerp_u8(rgb[2], 144.0, 0.18),
        ],
        // Autumn: muted ochre-amber.
        2 => [
            lerp_u8(rgb[0], 208.0, 0.28),
            lerp_u8(rgb[1], 156.0, 0.24),
            lerp_u8(rgb[2], 106.0, 0.26),
        ],
        // Winter: cool pale frost over warm sandstone.
        _ => [
            lerp_u8(rgb[0], 226.0, 0.36),
            lerp_u8(rgb[1], 231.0, 0.38),
            lerp_u8(rgb[2], 235.0, 0.42),
        ],
    }
}

fn season_tint_water(rgb: [f32; 3], season: u8) -> [u8; 3] {
    if season == 3 {
        [
            lerp_u8(rgb[0], 170.0, 0.22),
            lerp_u8(rgb[1], 198.0, 0.22),
            lerp_u8(rgb[2], 216.0, 0.22),
        ]
    } else {
        [clamp_u8(rgb[0]), clamp_u8(rgb[1]), clamp_u8(rgb[2])]
    }
}

/// Cached static background pixmaps for all four seasons (`0..=3`), pre-rendered once per run.
pub struct ValleyRenderer {
    layout: MapLayout,
    backgrounds: [Pixmap; 4],
}

impl ValleyRenderer {
    pub fn new(state: &ValleyState, width: u32, height: u32) -> Result<Self, VideoError> {
        let layout = MapLayout::new(width, height, state.config.valley_size_cm.0);
        let terrain = &state.layout.terrain;
        let ground = &state.layout.ground;
        let water = &terrain.water;

        let mut h_min = i32::MAX;
        let mut h_max = i32::MIN;
        for &h in &terrain.height {
            h_min = h_min.min(h);
            h_max = h_max.max(h);
        }
        let h_span = (h_max - h_min).max(100) as f32;

        let make_bg = || Pixmap::new(width, height).ok_or(VideoError::CanvasAllocFailed);
        let mut bgs = [make_bg()?, make_bg()?, make_bg()?, make_bg()?];

        // Warm sandstone canvas base across entire frame.
        for bg in &mut bgs {
            bg.fill(Color::from_rgba8(242, 236, 226, 255));
            // Top HUD bar background.
            if let Some(hud_rect) = Rect::from_xywh(0.0, 0.0, width as f32, layout.hud_h as f32) {
                let hud_paint = solid_paint(232, 224, 210, 255);
                bg.fill_rect(hud_rect, &hud_paint, Transform::identity(), None);
            }
            // HUD divider hairline.
            if let Some(div) = Rect::from_xywh(0.0, layout.hud_h as f32 - 1.0, width as f32, 1.0) {
                let div_paint = solid_paint(198, 184, 162, 255);
                bg.fill_rect(div, &div_paint, Transform::identity(), None);
            }
            // Subtle frame around the valley map square.
            if let Some(frame) = Rect::from_xywh(
                layout.map_x as f32 - 1.0,
                layout.map_y as f32 - 1.0,
                layout.map_size as f32 + 2.0,
                layout.map_size as f32 + 2.0,
            ) {
                let frame_paint = solid_paint(186, 172, 150, 255);
                let frame_stroke = Stroke {
                    width: 1.5,
                    ..Default::default()
                };
                let mut pb = PathBuilder::new();
                pb.push_rect(frame);
                if let Some(p) = pb.finish() {
                    bg.stroke_path(&p, &frame_paint, &frame_stroke, Transform::identity(), None);
                }
            }
        }

        let cells_f = terrain.cells as f32;
        let cell_cm_f = terrain.cell_cm.0 as f32;
        let sample_step = (cells_f / layout.map_size.max(1) as f32).max(0.5);
        let patch_mask = water.shore.as_ref().map(|s| &s.patch_mask);

        let w_usize = width as usize;
        for py in 0..layout.map_size {
            let gy = ((py as f32) + 0.5) * cells_f / (layout.map_size as f32);
            let cy = (gy.floor() as usize).min(terrain.cells.saturating_sub(1));
            let dst_y = (layout.map_y + py) as usize;
            for px in 0..layout.map_size {
                let gx = ((px as f32) + 0.5) * cells_f / (layout.map_size as f32);
                let cx = (gx.floor() as usize).min(terrain.cells.saturating_sub(1));
                let cell = cy * terrain.cells + cx;
                let dst_x = (layout.map_x + px) as usize;
                let off = (dst_y * w_usize + dst_x) * 4;

                let is_patch = patch_mask.is_some_and(|m| m[cell]);
                let is_interior_water = !is_patch && water.body[cell] >= 0;

                if is_interior_water {
                    let depth = (water.level[cell] - water.bed[cell]).max(0) as f32;
                    let depth_t = (depth / 400.0).clamp(0.0, 1.0);
                    let base = [
                        82.0 - depth_t * 32.0,
                        136.0 - depth_t * 36.0,
                        164.0 - depth_t * 28.0,
                    ];
                    for (season, bg) in bgs.iter_mut().enumerate() {
                        let c = season_tint_water(base, season as u8);
                        let data = bg.data_mut();
                        data[off] = c[0];
                        data[off + 1] = c[1];
                        data[off + 2] = c[2];
                        data[off + 3] = 255;
                    }
                } else {
                    let h = sample_height(terrain, gx, gy);
                    let hx = sample_height(terrain, gx + sample_step, gy)
                        - sample_height(terrain, gx - sample_step, gy);
                    let hy = sample_height(terrain, gx, gy + sample_step)
                        - sample_height(terrain, gx, gy - sample_step);
                    let dx_cm = 2.0 * sample_step * cell_cm_f;
                    // NW directional light normal dot product for subtle relief shading.
                    let nx = -hx / dx_cm;
                    let ny = -hy / dx_cm;
                    let inv_len = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
                    let light = ((nx * -0.58 + ny * -0.58 + 0.57) * inv_len).clamp(0.0, 1.0);
                    let shade = 0.80 + light * 0.34;
                    let elev = (h - h_min as f32) / h_span;

                    let base_rgb = match ground[cell] {
                        DIRT => [212.0, 192.0, 158.0],
                        STONE => [180.0, 176.0, 168.0],
                        _ => [194.0, 199.0, 168.0],
                    };
                    let elev_boost = 0.90 + elev * 0.16;
                    let dry = [
                        base_rgb[0] * shade * elev_boost,
                        base_rgb[1] * shade * elev_boost,
                        base_rgb[2] * shade * elev_boost,
                    ];

                    for (season, bg) in bgs.iter_mut().enumerate() {
                        let c = season_tint_dry(dry, season as u8);
                        let data = bg.data_mut();
                        data[off] = c[0];
                        data[off + 1] = c[1];
                        data[off + 2] = c[2];
                        data[off + 3] = 255;
                    }
                }
            }
        }

        // Overlay clipped shoreline water triangles from BankGeometry for smooth river/lake edges.
        if let Some(shore) = &water.shore {
            let mut pb = PathBuilder::new();
            for patch in shore.patches.values() {
                for tri in patch.water.as_slice().as_chunks::<9>().0 {
                    let (x0, y0) = layout.to_px(tri[0], tri[1]);
                    let (x1, y1) = layout.to_px(tri[3], tri[4]);
                    let (x2, y2) = layout.to_px(tri[6], tri[7]);
                    pb.move_to(x0, y0);
                    pb.line_to(x1, y1);
                    pb.line_to(x2, y2);
                    pb.close();
                }
            }
            if let Some(water_path) = pb.finish() {
                for (season, bg) in bgs.iter_mut().enumerate() {
                    let c = season_tint_water([78.0, 132.0, 162.0], season as u8);
                    let paint = solid_paint(c[0], c[1], c[2], 255);
                    bg.fill_path(
                        &water_path,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }

        // Draw static color key in the left side margin when there is room.
        if layout.map_x >= 130 {
            for bg in &mut bgs {
                draw_static_legend(bg, &layout);
            }
        }

        Ok(Self {
            layout,
            backgrounds: bgs,
        })
    }

    /// Renders the current `state` snapshot into `pixmap` (must match configured width x height).
    pub fn render_frame(
        &self,
        state: &ValleyState,
        frame_index: u32,
        total_frames: u32,
        pixmap: &mut Pixmap,
    ) {
        let season = season_of(&state.config, state.minute) as usize;
        pixmap
            .data_mut()
            .copy_from_slice(self.backgrounds[season.min(3)].data());

        let layout = &self.layout;
        let scale = layout.map_size as f32 / 540.0;

        // Subtle atmospheric night tint when outside daylight hours.
        if !is_daylight(&state.config, state.minute)
            && let Some(rect) = Rect::from_xywh(
                layout.map_x as f32,
                layout.map_y as f32,
                layout.map_size as f32,
                layout.map_size as f32,
            )
        {
            let night_paint = solid_paint(26, 36, 56, 34);
            pixmap.fill_rect(rect, &night_paint, Transform::identity(), None);
        }

        // 1. Places scaled by live stock.
        let places = &state.layout.places;
        let berry_cap = capacity_of(&state.config, PlaceKind::BerryThicket).max(1) as f32;
        let hazel_cap = capacity_of(&state.config, PlaceKind::HazelThicket).max(1) as f32;
        let wood_cap = capacity_of(&state.config, PlaceKind::WoodStand).max(1) as f32;
        let stone_cap = capacity_of(&state.config, PlaceKind::StoneOutcrop).max(1) as f32;

        let bush_base = solid_paint(112, 134, 96, 82);
        let berry_full = solid_paint(168, 52, 76, 175);
        let hazel_base = solid_paint(134, 122, 82, 82);
        let hazel_full = solid_paint(184, 124, 48, 175);
        let wood_paint = solid_paint(58, 92, 54, 135);
        let log_ring = solid_paint(108, 74, 42, 145);
        let stone_paint = solid_paint(116, 114, 110, 175);

        for id in 0..places.count {
            let (px, py) = layout.to_px(places.x[id], places.y[id]);
            match places.kind[id] {
                PlaceKind::BerryThicket => {
                    let frac = (state.food_stock[id].max(0) as f32 / berry_cap).clamp(0.0, 1.0);
                    let r_base = (1.7 * scale).max(1.1);
                    fill_circle(pixmap, px, py, r_base, &bush_base);
                    if frac > 0.02 {
                        fill_circle(
                            pixmap,
                            px,
                            py,
                            r_base * (0.45 + 0.70 * frac.sqrt()),
                            &berry_full,
                        );
                    }
                }
                PlaceKind::HazelThicket => {
                    let frac = (state.food_stock[id].max(0) as f32 / hazel_cap).clamp(0.0, 1.0);
                    let r_base = (1.7 * scale).max(1.1);
                    fill_circle(pixmap, px, py, r_base, &hazel_base);
                    if frac > 0.02 {
                        fill_circle(
                            pixmap,
                            px,
                            py,
                            r_base * (0.45 + 0.70 * frac.sqrt()),
                            &hazel_full,
                        );
                    }
                }
                PlaceKind::WoodStand => {
                    let frac = (state.wood_stock[id].max(0) as f32 / wood_cap).clamp(0.0, 1.0);
                    let r = (1.5 + 2.1 * frac.sqrt()) * scale;
                    fill_circle(pixmap, px, py, r.max(1.2), &wood_paint);
                    if state.log_stock[id] > 0 {
                        stroke_circle(pixmap, px, py, r.max(1.2) + 0.7, 0.8, &log_ring);
                    }
                }
                PlaceKind::StoneOutcrop => {
                    let frac = (state.stone_stock[id].max(0) as f32 / stone_cap).clamp(0.0, 1.0);
                    let half = ((1.3 + 1.6 * frac.sqrt()) * scale).max(1.1);
                    if let Some(rect) =
                        Rect::from_xywh(px - half, py - half, half * 2.0, half * 2.0)
                    {
                        pixmap.fill_rect(rect, &stone_paint, Transform::identity(), None);
                    }
                }
            }
        }

        // 2. Active walking routes (subtle trails).
        let trail_paint = solid_paint(138, 86, 48, 92);
        let trail_stroke = Stroke {
            width: (1.2 * scale).max(0.8),
            ..Default::default()
        };
        for p in &state.foragers {
            if !p.alive {
                continue;
            }
            if let Some(task) = &p.task
                && task.kind == TaskKind::Walk
                && let Some(rid) = task.route_id
                && let Some(route) = state.route_paths.get(&rid)
                && !route.segments.is_empty()
            {
                let mut pb = PathBuilder::new();
                let first = &route.segments[0];
                let (sx, sy) = layout.to_px(first.start.x.0, first.start.y.0);
                pb.move_to(sx, sy);
                for seg in &route.segments {
                    let (ex, ey) = layout.to_px(seg.end.x.0, seg.end.y.0);
                    pb.line_to(ex, ey);
                }
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(
                        &path,
                        &trail_paint,
                        &trail_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }

        // 3. Group hearths & campfires.
        let ash_paint = solid_paint(92, 84, 76, 170);
        let fire_halo = solid_paint(244, 152, 42, 72);
        let fire_core = solid_paint(238, 108, 28, 240);
        for g in &state.groups {
            if g.dissolved_minute.is_some() {
                continue;
            }
            let (gx, gy) = layout.to_px(g.flag.x.0, g.flag.y.0);
            if g.fire_lit {
                fill_circle(pixmap, gx, gy, (9.0 * scale).max(5.0), &fire_halo);
                fill_circle(pixmap, gx, gy, (3.6 * scale).max(2.2), &fire_core);
            } else {
                stroke_circle(pixmap, gx, gy, (4.2 * scale).max(2.6), 1.4, &ash_paint);
            }
        }

        // 4. Huts (outlined when in progress, filled warm timber when whole).
        let hut_fill = solid_paint(136, 88, 52, 235);
        let hut_outline = solid_paint(68, 44, 26, 235);
        let hut_stroke = Stroke {
            width: 1.2,
            ..Default::default()
        };
        let mut huts_whole = 0usize;
        let mut huts_building = 0usize;
        for h in &state.huts {
            if h.abandoned_minute.is_some() {
                continue;
            }
            let (hx, hy) = layout.to_px(h.position.x.0, h.position.y.0);
            let half = (3.4 * scale).max(2.2);
            if let Some(rect) = Rect::from_xywh(hx - half, hy - half, half * 2.0, half * 2.0) {
                let mut pb = PathBuilder::new();
                pb.push_rect(rect);
                if let Some(path) = pb.finish() {
                    if h.logs >= state.config.hut_logs {
                        huts_whole += 1;
                        pixmap.fill_path(
                            &path,
                            &hut_fill,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    } else {
                        huts_building += 1;
                    }
                    pixmap.stroke_path(
                        &path,
                        &hut_outline,
                        &hut_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }

        // 5. Nut store piles beside living owners' hearths.
        let store_paint = solid_paint(212, 168, 46, 230);
        let mut total_stored_kcal = 0i64;
        for p in &state.foragers {
            if !p.alive {
                continue;
            }
            let sk = store_kcal(&p.store);
            total_stored_kcal += sk;
            if sk > 0 {
                let (hx, hy) = layout.to_px(p.hearth.x.0, p.hearth.y.0);
                let frac = (sk as f32 / 80_000.0).clamp(0.15, 1.0);
                let r = (1.6 + 2.2 * frac.sqrt()) * scale;
                fill_circle(pixmap, hx + r + 1.5, hy - r, r.max(1.4), &store_paint);
            }
        }

        // 6. Living people (adults, children scaled smaller, carried babies beside carriers).
        let halo_paint = solid_paint(250, 246, 238, 225);
        let loner_paint = solid_paint(36, 32, 28, 255);
        let mut alive = 0usize;
        let mut under_15 = 0usize;
        let mut deaths = 0usize;
        let births = state.days.iter().map(|d| d.births).sum::<i64>() + state.today.births;
        let groups_standing = state
            .groups
            .iter()
            .filter(|g| g.dissolved_minute.is_none())
            .count();

        for p in &state.foragers {
            if !p.alive {
                deaths += 1;
                continue;
            }
            alive += 1;
            let years = age_years(age_milli(&state.config, p.birth_minute, state.minute));
            if years < 15 {
                under_15 += 1;
            }
            let pos = valley_core::tasks::position_at_map(
                &state.route_paths,
                p.position,
                p.task.as_ref(),
                state.minute,
            );
            let (mut x, mut y) = layout.to_px(pos.x.0, pos.y.0);
            let carried = p.task.as_ref().is_some_and(|t| t.kind == TaskKind::Carried);
            if carried {
                x += (2.6 * scale).max(1.8);
                y -= (2.2 * scale).max(1.4);
            }
            let r = if years < 3 || carried {
                (1.9 * scale).max(1.4)
            } else if years < 15 {
                (2.7 * scale).max(2.0)
            } else {
                (3.8 * scale).max(2.8)
            };
            fill_circle(pixmap, x, y, r + 1.0, &halo_paint);
            if let Some(gid) = p.group_id {
                let rgb = GROUP_PALETTE[gid % GROUP_PALETTE.len()];
                let paint = solid_paint(rgb.0, rgb.1, rgb.2, 255);
                fill_circle(pixmap, x, y, r, &paint);
            } else {
                fill_circle(pixmap, x, y, r, &loner_paint);
            }
        }

        // 7. Top HUD bar text.
        draw_hud(
            pixmap,
            layout,
            state,
            alive,
            under_15,
            births,
            deaths,
            total_stored_kcal,
        );

        // 8. Right-side live summary panel when canvas has side margin space.
        if layout.width - (layout.map_x + layout.map_size) >= 130 {
            draw_right_panel(
                pixmap,
                layout,
                state,
                groups_standing,
                huts_whole,
                huts_building,
                state.totals.axes_made,
                state.totals.swapped_wood,
            );
        }

        // 9. Bottom progress bar.
        let denom = total_frames.max(1) as f32;
        let bar_y = (layout.height - layout.bar_h) as f32 + (layout.bar_h as f32 - 5.0) * 0.5;
        let bar_x = layout.map_x as f32;
        let bar_w = layout.map_size as f32;
        let bg_bar = solid_paint(216, 206, 190, 255);
        let fg_bar = solid_paint(158, 91, 46, 255);
        if let Some(rect) = Rect::from_xywh(bar_x, bar_y, bar_w, 5.0) {
            pixmap.fill_rect(rect, &bg_bar, Transform::identity(), None);
        }
        let fill_w = (bar_w * ((frame_index + 1) as f32 / denom)).max(2.0);
        if let Some(rect) = Rect::from_xywh(bar_x, bar_y, fill_w, 5.0) {
            pixmap.fill_rect(rect, &fg_bar, Transform::identity(), None);
        }
    }
}

fn season_name(season: u8) -> &'static str {
    match season {
        0 => "SPRING",
        1 => "SUMMER",
        2 => "AUTUMN",
        _ => "WINTER",
    }
}

fn format_kcal(kcal: i64) -> String {
    if kcal >= 1_000_000 {
        format!("{}.{}M", kcal / 1_000_000, (kcal % 1_000_000) / 100_000)
    } else if kcal >= 1_000 {
        format!("{}K", kcal / 1_000)
    } else {
        kcal.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hud(
    pixmap: &mut Pixmap,
    layout: &MapLayout,
    state: &ValleyState,
    alive: usize,
    under_15: usize,
    births: i64,
    deaths: usize,
    stored_kcal: i64,
) {
    let day = day_of(state.minute) + 1;
    let yr = year_of(&state.config, state.minute) + 1;
    let doy = day_of_year(&state.config, state.minute) + 1;
    let season = season_name(season_of(&state.config, state.minute));
    let phase = if is_daylight(&state.config, state.minute) {
        "DAYLIGHT"
    } else {
        "NIGHT"
    };

    let pad = (layout.width / 48).clamp(8, 24) as i32;
    let ink = [42u8, 36, 30];
    let muted = [110u8, 96, 80];
    let accent = [156u8, 86, 40];

    let left = format!(
        "DAY {day}  YR {yr} ({doy}/{})  {season}",
        state.config.days_per_year
    );
    let mid = format!("ALIVE {alive} (U15:{under_15})  B:{births}  D:{deaths}");
    let right = if layout.width >= 640 {
        format!("STORE {}  {phase}", format_kcal(stored_kcal))
    } else {
        format!("ST {}", format_kcal(stored_kcal))
    };

    let fits = |sc: i32| {
        let lw = text_width(&left, sc);
        let mw = text_width(&mid, sc);
        let rw = text_width(&right, sc);
        let mx = ((layout.width as i32) - mw) / 2;
        let rx = (layout.width as i32) - pad - rw;
        mx > pad + lw + 10 && rx > mx + mw + 8
    };
    let chosen_scale = if layout.height >= 480 && fits(2) {
        Some(2)
    } else if fits(1) {
        Some(1)
    } else {
        None
    };

    if let Some(sc) = chosen_scale {
        let text_h = 7 * sc;
        let y = ((layout.hud_h as i32) - text_h) / 2;
        let mw = text_width(&mid, sc);
        let rw = text_width(&right, sc);
        let mx = ((layout.width as i32) - mw) / 2;
        let rx = (layout.width as i32) - pad - rw;
        draw_text(pixmap, pad, y, sc, &left, ink);
        draw_text(pixmap, mx, y, sc, &mid, accent);
        draw_text(pixmap, rx, y, sc, &right, muted);
    } else {
        let sc = 1;
        let y = ((layout.hud_h as i32) - 7 * sc) / 2;
        let compact = format!("D{day} {season} A{alive} ST{}", format_kcal(stored_kcal));
        draw_text(pixmap, pad, y, sc, &compact, ink);
    }
}

fn draw_static_legend(pixmap: &mut Pixmap, layout: &MapLayout) {
    let x = 18i32;
    let mut y = layout.map_y as i32 + 12;
    let scale = if layout.height >= 640 { 2 } else { 1 };
    let row_step = if layout.height >= 640 { 24 } else { 18 };
    let ink = [52u8, 44, 36];
    let title = [120u8, 104, 86];

    draw_text(pixmap, x, y, scale, "KEY", title);
    y += row_step;

    let items: [([u8; 3], &str, bool); 9] = [
        ([168, 52, 76], "BERRIES", false),
        ([184, 124, 48], "HAZEL NUTS", false),
        ([58, 92, 54], "WOOD STAND", false),
        ([116, 114, 110], "STONE", true),
        ([238, 108, 28], "LIT FIRE", false),
        ([136, 88, 52], "HUT", true),
        ([212, 168, 46], "NUT STORE", false),
        ([176, 82, 45], "GROUP MEMBER", false),
        ([36, 32, 28], "LONER", false),
    ];

    for (rgb, label, square) in items {
        let paint = solid_paint(rgb[0], rgb[1], rgb[2], 255);
        let cx = (x + 6) as f32;
        let cy = (y + (3 * scale)) as f32;
        if square {
            if let Some(rect) = Rect::from_xywh(cx - 4.0, cy - 4.0, 8.0, 8.0) {
                pixmap.fill_rect(rect, &paint, Transform::identity(), None);
            }
        } else {
            fill_circle(pixmap, cx, cy, 4.2, &paint);
        }
        draw_text(pixmap, x + 18, y, scale, label, ink);
        y += row_step;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_right_panel(
    pixmap: &mut Pixmap,
    layout: &MapLayout,
    state: &ValleyState,
    groups: usize,
    huts_whole: usize,
    huts_building: usize,
    axes_made: usize,
    swapped_wood: i64,
) {
    let x = (layout.map_x + layout.map_size + 18) as i32;
    let mut y = layout.map_y as i32 + 12;
    let scale = if layout.height >= 640 { 2 } else { 1 };
    let row_step = if layout.height >= 640 { 24 } else { 18 };
    let title = [120u8, 104, 86];
    let ink = [52u8, 44, 36];

    draw_text(pixmap, x, y, scale, "VALLEY", title);
    y += row_step;
    draw_text(pixmap, x, y, scale, &format!("GROUPS {groups}"), ink);
    y += row_step;
    draw_text(pixmap, x, y, scale, &format!("HUTS {huts_whole}"), ink);
    y += row_step;
    if huts_building > 0 {
        draw_text(pixmap, x, y, scale, &format!("BUILD {huts_building}"), ink);
        y += row_step;
    }
    draw_text(pixmap, x, y, scale, &format!("AXES {axes_made}"), ink);
    y += row_step;
    draw_text(pixmap, x, y, scale, &format!("SWAPS {swapped_wood}"), ink);
    y += row_step * 2;
    draw_text(
        pixmap,
        x,
        y,
        scale,
        &format!("SEED {}", state.config.seed),
        title,
    );
    y += row_step;
    draw_text(
        pixmap,
        x,
        y,
        scale,
        &format!("WORLD {}KM", state.config.valley_size_cm.0 / 100_000),
        title,
    );
}

/// 5x7 crisp bitmap font glyphs (rows from top to bottom, bit 4 is leftmost pixel).
fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00; 7],
    }
}

fn text_width(text: &str, scale: i32) -> i32 {
    if text.is_empty() {
        return 0;
    }
    ((text.len() as i32) * 6 - 1) * scale
}

fn draw_text(pixmap: &mut Pixmap, x: i32, y: i32, scale: i32, text: &str, rgb: [u8; 3]) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let mut cx = x;
    for ch in text.chars() {
        let rows = glyph(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5i32 {
                if ((bits >> (4 - rx)) & 1) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    let py = y + (ry as i32) * scale + sy;
                    if py < 0 || py >= h {
                        continue;
                    }
                    for sx in 0..scale {
                        let px = cx + rx * scale + sx;
                        if px < 0 || px >= w {
                            continue;
                        }
                        let off = ((py as usize) * (w as usize) + (px as usize)) * 4;
                        data[off] = rgb[0];
                        data[off + 1] = rgb[1];
                        data[off + 2] = rgb[2];
                        data[off + 3] = 255;
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

/// Runs a real Life 19 simulation and streams rendered top-down RGBA frames into `ffmpeg`.
pub fn render_valley_mp4(
    config: &RenderConfig,
    output_path: &Path,
) -> Result<(u32, u64), VideoError> {
    let video_cfg = config.video_config()?;
    let valley_cfg = config.valley_config()?;
    let mut state = create_valley_with_shore(valley_cfg, true)
        .map_err(|e| VideoError::InvalidConfig(format!("create_valley failed: {e}")))?;
    state.record_events = false;
    let renderer = ValleyRenderer::new(&state, config.width, config.height)?;
    state.release_render_geometry();

    let mut workspace = ValleyWorkspace::for_valley(&state);
    let total_minutes = i64::from(config.days) * MINUTES_PER_DAY;
    let bytes = encode_mp4_with_ffmpeg(&video_cfg, output_path, |frame_idx, pixmap| {
        let target_min = (i64::from(frame_idx) * config.minutes_per_frame).min(total_minutes);
        advance_valley_with_cache(&mut state, Minute(target_min), &mut workspace);
        renderer.render_frame(&state, frame_idx, video_cfg.frames, pixmap);
    })?;

    Ok((video_cfg.frames, bytes))
}
