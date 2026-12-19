//! Procedural low-poly 3D geometry builders (unit meshes + terrain mesh conversion).
//!
//! Pure deterministic flat-shaded geometry; zero simulation RNG used.

use std::f32::consts::TAU;

use glam::{Mat4, Vec3};

use crate::season::{
    BERRY_RED, BIRCH_TRUNK, EMBER_DARK, FIREWOOD_BROWN, FLAME_ORANGE, HUT_LOG, NUT_BROWN,
    PINE_CROWN, ROCK_GREY, SKIN_TONE, TRUNK_BROWN,
};
use crate::snapshot::RawTri;

/// Stride: 10 floats (`pos[3], normal[3], color[3], kind[1]`) = 40 bytes.
pub const TERRAIN_FLOATS_PER_VERT: usize = 10;
/// Stride: 10 floats (`pos[3], normal[3], color[3], mat_kind[1]`) = 40 bytes.
/// `mat_kind`:
/// - `0.0` = matte static color (trunks, bark, rock, skin, nuts, ash)
/// - `1.0` = birch/hazel deciduous foliage (multiplied by `foliage_color` passed per mesh uniform or instance color)
/// - `2.0` = emissive campfire flame (flickers, ignores shadows)
/// - `3.0` = tinted by `instance.color` (people tunics, camp rings, markers, seasonal canopies)
/// - `4.0` = fruiting berries (visible only when `flags > 0.5`)
pub const MODEL_FLOATS_PER_VERT: usize = 10;
/// Stride: 20 floats (`model[16], color[3], flags[1]`) = 80 bytes per instance.
pub const INSTANCE_FLOATS: usize = 20;
/// Stride: 7 floats (`pos[3], color[4]`) = 28 bytes per line vertex.
pub const LINE_FLOATS_PER_VERT: usize = 7;

#[derive(Debug, Clone, Default)]
pub struct ModelMeshData {
    pub floats: Vec<f32>,
}

impl ModelMeshData {
    pub fn vertex_count(&self) -> u32 {
        (self.floats.len() / MODEL_FLOATS_PER_VERT) as u32
    }

