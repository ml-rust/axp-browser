//! WGSL shaders for analytical SDF chrome/overlays, `R8Unorm` glyph/icon tinting with
//! stem-darkening gamma, premultiplied `Rgba8UnormSrgb` icon quads, and SDF-clipped content.

/// Instanced analytical SDF rounded-rect + AA border + soft drop shadow + clip-rect scissor shader.
pub const SDF_CHROME_WGSL: &str = r#"
struct ViewportUniform {
    size_px: vec2<f32>,
    inv_size_px: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> viewport: ViewportUniform;

struct InstanceIn {
    @location(0) rect: vec4<f32>,
    @location(1) radii: vec4<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) clip_rect: vec4<f32>,
    @location(5) params: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) frag_px: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) radii: vec4<f32>,
    @location(3) fill_color: vec4<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) clip_rect: vec4<f32>,
    @location(6) params: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstanceIn) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let blur = max(inst.params.y, 0.0);
    let spread = max(inst.params.z, 0.0);
    let offset_y = inst.params.w;
    let pad = blur * 2.0 + spread + abs(offset_y) + 2.0;

    let min_px = inst.rect.xy - vec2<f32>(pad, pad);
    let size_px = inst.rect.zw + vec2<f32>(pad * 2.0, pad * 2.0);
    let px = min_px + corners[vid] * size_px;

    let ndc_x = px.x * viewport.inv_size_px.x * 2.0 - 1.0;
    let ndc_y = 1.0 - px.y * viewport.inv_size_px.y * 2.0;

    var out: VertexOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.frag_px = px;
    out.rect = inst.rect;
    out.radii = inst.radii;
    out.fill_color = inst.fill_color;
    out.border_color = inst.border_color;
    out.clip_rect = inst.clip_rect;
    out.params = inst.params;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    // radii: x=tl, y=tr, z=br, w=bl
    let r_right = select(radii.y, radii.z, p.y > 0.0);
    let r_left = select(radii.x, radii.w, p.y > 0.0);
    let r_raw = select(r_left, r_right, p.x > 0.0);
    let r = min(max(r_raw, 0.0), min(half_size.x, half_size.y));
    let q = abs(p) - (half_size - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn clip_coverage(frag_px: vec2<f32>, clip: vec4<f32>) -> f32 {
    if (clip.z <= 0.0 || clip.w <= 0.0) {
        return 1.0;
    }
    let half_s = clip.zw * 0.5;
    let center = clip.xy + half_s;
    let q = abs(frag_px - center) - half_s;
    let dist = max(q.x, q.y);
    return clamp(0.5 - dist, 0.0, 1.0);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let clip = clip_coverage(in.frag_px, in.clip_rect);
    if (clip <= 0.0) {
        discard;
    }

    let half_size = in.rect.zw * 0.5;
    let center = in.rect.xy + half_size;
    let local_p = in.frag_px - center;
    let dist = sd_rounded_box(local_p, half_size, in.radii);

    let border_w = max(in.params.x, 0.0);
    let shadow_blur = max(in.params.y, 0.0);
    let shadow_spread = in.params.z;
    let shadow_offset_y = in.params.w;

    var out_pm = vec4<f32>(0.0, 0.0, 0.0, 0.0);

    // Optional analytical elevation drop shadow behind the shape.
    if (shadow_blur > 0.0) {
        let sp = local_p - vec2<f32>(0.0, shadow_offset_y);
        let s_half = max(half_size + vec2<f32>(shadow_spread), vec2<f32>(0.5));
        let s_dist = sd_rounded_box(sp, s_half, in.radii + vec4<f32>(max(shadow_spread, 0.0)));
        let sigma = max(shadow_blur * 0.5, 0.5);
        let s_cov = exp(-0.5 * pow(max(s_dist, 0.0) / sigma, 2.0)) * clamp(0.5 - s_dist / (sigma * 2.0), 0.0, 1.0);
        let s_alpha = clamp(s_cov * in.fill_color.a, 0.0, 1.0);
        out_pm = vec4<f32>(in.fill_color.rgb * s_alpha, s_alpha);
    }

    // Analytical AA fill.
    let fill_cov = clamp(0.5 - dist, 0.0, 1.0);
    if (fill_cov > 0.0 && shadow_blur <= 0.0) {
        let a = in.fill_color.a * fill_cov;
        out_pm = vec4<f32>(in.fill_color.rgb * a, a);
    } else if (fill_cov > 0.0 && shadow_blur > 0.0) {
        let a = in.fill_color.a * fill_cov;
        let fill_pm = vec4<f32>(in.fill_color.rgb * a, a);
        out_pm = fill_pm + out_pm * (1.0 - fill_pm.a);
    }

    // Optional analytical AA inner border.
    if (border_w > 0.0 && in.border_color.a > 0.0) {
        let inner_cov = clamp(0.5 - (dist + border_w), 0.0, 1.0);
        let border_cov = clamp(fill_cov - inner_cov, 0.0, 1.0);
        let ba = in.border_color.a * border_cov;
        let border_pm = vec4<f32>(in.border_color.rgb * ba, ba);
        out_pm = border_pm + out_pm * (1.0 - border_pm.a);
    }

    return out_pm * clip;
}
"#;

/// Instanced single-channel `R8Unorm` glyph & monochrome icon shader with stem-darkening gamma.
pub const GLYPH_ATLAS_WGSL: &str = r#"
struct ViewportUniform {
    size_px: vec2<f32>,
    inv_size_px: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> viewport: ViewportUniform;

@group(0) @binding(1)
var atlas_tex: texture_2d<f32>;

@group(0) @binding(2)
var atlas_sampler: sampler;

struct InstanceIn {
    @location(0) dst_rect: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) clip_rect: vec4<f32>,
    @location(4) params: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) frag_px: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) clip_rect: vec4<f32>,
    @location(4) gamma: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstanceIn) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let c = corners[vid];
    let px = inst.dst_rect.xy + c * inst.dst_rect.zw;
    let ndc_x = px.x * viewport.inv_size_px.x * 2.0 - 1.0;
    let ndc_y = 1.0 - px.y * viewport.inv_size_px.y * 2.0;

    var out: VertexOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.frag_px = px;
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, c);
    out.color = inst.color;
    out.clip_rect = inst.clip_rect;
    out.gamma = max(inst.params.x, 0.25);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if (in.clip_rect.z > 0.0 && in.clip_rect.w > 0.0) {
        if (in.frag_px.x < in.clip_rect.x
            || in.frag_px.y < in.clip_rect.y
            || in.frag_px.x > in.clip_rect.x + in.clip_rect.z
            || in.frag_px.y > in.clip_rect.y + in.clip_rect.w) {
            discard;
        }
    }
    let cov = clamp(textureSample(atlas_tex, atlas_sampler, in.uv).r, 0.0, 1.0);
    if (cov <= 0.0) {
        discard;
    }
    let cov_adj = pow(cov, in.gamma);
    let a = clamp(in.color.a * cov_adj, 0.0, 1.0);
    return vec4<f32>(in.color.rgb * a, a);
}
"#;

