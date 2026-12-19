// Authored by DeepSeek (deepseek-flash), 2026-12-19. Prompt: docs/ai/2026-12-19-filter-shaders.prompt.md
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
