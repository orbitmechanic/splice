//! CPU reference path for the built-in filters.
//!
//! These mirror the WGSL in `src/shaders/` line for line so the headless CLI
//! exporter and tests produce the same image the GPU path does. They operate
//! on `[f32; 3]` linear-light RGB in 0..1 (sRGB-encoded in/out like the
//! shaders' `rgb` parameter).

use splice_core::filter::{FilterInstance, FilterValueMap};

/// `has_impl` reports whether a descriptor id has a CPU implementation.
pub fn has_impl(id: &str) -> bool {
    matches!(
        id,
        crate::COLOR_GRADE_ID | crate::VIGNETTE_ID | crate::GAUSSIAN_ID | crate::FILM_GRAIN_ID | crate::DUOTONE_ID
    )
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn pget(map: &FilterValueMap, name: &str, default: f32) -> f32 {
    map.get(name).copied().unwrap_or(default)
}

// ---- color_grade ----

/// Mirrors `color_grade(rgb, ColorGradeParams)` in `shaders/color_grade.wgsl`.
pub fn color_grade(rgb: [f32; 3], map: &FilterValueMap) -> [f32; 3] {
    let exposure = pget(map, "exposure", 0.0);
    let contrast = pget(map, "contrast", 1.0).clamp(0.0, 2.0);
    let saturation = pget(map, "saturation", 1.0).clamp(0.0, 2.0);
    let temperature = pget(map, "temperature", 0.0).clamp(-1.0, 1.0);
    let tint = pget(map, "tint", 0.0).clamp(-1.0, 1.0);
    let lift = pget(map, "lift", 0.0).clamp(-0.5, 0.5);

    let mut c = [clamp01(rgb[0]).powf(2.2), clamp01(rgb[1]).powf(2.2), clamp01(rgb[2]).powf(2.2)];
    let ev = 2.0f32.powf(exposure);
    for ch in &mut c {
        *ch *= ev;
    }
    let warm = [1.0 + 0.25 * temperature, 1.0 + 0.04 * temperature, 1.0 - 0.25 * temperature];
    let tint_gain = [1.0 + 0.15 * tint, 1.0 - 0.20 * tint, 1.0 + 0.15 * tint];
    for i in 0..3 {
        c[i] *= warm[i] * tint_gain[i];
    }
    for ch in &mut c {
        *ch += lift * (1.0 - clamp01(*ch));
    }
    let grey = 0.18f32;
    for ch in &mut c {
        let safe = ch.max(0.0001);
        *ch = grey * (safe / grey).powf(contrast);
    }
    let luma = c[0].max(0.0) * 0.2126 + c[1].max(0.0) * 0.7152 + c[2].max(0.0) * 0.0722;
    for ch in &mut c {
        *ch = luma + (*ch - luma) * saturation;
    }
    let enc = [clamp01(c[0].max(0.0).powf(1.0 / 2.2)), clamp01(c[1].max(0.0).powf(1.0 / 2.2)), clamp01(c[2].max(0.0).powf(1.0 / 2.2))];
    enc
}

// ---- vignette ----

/// Mirrors `vignette(rgb, uv, aspect, strength, radius, softness, roundness)`.
pub fn vignette(rgb: [f32; 3], uv: [f32; 2], aspect: f32, map: &FilterValueMap) -> [f32; 3] {
    let strength = pget(map, "strength", 0.5).clamp(0.0, 1.0);
    let radius = pget(map, "radius", 0.6).clamp(0.0, 1.5);
    let softness = pget(map, "softness", 0.4).clamp(0.01, 1.0);
    let roundness = pget(map, "roundness", 0.0).clamp(0.0, 1.0);
    let cx = uv[0] - 0.5;
    let cy = uv[1] - 0.5;
    let a = aspect.max(0.0001);
    let d_ellipse = ((cx * 2.0).powi(2) + (cy * 2.0).powi(2)).sqrt();
    let d_circle = ((cx * a * 2.0).powi(2) + (cy * 2.0).powi(2)).sqrt();
    let d = d_ellipse + (d_circle - d_ellipse) * roundness;
    let falloff = smoothstep(radius, radius + softness, d);
    let k = 1.0 - strength * falloff;
    [clamp01(rgb[0] * k), clamp01(rgb[1] * k), clamp01(rgb[2] * k)]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < f32::EPSILON {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---- gaussian ----

/// Mirrors `gaussian_weights(sigma)` — 9 normalized taps.
pub fn gaussian_weights(sigma: f32) -> [f32; 9] {
    let s = sigma.clamp(0.3, 4.0);
    let denom = 2.0 * s * s;
    let mut w = [0.0f32; 9];
    let mut sum = 0.0f32;
    for i in 0..9 {
        let x = i as f32 - 4.0;
        let v = (-(x * x) / denom).exp();
        w[i] = v;
        sum += v;
    }
    let inv = 1.0 / sum.max(0.0001);
    for v in &mut w {
        *v *= inv;
    }
    w
}

/// Mirrors `blur_sample_offsets(radius_px)`.
pub fn blur_sample_offsets(radius_px: f32) -> [f32; 9] {
    let step = radius_px.max(0.0) / 4.0;
    let mut o = [0.0f32; 9];
    for i in 0..9 {
        o[i] = (i as f32 - 4.0) * step;
    }
    o
}

/// Separable 9-tap blur of a single row (or column) given sampling.
/// `sample(x)` returns the rgb at a texel offset. Mirrors the shader's caller
/// loop: `sum(w[i] * sample(offset[i]))`.
pub fn gaussian_blur_1d(rgb_at: impl Fn(f32) -> [f32; 3], map: &FilterValueMap) -> [f32; 3] {
    let sigma = pget(map, "sigma", 1.5);
    let radius_px = pget(map, "radius_px", 8.0);
    let w = gaussian_weights(sigma);
    let o = blur_sample_offsets(radius_px);
    let mut acc = [0.0f32; 3];
    for i in 0..9 {
        let s = rgb_at(o[i]);
        for c in 0..3 {
            acc[c] += w[i] * s[c];
        }
    }
    [clamp01(acc[0]), clamp01(acc[1]), clamp01(acc[2])]
}

// ---- film_grain ----

fn grain_hash12(p: [f32; 2]) -> f32 {
    let mut p3 = [
        (p[0] * 0.1031).fract(),
        (p[1] * 0.1031).fract(),
        (p[0] * 0.1031).fract(),
    ];
    let d = p3[1] * p3[2] + p3[2] * p3[0] + p3[0] * p3[1];
    p3[0] += d + 33.33 * p3[1];
    p3[1] += d + 33.33 * p3[2];
    p3[2] += d + 33.33 * p3[0];
    (p3[0] + p3[1]) * p3[2] % 1.0
}

/// Mirrors `film_grain(rgb, uv, amount, size, seed, time)`.
pub fn film_grain(rgb: [f32; 3], uv: [f32; 2], time: f32, map: &FilterValueMap) -> [f32; 3] {
    let amount = pget(map, "amount", 0.12).clamp(0.0, 0.5);
    let size = pget(map, "size", 1.5).max(0.5);
    let seed = pget(map, "seed", 1.0);
    let base = [clamp01(rgb[0]), clamp01(rgb[1]), clamp01(rgb[2])];
    if amount <= 0.0 {
        return base;
    }
    let px = [(uv[0] * 1920.0 / size).floor(), (uv[1] * 1080.0 / size).floor()];
    let frame = (time * 24.0).floor();
    let s = seed + frame * 0.731;
    let mut acc = 0.0f32;
    for i in 0..3 {
        let fi = i as f32;
        let off = [fi * 17.13 + 3.7, fi * 9.71 + 1.3];
        acc += grain_hash12([px[0] + off[0] + s, px[1] + off[1] + s * 1.37]);
    }
    let g = (acc - 1.5) / 1.5;
    let luma = base[0] * 0.2126 + base[1] * 0.7152 + base[2] * 0.0722;
    let weight = 1.0 - (2.0 * luma - 1.0).abs();
    let d = g * weight * amount;
    [clamp01(base[0] + d), clamp01(base[1] + d), clamp01(base[2] + d)]
}

// ---- duotone ----

/// Mirrors `duotone(rgb, shadow, highlight, mix_amount)`.
pub fn duotone(rgb: [f32; 3], map: &FilterValueMap) -> [f32; 3] {
    let base = [clamp01(rgb[0]), clamp01(rgb[1]), clamp01(rgb[2])];
    let shadow = [
        pget(map, "shadow_r", 0.05),
        pget(map, "shadow_g", 0.02),
        pget(map, "shadow_b", 0.15),
    ];
    let highlight = [
        pget(map, "highlight_r", 1.0),
        pget(map, "highlight_g", 0.85),
        pget(map, "highlight_b", 0.6),
    ];
    let mix_amount = pget(map, "mix_amount", 1.0).clamp(0.0, 1.0);
    let luma = base[0] * 0.2126 + base[1] * 0.7152 + base[2] * 0.0722;
    let t = luma.clamp(0.0, 1.0);
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let grad = shadow[i] + (highlight[i] - shadow[i]) * t;
        out[i] = clamp01(base[i] + (grad - base[i]) * mix_amount);
    }
    out
}

/// Apply a single filter instance on the CPU (non-neighbourhood filters).
/// For the blur use [`gaussian_blur_1d`] with a sampler.
pub fn apply(instance: &FilterInstance, rgb: [f32; 3], uv: [f32; 2], aspect: f32, time: f32, map: &FilterValueMap) -> [f32; 3] {
    if !instance.enabled {
        return rgb;
    }
    match instance.filter.as_str() {
        crate::COLOR_GRADE_ID => color_grade(rgb, map),
        crate::VIGNETTE_ID => vignette(rgb, uv, aspect, map),
        crate::FILM_GRAIN_ID => film_grain(rgb, uv, time, map),
        crate::DUOTONE_ID => duotone(rgb, map),
        _ => rgb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn m(pairs: &[(&str, f32)]) -> FilterValueMap {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert(k.to_string(), *v);
        }
        map
    }

    #[test]
    fn color_grade_identity_returns_input() {
        let map = m(&[]);
        let out = color_grade([0.5, 0.4, 0.3], &map);
        for i in 0..3 {
            assert!((out[i] - [0.5, 0.4, 0.3][i]).abs() < 1e-3, "identity broke: {:?}", out);
        }
    }

    #[test]
    fn exposure_brightens_monotonically() {
        let lo = color_grade([0.4, 0.4, 0.4], &m(&[("exposure", -1.0)]));
        let mid = color_grade([0.4, 0.4, 0.4], &m(&[("exposure", 0.0)]));
        let hi = color_grade([0.4, 0.4, 0.4], &m(&[("exposure", 1.0)]));
        assert!(lo[0] < mid[0] && mid[0] < hi[0]);
    }

    #[test]
    fn saturation_zero_is_grey() {
        let out = color_grade([0.8, 0.2, 0.2], &m(&[("saturation", 0.0)]));
        assert!((out[0] - out[1]).abs() < 1e-3 && (out[1] - out[2]).abs() < 1e-3);
    }

    #[test]
    fn vignette_darkens_corners_keeps_center() {
        let map = m(&[("strength", 0.8), ("radius", 0.4), ("softness", 0.3), ("roundness", 0.0)]);
        let center = vignette([1.0, 1.0, 1.0], [0.5, 0.5], 16.0 / 9.0, &map);
        let corner = vignette([1.0, 1.0, 1.0], [0.0, 0.0], 16.0 / 9.0, &map);
        assert!(center[0] > 0.99);
        assert!(corner[0] < 0.5);
    }

    #[test]
    fn gaussian_weights_sum_to_one() {
        for sigma in [0.3, 1.0, 2.5, 4.0] {
            let s: f32 = gaussian_weights(sigma).iter().sum();
            assert!((s - 1.0).abs() < 1e-5, "sigma {sigma}: sum {s}");
        }
    }

    #[test]
    fn gaussian_offsets_are_symmetric() {
        let o = blur_sample_offsets(8.0);
        assert!((o[0] + o[8]).abs() < 1e-6);
        assert!((o[4]).abs() < 1e-6);
    }

    #[test]
    fn blur_of_constant_is_constant() {
        let out = gaussian_blur_1d(|_| [0.25, 0.5, 0.75], &m(&[("sigma", 2.0), ("radius_px", 8.0)]));
        assert!((out[0] - 0.25).abs() < 1e-4);
        assert!((out[1] - 0.5).abs() < 1e-4);
        assert!((out[2] - 0.75).abs() < 1e-4);
    }

    #[test]
    fn film_grain_zero_amount_is_identity() {
        let out = film_grain([0.5, 0.5, 0.5], [0.3, 0.7], 1.0, &m(&[("amount", 0.0)]));
        assert_eq!(out, [0.5, 0.5, 0.5]);
    }

    #[test]
    fn film_grain_is_deterministic_for_same_time() {
        let map = m(&[("amount", 0.2), ("size", 1.5), ("seed", 3.0)]);
        let a = film_grain([0.5, 0.5, 0.5], [0.3, 0.7], 2.0, &map);
        let b = film_grain([0.5, 0.5, 0.5], [0.3, 0.7], 2.0, &map);
        assert_eq!(a, b);
    }

    #[test]
    fn film_grain_changes_over_time() {
        let map = m(&[("amount", 0.2), ("size", 1.5), ("seed", 3.0)]);
        let a = film_grain([0.5, 0.5, 0.5], [0.3, 0.7], 2.0, &map);
        let b = film_grain([0.5, 0.5, 0.5], [0.3, 0.7], 3.0, &map);
        assert_ne!(a, b);
    }

    #[test]
    fn duotone_full_mix_replaces_colour() {
        let map = m(&[("mix_amount", 1.0), ("shadow_r", 0.0), ("shadow_g", 0.0), ("shadow_b", 0.0), ("highlight_r", 1.0), ("highlight_g", 1.0), ("highlight_b", 1.0)]);
        let out = duotone([0.5, 0.2, 0.9], &map);
        // all channels equal (grey gradient mapped through grey endpoints)
        assert!((out[0] - out[1]).abs() < 1e-4 && (out[1] - out[2]).abs() < 1e-4);
    }

    #[test]
    fn duotone_zero_mix_is_identity() {
        let map = m(&[("mix_amount", 0.0)]);
        let out = duotone([0.5, 0.2, 0.9], &map);
        assert!((out[0] - 0.5).abs() < 1e-6 && (out[1] - 0.2).abs() < 1e-6 && (out[2] - 0.9).abs() < 1e-6);
    }
}
