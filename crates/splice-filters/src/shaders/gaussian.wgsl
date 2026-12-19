// Authored by DeepSeek (deepseek-flash), 2026-12-19. Prompt: docs/ai/2026-12-19-filter-shaders.prompt.md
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