/// Instanced premultiplied `Rgba8UnormSrgb` icon atlas shader with scissor clipping.
pub const RGBA_ICON_WGSL: &str = r#"
struct ViewportUniform {
    size_px: vec2<f32>,
    inv_size_px: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> viewport: ViewportUniform;

@group(0) @binding(1)
var icon_tex: texture_2d<f32>;

@group(0) @binding(2)
var icon_sampler: sampler;

struct InstanceIn {
    @location(0) dst_rect: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) clip_rect: vec4<f32>,
    @location(3) params: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) frag_px: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) clip_rect: vec4<f32>,
    @location(3) opacity: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstanceIn) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let c = corners[vid];
    let px = inst.dst_rect.xy + c * inst.dst_rect.zw;
    let ndc_x = px.x * viewport.inv_size_px.x * 2.0 - 1.0;
    let ndc_y = 1.0 - px.y * viewport.inv_size_px.y * 2.0;

    var out: VertexOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.frag_px = px;
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, c);
    out.clip_rect = inst.clip_rect;
    out.opacity = clamp(inst.params.x, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if (in.clip_rect.z > 0.0 && in.clip_rect.w > 0.0) {
        if (in.frag_px.x < in.clip_rect.x
            || in.frag_px.y < in.clip_rect.y
            || in.frag_px.x > in.clip_rect.x + in.clip_rect.z
            || in.frag_px.y > in.clip_rect.y + in.clip_rect.w) {
            discard;
        }
    }
    let texel = textureSample(icon_tex, icon_sampler, in.uv);
    return texel * in.opacity;
}
"#;

/// Fullscreen content-pane shader with analytical SDF rounded-corner clip and straight-to-premul
/// linear alpha output (zero dark halos at rounded corners).
pub const CONTENT_LAYER_WGSL: &str = r#"
struct ContentClipUniform {
    rect_px: vec4<f32>,
    params: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(2.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var out: VertexOut;
    out.position = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

@group(0) @binding(0)
var pane_tex: texture_2d<f32>;

@group(0) @binding(1)
var pane_sampler: sampler;

@group(0) @binding(2)
var<uniform> content_clip: ContentClipUniform;

fn sdf_rounded_clip_alpha(frag_xy: vec2<f32>, rect: vec4<f32>, radius: f32) -> f32 {
    let half_size = rect.zw * 0.5;
    let center = rect.xy + half_size;
    let r = min(max(radius, 0.0), min(half_size.x, half_size.y));
    let q = abs(frag_xy - center) - (half_size - vec2<f32>(r));
    let dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    return clamp(0.5 - dist, 0.0, 1.0);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    var sample_uv = in.uv;
    var clip_alpha = 1.0;
    if (content_clip.params.y >= 0.5 && content_clip.rect_px.z > 0.0 && content_clip.rect_px.w > 0.0) {
        sample_uv = (in.position.xy - content_clip.rect_px.xy) / content_clip.rect_px.zw;
        clip_alpha = sdf_rounded_clip_alpha(in.position.xy, content_clip.rect_px, content_clip.params.x);
    }
    let texel = textureSample(
        pane_tex,
        pane_sampler,
        clamp(sample_uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)),
    );
    let alpha = texel.a * clip_alpha;
    return vec4<f32>(texel.rgb * alpha, alpha);
}
"#;