    pub fn push_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: [f32; 3], mat_kind: f32) {
        let ab = b - a;
        let ac = c - a;
        let n = ab.cross(ac).normalize_or(Vec3::Y);
        for p in [a, b, c] {
            self.floats.extend_from_slice(&[
                p.x, p.y, p.z, n.x, n.y, n.z, color[0], color[1], color[2], mat_kind,
            ]);
        }
    }

    pub fn push_quad(
        &mut self,
        a: Vec3,
        b: Vec3,
        c: Vec3,
        d: Vec3,
        color: [f32; 3],
        mat_kind: f32,
    ) {
        self.push_tri(a, b, c, color, mat_kind);
        self.push_tri(a, c, d, color, mat_kind);
    }

    /// Right-handed closed tapered cylinder (`r0` at `y0`, `r1` at `y1`) centered at `origin_xz`.
    #[allow(clippy::too_many_arguments)]
    pub fn push_cylinder(
        &mut self,
        offset: Vec3,
        r0: f32,
        r1: f32,
        height: f32,
        sides: usize,
        color: [f32; 3],
        mat_kind: f32,
    ) {
        let y0 = offset.y;
        let y1 = offset.y + height;
        for i in 0..sides {
            let a0 = (i as f32 / sides as f32) * TAU;
            let a1 = ((i + 1) as f32 / sides as f32) * TAU;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let p00 = Vec3::new(offset.x + r0 * c0, y0, offset.z + r0 * s0);
            let p10 = Vec3::new(offset.x + r0 * c1, y0, offset.z + r0 * s1);
            let p01 = Vec3::new(offset.x + r1 * c0, y1, offset.z + r1 * s0);
            let p11 = Vec3::new(offset.x + r1 * c1, y1, offset.z + r1 * s1);
            self.push_quad(p00, p01, p11, p10, color, mat_kind);
            if r1 > 0.001 {
                self.push_tri(Vec3::new(offset.x, y1, offset.z), p11, p01, color, mat_kind);
            }
            if r0 > 0.001 {
                self.push_tri(Vec3::new(offset.x, y0, offset.z), p00, p10, color, mat_kind);
            }
        }
    }

    /// Faceted cone (`r` at `y0`, tip at `y0 + height`).
    pub fn push_cone(
        &mut self,
        offset: Vec3,
        radius: f32,
        height: f32,
        sides: usize,
        color: [f32; 3],
        mat_kind: f32,
    ) {
        let tip = Vec3::new(offset.x, offset.y + height, offset.z);
        let base_c = Vec3::new(offset.x, offset.y, offset.z);
        for i in 0..sides {
            let a0 = (i as f32 / sides as f32) * TAU;
            let a1 = ((i + 1) as f32 / sides as f32) * TAU;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let p0 = Vec3::new(offset.x + radius * c0, offset.y, offset.z + radius * s0);
            let p1 = Vec3::new(offset.x + radius * c1, offset.y, offset.z + radius * s1);
            self.push_tri(p0, tip, p1, color, mat_kind);
            self.push_tri(base_c, p0, p1, color, mat_kind);
        }
    }

    /// Low-poly faceted ellipsoid/diamond-sphere made from stacked latitude bands.
    #[allow(clippy::too_many_arguments)]
    pub fn push_blob(
        &mut self,
        center: Vec3,
        rx: f32,
        ry: f32,
        rz: f32,
        segs: usize,
        rings: usize,
        color: [f32; 3],
        mat_kind: f32,
    ) {
        for r in 0..rings {
            let v0 = -0.5 * std::f32::consts::PI + (r as f32 / rings as f32) * std::f32::consts::PI;
            let v1 = -0.5 * std::f32::consts::PI
                + ((r + 1) as f32 / rings as f32) * std::f32::consts::PI;
            let (sy0, cy0) = v0.sin_cos();
            let (sy1, cy1) = v1.sin_cos();
            for s in 0..segs {
                let u0 = (s as f32 / segs as f32) * TAU;
                let u1 = ((s + 1) as f32 / segs as f32) * TAU;
                let p00 = center + Vec3::new(rx * cy0 * u0.cos(), ry * sy0, rz * cy0 * u0.sin());
                let p10 = center + Vec3::new(rx * cy0 * u1.cos(), ry * sy0, rz * cy0 * u1.sin());
                let p01 = center + Vec3::new(rx * cy1 * u0.cos(), ry * sy1, rz * cy1 * u0.sin());
                let p11 = center + Vec3::new(rx * cy1 * u1.cos(), ry * sy1, rz * cy1 * u1.sin());
                if r > 0 {
                    self.push_tri(p00, p01, p10, color, mat_kind);
                }
                if r + 1 < rings {
                    self.push_tri(p10, p01, p11, color, mat_kind);
                }
            }
        }
    }

    pub fn push_box(&mut self, center: Vec3, half: Vec3, color: [f32; 3], mat_kind: f32) {
        let p = [
            center + Vec3::new(-half.x, -half.y, -half.z),
            center + Vec3::new(half.x, -half.y, -half.z),
            center + Vec3::new(half.x, half.y, -half.z),
            center + Vec3::new(-half.x, half.y, -half.z),
            center + Vec3::new(-half.x, -half.y, half.z),
            center + Vec3::new(half.x, -half.y, half.z),
            center + Vec3::new(half.x, half.y, half.z),
            center + Vec3::new(-half.x, half.y, half.z),
        ];
        // Front (+Z)
        self.push_quad(p[4], p[7], p[6], p[5], color, mat_kind);
        // Back (-Z)
        self.push_quad(p[1], p[2], p[3], p[0], color, mat_kind);
        // Right (+X)
        self.push_quad(p[5], p[6], p[2], p[1], color, mat_kind);
        // Left (-X)
        self.push_quad(p[0], p[3], p[7], p[4], color, mat_kind);
        // Top (+Y)
        self.push_quad(p[7], p[3], p[2], p[6], color, mat_kind);
        // Bottom (-Y)
        self.push_quad(p[0], p[4], p[5], p[1], color, mat_kind);
    }
}

