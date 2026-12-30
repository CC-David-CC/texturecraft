// Filter demodulated path-traced radiance with the same edge-avoiding denoiser as the CPU tracer
// Resolve the filtered scene and environment with the selected display effects

struct Post {
    size: vec4<u32>,    // width, height, samples, à-trous step
    display: vec4<f32>, // exposure multiplier, ACES (1) or linear (0), environment opacity, denoise (1)
    back_top: vec4<f32>, // rgb background color at the top (linear), a bloom threshold
    back_bottom: vec4<f32>, // rgb background color at the bottom (linear), a unused
    effects: vec4<f32>, // glow gain, vignette, sharpen, grain
    bloom_from: vec4<u32>, // width, height, buffer offset, 1 to sample scene radiance
    bloom_to: vec4<u32>, // width, height, buffer offset, unused
};

@group(0) @binding(0) var<uniform> Q: Post;
@group(0) @binding(1) var<storage, read> acc_hit: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> acc_alb: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> acc_nrm: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> acc_env: array<vec4<f32>>;

// Bloom reuses the denoiser's destination as scratch once the filtered result is in src
@group(0) @binding(5) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> dst: array<vec4<f32>>;
@group(0) @binding(7) var out: texture_storage_2d<rgba8unorm, write>;

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn normalize_or(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let l2 = dot(v, v);
    return select(fallback, v * inverseSqrt(l2), l2 > 1e-30);
}

struct Guide {
    albedo: vec3<f32>,
    normal: vec3<f32>,
    depth: f32,
    hit: bool,
};

fn guide(i: u32) -> Guide {
    let a = acc_alb[i];
    let n = max(a.w, 1.0);
    let nd = acc_nrm[i];
    return Guide(max(a.rgb / n, vec3<f32>(0.02)), normalize_or(nd.xyz, vec3<f32>(0.0, 0.0, 1.0)), nd.w / n, a.w > 0.0);
}

@compute @workgroup_size(8, 8)
fn denoise_init(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= Q.size.x || id.y >= Q.size.y) {
        return;
    }

    let i = id.y * Q.size.x + id.x;
    let g = guide(i);
    let h = acc_hit[i];
    let n = max(acc_alb[i].w, 1.0);
    let mean = h.rgb / n;
    let var_l = max(h.w / n - luminance(mean) * luminance(mean), 0.0) / n;
    let a = max(luminance(g.albedo), 0.02);
    dst[i] = vec4<f32>(mean / g.albedo, var_l / (a * a));
}

@compute @workgroup_size(8, 8)
fn denoise_step(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = Q.size.x;
    let h = Q.size.y;
    if (id.x >= w || id.y >= h) {
        return;
    }

    let i = id.y * w + id.x;
    let p = guide(i);
    let ip = src[i];
    if (!p.hit) {
        dst[i] = ip;
        return;
    }

    let step = i32(Q.size.w);
    var kernel = array<f32, 5>(1.0 / 16.0, 1.0 / 4.0, 3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0);
    let sigma_l = 4.0 * sqrt(ip.w) + 1e-3;
    var sum = vec3<f32>(0.0);
    var wsum = 0.0;
    var vsum = 0.0;
    for (var j = 0; j < 5; j++) {
        for (var k = 0; k < 5; k++) {
            let qx = i32(id.x) + (k - 2) * step;
            let qy = i32(id.y) + (j - 2) * step;
            if (qx < 0 || qy < 0 || qx >= i32(w) || qy >= i32(h)) {
                continue;
            }

            let qi = u32(qy) * w + u32(qx);
            let q = guide(qi);
            if (!q.hit) {
                continue;
            }

            let iq = src[qi];
            let wn = pow(max(dot(p.normal, q.normal), 0.0), 64.0);
            let wz = exp(-abs(p.depth - q.depth) / (0.01 * max(p.depth, 1e-3) * f32(step)));
            let wl = exp(-abs(luminance(ip.rgb) - luminance(iq.rgb)) / sigma_l);
            let wt = kernel[k] * kernel[j] * wn * wz * wl;
            sum += iq.rgb * wt;
            wsum += wt;
            vsum += wt * wt * iq.w;
        }
    }
    if (wsum > 1e-8) {
        dst[i] = vec4<f32>(sum / wsum, vsum / (wsum * wsum));
    } else {
        dst[i] = ip;
    }
}

