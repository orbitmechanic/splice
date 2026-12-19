// ---- color_grade ----
struct ColorGradeParams {
    exposure: f32,
    contrast: f32,
    saturation: f32,
    temperature: f32,
    tint: f32,
    lift: f32,
}

fn color_grade(rgb: vec3<f32>, p: ColorGradeParams) -> vec3<f32> {
    let base = clamp(rgb, vec3(0.0), vec3(1.0));
    var c = pow(base, vec3(2.2));

    // Exposure in EV (linear gain)
    c = c * pow(2.0, p.exposure);

    // White balance: temperature (+ warm / - cool), tint (+ magenta / - green)
    let temp = clamp(p.temperature, -1.0, 1.0);
    let tn = clamp(p.tint, -1.0, 1.0);
    let warm_gain = vec3(1.0 + 0.25 * temp, 1.0 + 0.04 * temp, 1.0 - 0.25 * temp);
    let tint_gain = vec3(1.0 + 0.15 * tn, 1.0 - 0.20 * tn, 1.0 + 0.15 * tn);
    c = c * warm_gain * tint_gain;

    // Lift: raises blacks, falls off toward whites
    let lf = clamp(p.lift, -0.5, 0.5);
    c = c + vec3(lf) * (1.0 - clamp(c, vec3(0.0), vec3(1.0)));

    // Contrast around mid-grey 0.18 in linear light
    let grey = 0.18;
    let cf = clamp(p.contrast, 0.0, 2.0);
    let safe = max(c, vec3(0.0001));
    c = vec3(grey) * pow(safe / vec3(grey), vec3(cf));

    // Saturation via Rec.709 luminance
    let luma = dot(max(c, vec3(0.0)), vec3(0.2126, 0.7152, 0.0722));
    c = mix(vec3(luma), c, clamp(p.saturation, 0.0, 2.0));

    // Back to sRGB-ish encoding
    let enc = pow(max(c, vec3(0.0)), vec3(1.0 / 2.2));
    return clamp(enc, vec3(0.0), vec3(1.0));
}

// ---- vignette ----
fn vignette(rgb: vec3<f32>, uv: vec2<f32>, aspect: f32, strength: f32, radius: f32, softness: f32, roundness: f32) -> vec3<f32> {
    let c = uv - vec2(0.5, 0.5);
    let a = max(aspect, 0.0001);
    let round = clamp(roundness, 0.0, 1.0);

    // roundness 0: ellipse following the frame aspect (uv space)
    // roundness 1: perfect circle in pixel space (x scaled by aspect)
    let d_ellipse = length(c * 2.0);
    let d_circle = length(vec2(c.x * a, c.y) * 2.0);
    let d = mix(d_ellipse, d_circle, round);

    let r = clamp(radius, 0.0, 1.5);
    let s = clamp(softness, 0.01, 1.0);
    let falloff = smoothstep(r, r + s, d);

    let k = 1.0 - clamp(strength, 0.0, 1.0) * falloff;
    return clamp(rgb * k, vec3(0.0), vec3(1.0));
}

// ---- gaussian ----
fn gaussian_weights(sigma: f32) -> array<f32, 9> {
    let s = clamp(sigma, 0.3, 4.0);
    let denom = 2.0 * s * s;
    var w: array<f32, 9>;
    var sum = 0.0;
    for (var i = 0; i < 9; i = i + 1) {
        let x = f32(i) - 4.0;
        let v = exp(-(x * x) / denom);
        w[i] = v;
        sum = sum + v;
    }
    let inv = 1.0 / max(sum, 0.0001);
    for (var j = 0; j < 9; j = j + 1) {
        w[j] = w[j] * inv;
    }
    return w;
}

fn blur_sample_offsets(radius_px: f32) -> array<f32, 9> {
    let step = max(radius_px, 0.0) / 4.0;
    var o: array<f32, 9>;
    for (var i = 0; i < 9; i = i + 1) {
        o[i] = (f32(i) - 4.0) * step;
    }
    return o;
}

// ---- film_grain ----
fn grain_hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3(p.x, p.y, p.x) * 0.1031);
    p3 = p3 + dot(p3, vec3(p3.y, p3.z, p3.x) + vec3(33.33));
    return fract((p3.x + p3.y) * p3.z);
}

fn film_grain(rgb: vec3<f32>, uv: vec2<f32>, amount: f32, size: f32, seed: f32, time: f32) -> vec3<f32> {
    let base = clamp(rgb, vec3(0.0), vec3(1.0));
    let a = clamp(amount, 0.0, 0.5);
    if (a <= 0.0) {
        return base;
    }

    let cell = max(size, 0.5);
    let px = floor(uv * vec2(1920.0, 1080.0) / vec2(cell, cell));
    let frame = floor(time * 24.0);
    let s = seed + frame * 0.731;

    // Sum of three hashes -> gaussian-ish distribution centered at 1.5
    var acc = 0.0;
    for (var i = 0; i < 3; i = i + 1) {
        let fi = f32(i);
        let off = vec2(fi * 17.13 + 3.7, fi * 9.71 + 1.3);
        acc = acc + grain_hash12(px + off + vec2(s, s * 1.37));
    }
    let g = (acc - 1.5) / 1.5;

    // Luminance-weighted: strongest in midtones, falls off at black/white
    let luma = dot(base, vec3(0.2126, 0.7152, 0.0722));
    let weight = 1.0 - abs(2.0 * luma - 1.0);

    return clamp(base + vec3(g * weight * a), vec3(0.0), vec3(1.0));
}

// ---- duotone ----
fn duotone(rgb: vec3<f32>, shadow: vec3<f32>, highlight: vec3<f32>, mix_amount: f32) -> vec3<f32> {
    let base = clamp(rgb, vec3(0.0), vec3(1.0));
    let luma = dot(base, vec3(0.2126, 0.7152, 0.0722));
    let grad = mix(shadow, highlight, clamp(luma, 0.0, 1.0));
    let t = clamp(mix_amount, 0.0, 1.0);
    return clamp(mix(base, grad, t), vec3(0.0), vec3(1.0));
}