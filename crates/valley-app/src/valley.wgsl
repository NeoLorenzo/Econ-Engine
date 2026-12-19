// Unified WGSL shader for Econ-Engine 3D valley rendering (wgpu 30).

struct SceneUniforms {
    view_proj: mat4x4<f32>,
    eye_pos: vec4<f32>,        // xyz = camera eye, w = time_sec
    sun_dir: vec4<f32>,        // xyz = toward sun, w = sun_intensity
    sun_color: vec4<f32>,      // xyz = sun rgb, w = fog_density
    sky_color: vec4<f32>,      // xyz = clear/fog sky rgb, w = encode_srgb (0 or 1)
    ambient_sky: vec4<f32>,    // xyz = hemisphere upper, w = water_gloss
    ambient_ground: vec4<f32>, // xyz = hemisphere lower, w = light_factor
    grass_tint: vec4<f32>,     // xyz = seasonal grass rgb multiplier, w = num_fires
    fire_lights: array<vec4<f32>, 8>, // xyz = world pos, w = intensity
};

@group(0) @binding(0)
var<uniform> u: SceneUniforms;

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = clamped * 12.92;
    let high = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(high, low, clamped <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(clamped, vec3<f32>(2.2));
}

fn finish_color(linear_rgb: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    let dist = distance(world_pos, u.eye_pos.xyz);
    let fog_t = 1.0 - exp(-u.sun_color.w * dist);
    let fogged = mix(linear_rgb, srgb_to_linear(u.sky_color.xyz), clamp(fog_t, 0.0, 0.88));
    // Gentle Reinhard-like highlight shoulder so flames and sun glints stay crisp.
    let mapped = fogged / (vec3<f32>(1.0) + max(fogged - vec3<f32>(0.85), vec3<f32>(0.0)) * 0.45);
    if (u.sky_color.w > 0.5) {
        return linear_to_srgb(mapped);
    }
    return clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn campfire_glow(world_pos: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    var glow = vec3<f32>(0.0);
    let count = i32(u.grass_tint.w + 0.5);
    for (var i = 0; i < count; i = i + 1) {
        let f = u.fire_lights[i];
        let to_f = f.xyz - world_pos;
        let d2 = dot(to_f, to_f) + 6.0;
        let atten = f.w / (1.0 + d2 * 0.022);
        let ndl = max(dot(normal, normalize(to_f)), 0.15);
        glow = glow + vec3<f32>(1.0, 0.54, 0.20) * (atten * ndl);
    }
    return glow;
}

// ============================================================================
// Terrain & Water pipeline
// ============================================================================

struct TerrainIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) kind: f32,
};

struct TerrainOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) kind: f32,
};

@vertex
fn vs_terrain(in: TerrainIn) -> TerrainOut {
    var out: TerrainOut;
    out.world_pos = in.pos;
    out.clip_pos = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.normal = in.normal;
    out.color = in.color;
    out.kind = in.kind;
    return out;
}

@fragment
fn fs_terrain(in: TerrainOut) -> @location(0) vec4<f32> {
    let base_srgb = select(in.color, in.color * u.grass_tint.xyz, in.kind < 0.5);
    let albedo = srgb_to_linear(base_srgb);
    var n = normalize(in.normal);
    let sun_l = normalize(u.sun_dir.xyz);
    let view_v = normalize(u.eye_pos.xyz - in.world_pos);
    let hemi = n.y * 0.5 + 0.5;
    let ambient = mix(srgb_to_linear(u.ambient_ground.xyz), srgb_to_linear(u.ambient_sky.xyz), hemi);
    var lit = albedo * (ambient + campfire_glow(in.world_pos, n));

    if (in.kind > 1.5) {
        // Subtle animated ripple perturbation for lake & river water.
        let t = u.eye_pos.w;
        let wx = sin(in.world_pos.x * 0.22 + t * 1.1) * 0.035;
        let wz = cos(in.world_pos.z * 0.19 - t * 0.85) * 0.035;
        n = normalize(vec3<f32>(n.x + wx, n.y, n.z + wz));
        let ndl = max(dot(n, sun_l), 0.0);
        let half_v = normalize(sun_l + view_v);
        let spec = pow(max(dot(n, half_v), 0.0), 64.0) * u.sun_dir.w * 0.9;
        let fresnel = pow(1.0 - max(dot(n, view_v), 0.0), 3.0) * 0.45;
        let sky_lin = srgb_to_linear(u.sky_color.xyz);
        lit = lit + albedo * srgb_to_linear(u.sun_color.xyz) * (ndl * u.sun_dir.w * 0.72);
        lit = mix(lit, sky_lin * (0.45 + 0.55 * u.ambient_ground.w), fresnel);
        lit = lit + srgb_to_linear(u.sun_color.xyz) * spec;
    } else {
        let ndl = max(dot(n, sun_l), 0.0);
        lit = lit + albedo * srgb_to_linear(u.sun_color.xyz) * (ndl * u.sun_dir.w);
    }

    return vec4<f32>(finish_color(lit, in.world_pos), 1.0);
}

