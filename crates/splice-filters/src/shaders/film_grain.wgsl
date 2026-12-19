// Authored by DeepSeek (deepseek-flash), 2026-12-19. Prompt: docs/ai/2026-12-19-filter-shaders.prompt.md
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