// Match the viewport's plain background gradient
fn backdrop(uv: vec2<f32>) -> vec3<f32> {
    return mix(Q.back_top.rgb, Q.back_bottom.rgb, uv.y);
}

fn tonemap(hdr: vec3<f32>) -> vec3<f32> {
    let x = max(hdr, vec3<f32>(0.0)) * Q.display.x;
    if (Q.display.y < 0.5) {
        return min(x, vec3<f32>(1.0));
    }

    let v = x * 0.6;
    return clamp((v * (v * 2.51 + 0.03)) / (v * (v * 2.43 + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(v, vec3<f32>(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3<f32>(0.0031308));
}

fn trace_scene(i: u32) -> vec4<f32> {
    let n = f32(max(Q.size.z, 1u));
    let hits = acc_alb[i].w;
    var mean = acc_hit[i].rgb / max(hits, 1.0);
    if (Q.display.w > 0.5) {
        mean = src[i].rgb * guide(i).albedo;
    }
    return vec4<f32>(select(vec3<f32>(0.0), mean, hits > 0.0), hits / n);
}

fn shade_background(xy: vec2<u32>, glow: vec3<f32>) -> vec3<f32> {
    let uv = (vec2<f32>(xy) + 0.5) / vec2<f32>(Q.size.xy);
    let i = xy.y * Q.size.x + xy.x;
    let misses = f32(max(Q.size.z, 1u)) - acc_alb[i].w;
    let back = backdrop(uv) + tonemap(glow);
    if (misses > 0.0) {
        return mix(back, tonemap(acc_env[i].rgb / misses + glow), clamp(Q.display.z, 0.0, 1.0));
    }

    return back;
}

fn shade_px(xy: vec2<i32>) -> vec3<f32> {
    let p = vec2<u32>(clamp(xy, vec2<i32>(0), vec2<i32>(Q.size.xy) - 1));
    let scene = trace_scene(p.y * Q.size.x + p.x);
    return mix(shade_background(p, vec3<f32>(0.0)), tonemap(scene.rgb), scene.a);
}

fn bloom_texel(p: vec2<u32>) -> vec3<f32> {
    let i = Q.bloom_from.z + p.y * Q.bloom_from.x + p.x;
    if (Q.bloom_from.w == 1u) {
        let scene = trace_scene(i);

        // The environment accumulator contains only misses, making this contribution premultiplied
        let environment = acc_env[i].rgb * (clamp(Q.display.z, 0.0, 1.0) / f32(max(Q.size.z, 1u)));
        return scene.rgb * scene.a + environment;
    }

    return dst[i].rgb;
}

fn sample_bloom(uv: vec2<f32>) -> vec3<f32> {
    let limit = Q.bloom_from.xy - 1u;
    let pos = clamp(uv * vec2<f32>(Q.bloom_from.xy) - 0.5, vec2<f32>(0.0), vec2<f32>(limit));
    let lo = vec2<u32>(pos);
    let hi = min(lo + 1u, limit);
    let t = fract(pos);
    let top = mix(bloom_texel(lo), bloom_texel(vec2<u32>(hi.x, lo.y)), t.x);
    let bottom = mix(bloom_texel(vec2<u32>(lo.x, hi.y)), bloom_texel(hi), t.x);
    return mix(top, bottom, t.y);
}

// Match the viewport's dual filter and soft-knee bright pass on the denoised radiance
@compute @workgroup_size(8, 8)
fn bloom_down(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id.xy >= Q.bloom_to.xy)) {
        return;
    }

    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(Q.bloom_to.xy);
    let h = 1.0 / vec2<f32>(Q.bloom_from.xy);
    let opposite = vec2<f32>(h.x, -h.y);
    var c = (sample_bloom(uv) * 4.0 + sample_bloom(uv - h) + sample_bloom(uv + h)
        + sample_bloom(uv + opposite) + sample_bloom(uv - opposite)) / 8.0;
    if (Q.bloom_from.w == 1u) {
        const BRIGHTNESS_FLOOR: f32 = 1e-4;
        let threshold = Q.back_top.w;
        let knee = threshold * 0.5;
        let brightness = max(c.r, max(c.g, c.b)) * Q.display.x;
        var soft = clamp(brightness - threshold + knee, 0.0, 2.0 * knee);
        soft = soft * soft / (4.0 * knee + BRIGHTNESS_FLOOR);
        c *= max(soft, brightness - threshold) / max(brightness, BRIGHTNESS_FLOOR);
    }

    dst[Q.bloom_to.z + id.y * Q.bloom_to.x + id.x] = vec4<f32>(c, 1.0);
}

@compute @workgroup_size(8, 8)
fn bloom_up(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id.xy >= Q.bloom_to.xy)) {
        return;
    }

    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(Q.bloom_to.xy);
    let h = 1.0 / vec2<f32>(Q.bloom_from.xy);
    let horizontal = vec2<f32>(2.0 * h.x, 0.0);
    let vertical = vec2<f32>(0.0, 2.0 * h.y);
    let opposite = vec2<f32>(h.x, -h.y);
    let cardinal = sample_bloom(uv - horizontal) + sample_bloom(uv + horizontal) + sample_bloom(uv - vertical) + sample_bloom(uv + vertical);
    let diagonal = sample_bloom(uv + h) + sample_bloom(uv - h) + sample_bloom(uv + opposite) + sample_bloom(uv - opposite);
    let i = Q.bloom_to.z + id.y * Q.bloom_to.x + id.x;
    dst[i] = vec4<f32>(dst[i].rgb + (cardinal + diagonal * 2.0) / 12.0, 1.0);
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Sharpen in display-linear space and apply grain after sRGB encoding
@compute @workgroup_size(8, 8)
fn resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id.xy >= Q.size.xy)) {
        return;
    }

    let center = vec2<f32>(id.xy) + 0.5;
    let uv = center / vec2<f32>(Q.size.xy);
    let scene = trace_scene(id.y * Q.size.x + id.x);
    let base = mix(shade_background(id.xy, vec3<f32>(0.0)), tonemap(scene.rgb), scene.a);
    var color = base;

    if (Q.effects.x > 0.0) {
        let glow = sample_bloom(uv) * Q.effects.x;
        color = mix(shade_background(id.xy, glow), tonemap(scene.rgb + glow), scene.a);
    }

    if (Q.effects.z > 0.0) {
        const SHARPEN_GAIN: f32 = 2.0;
        let xy = vec2<i32>(id.xy);
        let blurred = (shade_px(xy - vec2<i32>(1, 0)) + shade_px(xy + vec2<i32>(1, 0))
            + shade_px(xy - vec2<i32>(0, 1)) + shade_px(xy + vec2<i32>(0, 1))) * 0.25;
        color = max(color + (base - blurred) * Q.effects.z * SHARPEN_GAIN, vec3<f32>(0.0));
    }

    if (Q.effects.y > 0.0) {
        const VIGNETTE_CORNER_SCALE: f32 = 0.70710678;
        let radius = length(uv * 2.0 - 1.0) * VIGNETTE_CORNER_SCALE;
        color *= 1.0 - Q.effects.y * radius * radius * radius;
    }

    var encoded = to_srgb(color);
    if (Q.effects.w > 0.0) {
        const GRAIN_GAIN: f32 = 0.12;
        const GRAIN_FALLOFF: f32 = 0.6;
        encoded += (hash12(center) - 0.5) * Q.effects.w * GRAIN_GAIN * (1.0 - abs(luminance(encoded) * 2.0 - 1.0) * GRAIN_FALLOFF);
    }

    textureStore(out, vec2<i32>(id.xy), vec4<f32>(encoded, 1.0));
}