/// Convert `RawTri` heightfield/water triangles into flat-shaded GPU vertices (`+Y` normals enforced).
pub fn build_terrain_vertices(triangles: &[RawTri]) -> Vec<f32> {
    let mut floats = Vec::with_capacity(triangles.len() * 3 * TERRAIN_FLOATS_PER_VERT);
    for tri in triangles {
        let p0 = Vec3::from_array(tri.p0);
        let mut p1 = Vec3::from_array(tri.p1);
        let mut p2 = Vec3::from_array(tri.p2);
        let mut n = (p1 - p0).cross(p2 - p0).normalize_or(Vec3::Y);
        if n.y < 0.0 {
            std::mem::swap(&mut p1, &mut p2);
            n = -n;
        }
        for p in [p0, p1, p2] {
            floats.extend_from_slice(&[
                p.x,
                p.y,
                p.z,
                n.x,
                n.y,
                n.z,
                tri.color[0],
                tri.color[1],
                tri.color[2],
                tri.kind,
            ]);
        }
    }
    floats
}

/// Pack a model matrix + RGB color + float flags into `INSTANCE_FLOATS` floats.
#[inline]
pub fn push_instance(out: &mut Vec<f32>, transform: Mat4, color: [f32; 3], flags: f32) {
    out.extend_from_slice(&transform.to_cols_array());
    out.extend_from_slice(&[color[0], color[1], color[2], flags]);
}

#[inline]
pub fn push_line_segment(out: &mut Vec<f32>, a: [f32; 3], b: [f32; 3], color: [f32; 4]) {
    out.extend_from_slice(&[a[0], a[1], a[2], color[0], color[1], color[2], color[3]]);
    out.extend_from_slice(&[b[0], b[1], b[2], color[0], color[1], color[2], color[3]]);
}

/// Berry thicket: clustered low bushes (`mat_kind = 3.0`, tinted by instance bilberry color) + red berries (`4.0`).
pub fn mesh_berry_thicket() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_blob(
        Vec3::new(0.0, 0.65, 0.0),
        1.15,
        0.72,
        1.08,
        7,
        4,
        [1.0, 1.0, 1.0],
        3.0,
    );
    m.push_blob(
        Vec3::new(0.75, 0.45, 0.45),
        0.75,
        0.50,
        0.70,
        6,
        3,
        [0.92, 0.96, 0.90],
        3.0,
    );
    m.push_blob(
        Vec3::new(-0.68, 0.42, -0.35),
        0.72,
        0.48,
        0.68,
        6,
        3,
        [0.95, 0.95, 0.92],
        3.0,
    );
    // Visible red berries only when `flags > 0.5`.
    for (x, y, z) in [
        (0.55, 0.98, 0.68),
        (-0.42, 1.06, 0.52),
        (0.18, 1.18, -0.45),
        (-0.85, 0.72, -0.15),
        (0.98, 0.75, 0.30),
        (0.05, 0.95, 0.96),
    ] {
        m.push_blob(Vec3::new(x, y, z), 0.14, 0.14, 0.14, 5, 2, BERRY_RED, 4.0);
    }
    m
}

/// Hazel thicket: multi-stem woody clump + tall airy deciduous leaf crowns (`mat_kind = 3.0`).
pub fn mesh_hazel_thicket() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    for (ox, oz, tilt) in [(-0.22, 0.0, 0.12), (0.24, 0.18, -0.14), (0.0, -0.24, 0.08)] {
        m.push_cylinder(Vec3::new(ox, 0.0, oz), 0.12, 0.08, 2.2, 5, TRUNK_BROWN, 0.0);
        m.push_blob(
            Vec3::new(ox + tilt * 3.0, 2.55, oz - tilt * 2.0),
            0.95,
            1.15,
            0.90,
            6,
            3,
            [1.0, 1.0, 1.0],
            3.0,
        );
    }
    m.push_blob(
        Vec3::new(0.0, 3.0, 0.0),
        1.15,
        1.05,
        1.05,
        6,
        3,
        [0.94, 0.98, 0.90],
        3.0,
    );
    m
}

