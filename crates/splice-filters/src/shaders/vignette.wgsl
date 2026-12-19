// Authored by DeepSeek (deepseek-flash), 2026-12-19. Prompt: docs/ai/2026-12-19-filter-shaders.prompt.md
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
