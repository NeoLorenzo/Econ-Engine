//! Orbit/pan/zoom 3D camera, coordinate conversion, and screen-space picking.
//!
//! World space is right-handed Y-up in **metres**, centered on the valley:
//! - `+X` = East = `(x_cm - half_cm) / 100.0`
//! - `+Y` = Up   = `h_cm / 100.0`
//! - `+Z` = South = `(y_cm - half_cm) / 100.0` (`-Z` = North)

use glam::{Mat4, Vec2, Vec3, Vec4};

pub const MIN_DISTANCE: f32 = 12.0;
pub const MAX_DISTANCE_FACTOR: f32 = 2.0;
pub const MIN_PITCH: f32 = 0.09; // ~5 deg above horizon
pub const MAX_PITCH: f32 = 1.50; // ~86 deg near zenith

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub target: Vec3,
    /// Azimuth in radians; 0 looks from South toward North (`+Z -> -Z`).
    pub yaw: f32,
    /// Elevation angle above horizontal in radians.
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
    pub valley_size_m: f32,
    pub max_distance: f32,
    pub follow_lock: bool,
}

impl Camera {
    pub fn for_valley(valley_size_m: f32, mean_height_m: f32) -> Self {
        let size = valley_size_m.max(100.0);
        let max_distance = (size * MAX_DISTANCE_FACTOR).max(6_500.0);
        Self {
            target: Vec3::new(0.0, mean_height_m, 0.0),
            yaw: 0.38,
            pitch: 0.62,
            distance: (size * 0.72).clamp(120.0, max_distance),
            fov_y: 46.0_f32.to_radians(),
            valley_size_m: size,
            max_distance,
            follow_lock: false,
        }
    }

    pub fn reset(&mut self, mean_height_m: f32) {
        self.target = Vec3::new(0.0, mean_height_m, 0.0);
        self.yaw = 0.38;
        self.pitch = 0.62;
        self.distance = (self.valley_size_m * 0.72).clamp(120.0, self.max_distance);
        self.follow_lock = false;
    }

    pub fn focus_closeup(&mut self, world_pos: Vec3) {
        self.target = world_pos;
        self.distance = 44.0;
        self.pitch = 0.36;
    }

    #[inline]
    pub fn eye(&self) -> Vec3 {
        let cos_p = self.pitch.cos();
        let offset = Vec3::new(
            self.distance * cos_p * self.yaw.sin(),
            self.distance * self.pitch.sin(),
            self.distance * cos_p * self.yaw.cos(),
        );
        self.target + offset
    }

    #[inline]
    pub fn near_far(&self) -> (f32, f32) {
        let near = (self.distance * 0.008).clamp(0.4, 25.0);
        let far = (self.valley_size_m * 5.0 + self.distance * 2.0).max(16_000.0);
        (near, far)
    }

    #[inline]
    pub fn view_matrix(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    #[inline]
    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        let (near, far) = self.near_far();
        glam::camera::rh::proj::directx::perspective(self.fov_y, aspect.max(0.05), near, far)
    }