/// Evergreen Scots pine: tapered trunk + 3 stacked dark-green faceted cones.
pub fn mesh_pine_tree() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cylinder(Vec3::ZERO, 0.30, 0.16, 4.2, 6, TRUNK_BROWN, 0.0);
    m.push_cone(Vec3::new(0.0, 2.8, 0.0), 2.35, 3.6, 7, PINE_CROWN, 0.0);
    m.push_cone(
        Vec3::new(0.0, 4.8, 0.0),
        1.85,
        3.2,
        7,
        [
            PINE_CROWN[0] * 1.12,
            PINE_CROWN[1] * 1.10,
            PINE_CROWN[2] * 1.05,
        ],
        0.0,
    );
    m.push_cone(
        Vec3::new(0.0, 6.6, 0.0),
        1.25,
        2.9,
        6,
        [
            PINE_CROWN[0] * 1.24,
            PINE_CROWN[1] * 1.22,
            PINE_CROWN[2] * 1.12,
        ],
        0.0,
    );
    m
}

/// Silver birch: pale slender trunk + seasonal deciduous ovoid crown (`mat_kind = 3.0`).
pub fn mesh_birch_tree() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cylinder(Vec3::ZERO, 0.22, 0.11, 5.2, 6, BIRCH_TRUNK, 0.0);
    m.push_blob(
        Vec3::new(0.0, 5.9, 0.0),
        1.9,
        2.5,
        1.75,
        7,
        4,
        [1.0, 1.0, 1.0],
        3.0,
    );
    m.push_blob(
        Vec3::new(0.85, 5.1, 0.55),
        1.15,
        1.45,
        1.05,
        6,
        3,
        [0.95, 0.96, 0.92],
        3.0,
    );
    m
}

/// Angular stone outcrop cluster.
pub fn mesh_stone_outcrop() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_blob(
        Vec3::new(0.0, 0.55, 0.0),
        1.55,
        0.85,
        1.25,
        6,
        3,
        ROCK_GREY,
        0.0,
    );
    m.push_blob(
        Vec3::new(1.05, 0.38, 0.65),
        0.95,
        0.58,
        0.85,
        5,
        2,
        [
            ROCK_GREY[0] * 0.86,
            ROCK_GREY[1] * 0.86,
            ROCK_GREY[2] * 0.88,
        ],
        0.0,
    );
    m.push_blob(
        Vec3::new(-0.95, 0.35, -0.55),
        0.85,
        0.55,
        0.78,
        5,
        2,
        [
            ROCK_GREY[0] * 1.06,
            ROCK_GREY[1] * 1.04,
            ROCK_GREY[2] * 1.00,
        ],
        0.0,
    );
    m
}

/// Single pitched hut log (instanced around a hut center so huts grow log by log!).
pub fn mesh_hut_log() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    // Base rests near (0, 0, 1.75), leaning inward to apex near (0, 2.55, 0.0).
    let base = Vec3::new(0.0, 0.0, 1.75);
    let top = Vec3::new(0.0, 2.65, 0.05);
    let dir = (top - base).normalize();
    let len = (top - base).length();
    let right = dir.cross(Vec3::Z).normalize_or(Vec3::X);
    let fwd = right.cross(dir).normalize_or(Vec3::Z);
    let r = 0.14;
    let sides = 5;
    for i in 0..sides {
        let a0 = (i as f32 / sides as f32) * TAU;
        let a1 = ((i + 1) as f32 / sides as f32) * TAU;
        let o0 = (right * a0.cos() + fwd * a0.sin()) * r;
        let o1 = (right * a1.cos() + fwd * a1.sin()) * r;
        let p00 = base + o0;
        let p10 = base + o1;
        let p01 = base + dir * len + o0 * 0.72;
        let p11 = base + dir * len + o1 * 0.72;
        m.push_quad(p00, p01, p11, p10, HUT_LOG, 0.0);
    }
    m
}

/// Stone-ringed hearth with dark ash base and crossed firewood logs.
pub fn mesh_hearth() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cylinder(Vec3::ZERO, 1.05, 0.92, 0.18, 8, EMBER_DARK, 0.0);
    for i in 0..7 {
        let a = (i as f32 / 7.0) * TAU;
        let pos = Vec3::new(a.cos() * 1.15, 0.18, a.sin() * 1.15);
        m.push_blob(pos, 0.28, 0.20, 0.26, 5, 2, ROCK_GREY, 0.0);
    }
    m.push_box(
        Vec3::new(0.0, 0.24, 0.0),
        Vec3::new(0.55, 0.08, 0.09),
        FIREWOOD_BROWN,
        0.0,
    );
    m.push_box(
        Vec3::new(0.0, 0.28, 0.0),
        Vec3::new(0.09, 0.08, 0.55),
        FIREWOOD_BROWN,
        0.0,
    );
    m
}

