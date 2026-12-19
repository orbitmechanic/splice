You are writing WGSL fragment shaders for "splice", a Rust/Bevy video editor's filter plug-in system. Each shader is a standalone WGSL module: no imports, no bindings, no entry points, no textures — only pure helper functions and parameter structs. They must compile with wgpu's naga (WebGPU-compatible WGSL).

Write exactly five modules, in this order, each preceded by a line comment `// ---- <name> ----`:

1. color_grade
   struct ColorGradeParams { exposure: f32, contrast: f32, saturation: f32, temperature: f32, tint: f32, lift: f32 }
   fn color_grade(rgb: vec3<f32>, p: ColorGradeParams) -> vec3<f32>
   Neutral values: exposure 0.0 (EV, -2..2), contrast 1.0 (0..2), saturation 1.0 (0..2), temperature -1..1 (negative cool, positive warm), tint -1..1 (negative green, positive magenta), lift -0.5..0.5.
   Apply in this order in linear light where appropriate: exposure (2^EV), white-balance temperature/tint as channel gains, lift, contrast around mid-grey 0.18, saturation via Rec.709 luminance (dot with vec3(0.2126, 0.7152, 0.0722)). Operate in linear light: assume input is sRGB-encoded 0..1, convert to linear with pow(rgb, 2.2), grade, then encode back with pow(x, 1/2.2). Clamp final output to 0..1.

2. vignette
   fn vignette(rgb: vec3<f32>, uv: vec2<f32>, aspect: f32, strength: f32, radius: f32, softness: f32, roundness: f32) -> vec3<f32>
   uv is 0..1 with (0.5,0.5) at center; aspect = width/height; strength 0..1; radius 0..1.5 (where darkening begins); softness 0.01..1; roundness 0..1 (0 = ellipse that follows the frame aspect, 1 = perfect circle).
   Compute d = distance from center, correct x by aspect and lerp by roundness, smoothstep falloff, multiply rgb by (1 - strength * falloff). Clamp.

3. gaussian (separable blur weights)
   fn gaussian_weights(sigma: f32) -> array<f32, 9>
   Returns 9 normalized weights for a 9-tap gaussian kernel centered at index 4, sigma clamped to 0.3..4.0.
   fn blur_sample_offsets(radius_px: f32) -> array<f32, 9>
   Returns 9 texel offsets [-4..4] * (radius_px / 4.0).
   (No texture sampling here; the caller loops over taps.)

4. film_grain
   fn film_grain(rgb: vec3<f32>, uv: vec2<f32>, amount: f32, size: f32, seed: f32, time: f32) -> vec3<f32>
   amount 0..0.5 (0 = off), size 0.5..4.0 (grain cell scale), seed any float, time in seconds.
   Use a deterministic hash noise (no textures, no time builtin): quantize uv into cells of `size` pixels relative to a 1920x1080 frame, hash with seed and floor(time*24), use a gaussian-ish distribution (sum of hashes), luminance-weighted so grain is strongest in midtones (1 - |2*luma - 1|), and add it to rgb scaled by amount. Return clamped rgb.

5. duotone
   fn duotone(rgb: vec3<f32>, shadow: vec3<f32>, highlight: vec3<f32>, mix_amount: f32) -> vec3<f32>
   Convert to Rec.709 luminance, map through a shadow->highlight gradient (both colors given in linear 0..1), lerp original rgb with the duotone result by mix_amount 0..1. Clamp.

Rules: valid WGSL; f32 literals always suffixed (e.g. 0.5, not 0.5f); no `let` mutation, use `var`; functions must be deterministic; keep each function under 40 lines. Output ONLY the code, no prose, no markdown fences.