// ============================================================================
// GPU-Instanced Low-Poly Entities
// ============================================================================

struct ModelIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) mat_kind: f32,
};

struct InstanceIn {
    @location(4) col0: vec4<f32>,
    @location(5) col1: vec4<f32>,
    @location(6) col2: vec4<f32>,
    @location(7) col3: vec4<f32>,
    @location(8) inst_color: vec4<f32>, // xyz = color, w = flags
};

struct ModelOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) mat_kind: f32,
    @location(4) flags: f32,
};

@vertex
fn vs_instanced(in: ModelIn, inst: InstanceIn) -> ModelOut {
    let model = mat4x4<f32>(inst.col0, inst.col1, inst.col2, inst.col3);
    var local_pos = in.pos;
    // Slight warm flicker on emissive campfire flames.
    if (in.mat_kind > 1.5 && in.mat_kind < 2.5 && in.pos.y > 0.35) {
        let phase = u.eye_pos.w * 7.5 + inst.col3.x * 0.37 + inst.col3.z * 0.29;
        local_pos.y = local_pos.y * (0.90 + 0.16 * sin(phase));
        local_pos.x = local_pos.x + 0.04 * sin(phase * 1.3);
    }
    let world_pos = (model * vec4<f32>(local_pos, 1.0)).xyz;
    let normal = normalize((model * vec4<f32>(in.normal, 0.0)).xyz);
    var out: ModelOut;
    out.clip_pos = u.view_proj * vec4<f32>(world_pos, 1.0);
    out.world_pos = world_pos;
    out.normal = normal;
    out.color = select(in.color, in.color * inst.inst_color.xyz, in.mat_kind > 1.5 && in.mat_kind < 3.5);
    out.mat_kind = in.mat_kind;
    out.flags = inst.inst_color.w;
    return out;
}

@fragment
fn fs_instanced(in: ModelOut) -> @location(0) vec4<f32> {
    // Hide berry spheres outside fruiting window / empty thickets.
    if (in.mat_kind > 3.5 && in.flags < 0.5) {
        discard;
    }
    if (in.mat_kind > 1.5 && in.mat_kind < 2.5) {
        // Emissive flame or selection ring.
        let em = srgb_to_linear(in.color) * 1.6;
        return vec4<f32>(finish_color(em, in.world_pos), 1.0);
    }
    let albedo = srgb_to_linear(in.color);
    let n = normalize(in.normal);
    let sun_l = normalize(u.sun_dir.xyz);
    let view_v = normalize(u.eye_pos.xyz - in.world_pos);
    let ndl = max(dot(n, sun_l), 0.0);
    let hemi = n.y * 0.5 + 0.5;
    let ambient = mix(srgb_to_linear(u.ambient_ground.xyz), srgb_to_linear(u.ambient_sky.xyz), hemi);
    // Subtle rim highlight so low-poly people/trees pop cleanly against terrain.
    let rim = pow(1.0 - max(dot(n, view_v), 0.0), 3.0) * 0.14 * (0.35 + 0.65 * u.ambient_ground.w);
    let lit = albedo * (
        ambient * 1.05
        + srgb_to_linear(u.sun_color.xyz) * (ndl * u.sun_dir.w)
        + campfire_glow(in.world_pos, n)
    ) + srgb_to_linear(u.sky_color.xyz) * rim;
    return vec4<f32>(finish_color(lit, in.world_pos), 1.0);
}

// ============================================================================
// 3D Line Overlays (trails, remembered ways, top-5 tie lines)
// ============================================================================

struct LineIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LineOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_line(in: LineIn) -> LineOut {
    var out: LineOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    var rgb = srgb_to_linear(in.color.rgb);
    if (u.sky_color.w > 0.5) {
        rgb = linear_to_srgb(rgb);
    }
    return vec4<f32>(rgb, in.color.a);
}

// ============================================================================
// Fullscreen Offscreen -> egui Blit Pass
// ============================================================================

@group(0) @binding(0)
var blit_tex: texture_2d<f32>;
@group(0) @binding(1)
var blit_sampler: sampler;

struct BlitOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_blit(@builtin(vertex_index) idx: u32) -> BlitOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let p = positions[idx];
    var out: BlitOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    return textureSample(blit_tex, blit_sampler, in.uv);
}