/// Glowing campfire flame (`mat_kind = 2.0` emissive, flickers smoothly in shader).
pub fn mesh_flame() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cone(Vec3::new(0.0, 0.20, 0.0), 0.45, 1.25, 6, FLAME_ORANGE, 2.0);
    m.push_cone(
        Vec3::new(0.0, 0.22, 0.0),
        0.26,
        0.85,
        5,
        [1.0, 0.88, 0.45],
        2.0,
    );
    m
}

/// Nut store heap mound beside hearth, scaled cleanly by stored kcal^(1/3).
pub fn mesh_nut_store() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cone(Vec3::ZERO, 0.95, 0.72, 7, NUT_BROWN, 0.0);
    m.push_blob(
        Vec3::new(0.28, 0.18, 0.22),
        0.42,
        0.26,
        0.36,
        5,
        2,
        [0.54, 0.36, 0.18],
        0.0,
    );
    m
}

/// Stylized low-poly human figure (~1.72 m tall unit mesh; scaled by person's actual height & weight).
pub fn mesh_person() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    // Legs
    m.push_cylinder(
        Vec3::new(-0.12, 0.0, 0.0),
        0.09,
        0.10,
        0.76,
        5,
        [0.32, 0.26, 0.21],
        0.0,
    );
    m.push_cylinder(
        Vec3::new(0.12, 0.0, 0.0),
        0.09,
        0.10,
        0.76,
        5,
        [0.32, 0.26, 0.21],
        0.0,
    );
    // Tapered tunic torso tinted by `instance.color` (`mat_kind = 3.0`)
    m.push_cylinder(
        Vec3::new(0.0, 0.72, 0.0),
        0.25,
        0.21,
        0.64,
        6,
        [1.0, 1.0, 1.0],
        3.0,
    );
    // Arms
    m.push_cylinder(
        Vec3::new(-0.27, 0.78, 0.0),
        0.065,
        0.07,
        0.54,
        5,
        SKIN_TONE,
        0.0,
    );
    m.push_cylinder(
        Vec3::new(0.27, 0.78, 0.0),
        0.065,
        0.07,
        0.54,
        5,
        SKIN_TONE,
        0.0,
    );
    // Head
    m.push_blob(
        Vec3::new(0.0, 1.54, 0.0),
        0.16,
        0.18,
        0.16,
        6,
        3,
        SKIN_TONE,
        0.0,
    );
    m
}

/// Crisp floating diamond marker used at high speeds (`>= 1 day/s`) and for zoomed-out readability.
pub fn mesh_marker() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    m.push_cone(Vec3::new(0.0, 1.2, 0.0), 1.0, 2.2, 4, [1.0, 1.0, 1.0], 3.0);
    m.push_cylinder(
        Vec3::new(0.0, 0.0, 0.0),
        0.35,
        0.95,
        1.2,
        4,
        [0.92, 0.92, 0.92],
        3.0,
    );
    m
}

/// Flat ground ring (unit radius 1.0) for camp perimeters and selected person highlight.
pub fn mesh_ring() -> ModelMeshData {
    let mut m = ModelMeshData::default();
    let segs = 32usize;
    let r_in = 0.955;
    let r_out = 1.00;
    let y = 0.16;
    for i in 0..segs {
        let a0 = (i as f32 / segs as f32) * TAU;
        let a1 = ((i + 1) as f32 / segs as f32) * TAU;
        let p0 = Vec3::new(a0.cos() * r_in, y, a0.sin() * r_in);
        let p1 = Vec3::new(a0.cos() * r_out, y, a0.sin() * r_out);
        let p2 = Vec3::new(a1.cos() * r_out, y, a1.sin() * r_out);
        let p3 = Vec3::new(a1.cos() * r_in, y, a1.sin() * r_in);
        m.push_quad(p0, p1, p2, p3, [1.0, 1.0, 1.0], 2.0);
    }
    m
}
