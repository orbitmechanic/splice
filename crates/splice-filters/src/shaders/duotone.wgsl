// Authored by DeepSeek (deepseek-flash), 2026-12-19. Prompt: docs/ai/2026-12-19-filter-shaders.prompt.md
fn duotone(rgb: vec3<f32>, shadow: vec3<f32>, highlight: vec3<f32>, mix_amount: f32) -> vec3<f32> {
    let base = clamp(rgb, vec3(0.0), vec3(1.0));
    let luma = dot(base, vec3(0.2126, 0.7152, 0.0722));
    let grad = mix(shadow, highlight, clamp(luma, 0.0, 1.0));
    let t = clamp(mix_amount, 0.0, 1.0);
    return clamp(mix(base, grad, t), vec3(0.0), vec3(1.0));
}