    #[inline]
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.proj_matrix(aspect) * self.view_matrix()
    }

    pub fn orbit(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.yaw = (self.yaw + delta_yaw).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + delta_pitch).clamp(MIN_PITCH, MAX_PITCH);
    }

    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, self.max_distance);
    }

    /// Pan along the ground XZ plane in screen-aligned directions (`right`, `forward`).
    pub fn pan_ground(&mut self, right_m: f32, forward_m: f32) {
        let (sy, cy) = self.yaw.sin_cos();
        let right = Vec3::new(cy, 0.0, -sy);
        let forward = Vec3::new(-sy, 0.0, -cy);
        self.target += right * right_m + forward * forward_m;
        self.clamp_target();
    }

    /// Pan from pixel drag deltas inside the viewport.
    pub fn pan_pixels(&mut self, dx: f32, dy: f32, viewport_h: f32) {
        let scale = (2.0 * self.distance * (self.fov_y * 0.5).tan()) / viewport_h.max(1.0);
        let right_m = -dx * scale;
        let forward_m = dy * scale / self.pitch.sin().max(0.28);
        self.pan_ground(right_m, forward_m);
    }

    pub fn clamp_target(&mut self) {
        let half = self.valley_size_m * 0.55;
        self.target.x = self.target.x.clamp(-half, half);
        self.target.z = self.target.z.clamp(-half, half);
    }

    /// Convert a world coordinate to viewport pixel coordinates `(x, y)` (top-left origin).
    pub fn project_to_screen(&self, world_pos: Vec3, viewport_size: Vec2) -> Option<(Vec2, f32)> {
        let aspect = viewport_size.x / viewport_size.y.max(1.0);
        let vp = self.view_proj(aspect);
        let clip = vp * Vec4::from((world_pos, 1.0));
        if clip.w <= 0.001 {
            return None;
        }
        let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
        if ndc.z < 0.0 || ndc.z > 1.0 {
            return None;
        }
        let sx = (ndc.x * 0.5 + 0.5) * viewport_size.x;
        let sy = (0.5 - ndc.y * 0.5) * viewport_size.y;
        Some((Vec2::new(sx, sy), clip.w))
    }

    /// Pick the closest entity in screen space within `max_radius_px`.
    pub fn pick_nearest_screen<I>(
        &self,
        click_px: Vec2,
        viewport_size: Vec2,
        max_radius_px: f32,
        candidates: I,
    ) -> Option<usize>
    where
        I: IntoIterator<Item = (usize, Vec3)>,
    {
        let r2 = max_radius_px * max_radius_px;
        let mut best: Option<(usize, f32, f32)> = None;
        for (id, pos) in candidates {
            let Some((sp, depth)) = self.project_to_screen(pos, viewport_size) else {
                continue;
            };
            let d2 = (sp - click_px).length_squared();
            if d2 <= r2 {
                let replace = match best {
                    None => true,
                    Some((_, best_d2, best_depth)) => {
                        d2 < best_d2 - 4.0 || ((d2 - best_d2).abs() <= 4.0 && depth < best_depth)
                    }
                };
                if replace {
                    best = Some((id, d2, depth));
                }
            }
        }
        best.map(|(id, _, _)| id)
    }

    /// Map valley centimetre coordinates `(x_cm, h_cm, y_cm)` to centered 3D metres.
    #[inline]
    pub fn cm_to_world(x_cm: i32, h_cm: i32, y_cm: i32, half_cm: f32) -> Vec3 {
        Vec3::new(
            (x_cm as f32 - half_cm) * 0.01,
            h_cm as f32 * 0.01,
            (y_cm as f32 - half_cm) * 0.01,
        )
    }

    /// Convert centered 3D metres `(x, z)` back to valley `[0, 1]` UV coordinates for the minimap.
    #[inline]
    pub fn world_to_uv(&self, world_pos: Vec3) -> Vec2 {
        let half = self.valley_size_m * 0.5;
        Vec2::new(
            ((world_pos.x + half) / self.valley_size_m).clamp(0.0, 1.0),
            ((world_pos.z + half) / self.valley_size_m).clamp(0.0, 1.0),
        )
    }

    /// Convert minimap `[0, 1]` UV back to centered 3D world `(x, target.y, z)`.
    #[inline]
    pub fn uv_to_world_xz(&self, u: f32, v: f32) -> Vec3 {
        let half = self.valley_size_m * 0.5;
        Vec3::new(
            u.clamp(0.0, 1.0) * self.valley_size_m - half,
            self.target.y,
            v.clamp(0.0, 1.0) * self.valley_size_m - half,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_projects_target_to_viewport_center() {
        let cam = Camera::for_valley(4_000.0, 15.0);
        let vp = Vec2::new(1280.0, 720.0);
        let (sp, w) = cam.project_to_screen(cam.target, vp).expect("visible");
        assert!(w > 0.0);
        assert!((sp.x - 640.0).abs() < 1.0, "x={}", sp.x);
        assert!((sp.y - 360.0).abs() < 1.0, "y={}", sp.y);
    }

    #[test]
    fn orbit_and_zoom_respect_bounds() {
        let mut cam = Camera::for_valley(4_000.0, 0.0);
        cam.orbit(1.0, 10.0);
        assert!(cam.pitch <= MAX_PITCH + 1e-6);
        cam.orbit(0.0, -20.0);
        assert!(cam.pitch >= MIN_PITCH - 1e-6);
        cam.zoom(0.0001);
        assert!((cam.distance - MIN_DISTANCE).abs() < 1e-6);
        cam.zoom(10_000.0);
        assert!((cam.distance - cam.max_distance).abs() < 1e-6);
    }

    #[test]
    fn picking_selects_closest_projected_person() {
        let cam = Camera::for_valley(4_000.0, 0.0);
        let vp = Vec2::new(1000.0, 800.0);
        let pick = cam.pick_nearest_screen(
            Vec2::new(500.0, 400.0),
            vp,
            24.0,
            [
                (7, Vec3::new(0.0, 0.0, 0.0)),
                (9, Vec3::new(400.0, 0.0, -200.0)),
            ],
        );
        assert_eq!(pick, Some(7));

        let miss = cam.pick_nearest_screen(
            Vec2::new(10.0, 10.0),
            vp,
            12.0,
            [(7, Vec3::new(0.0, 0.0, 0.0))],
        );
        assert_eq!(miss, None);
    }
}
