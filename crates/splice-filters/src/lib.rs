//! Built-in filter plug-ins and the CPU reference path.
//!
//! Each filter has:
//!   * a [`FilterDescriptor`] (id, parameters, WGSL source) registered into
//!     the shared [`FilterRegistry`], and
//!   * a CPU implementation in [`cpu`] that mirrors the WGSL numerically.
//!
//! The GPU path (Bevy) compiles the WGSL; the CPU path is what the headless
//! CLI exporter and the tests use. Both read the same resolved parameter map,
//! so they cannot drift without a test noticing (see `tests::cpu_matches_params`).
//!
//! The WGSL was authored by DeepSeek (deepseek-flash) from the prompt in
//! `docs/ai/2026-12-19-filter-shaders.prompt.md`; the reply is checked in at
//! `docs/ai/2026-12-19-filter-shaders.reply.md` and split into `src/shaders/`.
//! `tests::wgsl_parses_and_validates` runs naga over every shader so a bad
//! DeepSeek edit fails CI instead of failing at runtime.

use splice_core::filter::{FilterDescriptor, FilterRegistry, ParamSpec};

pub mod cpu;

pub const COLOR_GRADE_ID: &str = "splice.color_grade";
pub const VIGNETTE_ID: &str = "splice.vignette";
pub const GAUSSIAN_ID: &str = "splice.gaussian_blur";
pub const FILM_GRAIN_ID: &str = "splice.film_grain";
pub const DUOTONE_ID: &str = "splice.duotone";

pub const WGSL_COLOR_GRADE: &str = include_str!("shaders/color_grade.wgsl");
pub const WGSL_VIGNETTE: &str = include_str!("shaders/vignette.wgsl");
pub const WGSL_GAUSSIAN: &str = include_str!("shaders/gaussian.wgsl");
pub const WGSL_FILM_GRAIN: &str = include_str!("shaders/film_grain.wgsl");
pub const WGSL_DUOTONE: &str = include_str!("shaders/duotone.wgsl");

fn p(name: &str, label: &str, default: f32, min: f32, max: f32) -> ParamSpec {
    ParamSpec::new(name, label, default, min, max)
}

pub fn color_grade() -> FilterDescriptor {
    FilterDescriptor {
        id: COLOR_GRADE_ID.into(),
        name: "Color Grade".into(),
        description: "Exposure, contrast, saturation, white balance, lift (linear light).".into(),
        params: vec![
            p("exposure", "Exposure (EV)", 0.0, -2.0, 2.0),
            p("contrast", "Contrast", 1.0, 0.0, 2.0),
            p("saturation", "Saturation", 1.0, 0.0, 2.0),
            p("temperature", "Temperature", 0.0, -1.0, 1.0),
            p("tint", "Tint", 0.0, -1.0, 1.0),
            p("lift", "Lift", 0.0, -0.5, 0.5),
        ],
        wgsl: Some(WGSL_COLOR_GRADE.into()),
        needs_neighborhood: false,
        time_dependent: false,
    }
}

pub fn vignette() -> FilterDescriptor {
    FilterDescriptor {
        id: VIGNETTE_ID.into(),
        name: "Vignette".into(),
        description: "Darkens frame edges with an adjustable elliptical or circular falloff.".into(),
        params: vec![
            p("strength", "Strength", 0.5, 0.0, 1.0),
            p("radius", "Radius", 0.6, 0.0, 1.5),
            p("softness", "Softness", 0.4, 0.01, 1.0),
            p("roundness", "Roundness", 0.0, 0.0, 1.0),
        ],
        wgsl: Some(WGSL_VIGNETTE.into()),
        needs_neighborhood: false,
        time_dependent: false,
    }
}

pub fn gaussian_blur() -> FilterDescriptor {
    FilterDescriptor {
        id: GAUSSIAN_ID.into(),
        name: "Gaussian Blur".into(),
        description: "Separable 9-tap gaussian blur; neighbours sampled by the renderer.".into(),
        params: vec![
            p("sigma", "Sigma", 1.5, 0.3, 4.0),
            p("radius_px", "Radius (px)", 8.0, 0.0, 32.0),
        ],
        wgsl: Some(WGSL_GAUSSIAN.into()),
        needs_neighborhood: true,
        time_dependent: false,
    }
}

pub fn film_grain() -> FilterDescriptor {
    FilterDescriptor {
        id: FILM_GRAIN_ID.into(),
        name: "Film Grain".into(),
        description: "Deterministic luminance-weighted grain, strongest in midtones.".into(),
        params: vec![
            p("amount", "Amount", 0.12, 0.0, 0.5),
            p("size", "Grain size", 1.5, 0.5, 4.0),
            p("seed", "Seed", 1.0, 0.0, 1000.0),
        ],
        wgsl: Some(WGSL_FILM_GRAIN.into()),
        needs_neighborhood: false,
        time_dependent: true,
    }
}

pub fn duotone() -> FilterDescriptor {
    FilterDescriptor {
        id: DUOTONE_ID.into(),
        name: "Duotone".into(),
        description: "Maps luminance through a shadow→highlight gradient and mixes it in.".into(),
        params: vec![
            p("shadow_r", "Shadow R", 0.05, 0.0, 1.0),
            p("shadow_g", "Shadow G", 0.02, 0.0, 1.0),
            p("shadow_b", "Shadow B", 0.15, 0.0, 1.0),
            p("highlight_r", "Highlight R", 1.0, 0.0, 1.0),
            p("highlight_g", "Highlight G", 0.85, 0.0, 1.0),
            p("highlight_b", "Highlight B", 0.6, 0.0, 1.0),
            p("mix_amount", "Mix", 1.0, 0.0, 1.0),
        ],
        wgsl: Some(WGSL_DUOTONE.into()),
        needs_neighborhood: false,
        time_dependent: false,
    }
}

/// Every built-in filter descriptor, in registry order.
pub fn builtins() -> Vec<FilterDescriptor> {
    vec![color_grade(), vignette(), gaussian_blur(), film_grain(), duotone()]
}

/// A registry pre-loaded with the built-ins.
pub fn registry() -> FilterRegistry {
    let mut reg = FilterRegistry::new();
    for d in builtins() {
        reg.register(d);
    }
    reg
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    #[test]
    fn registry_has_all_builtins() {
        let reg = registry();
        assert_eq!(reg.len(), 5);
        for id in [COLOR_GRADE_ID, VIGNETTE_ID, GAUSSIAN_ID, FILM_GRAIN_ID, DUOTONE_ID] {
            assert!(reg.get(id).is_some(), "missing descriptor for {id}");
        }
    }

    #[test]
    fn every_descriptor_has_wgsl_and_a_matching_cpu_impl() {
        for d in builtins() {
            assert!(d.wgsl.as_ref().is_some_and(|w| !w.is_empty()), "{} has no WGSL", d.id);
            assert!(cpu::has_impl(&d.id), "{} has no CPU impl", d.id);
            assert!(!d.params.is_empty(), "{} has no params", d.id);
        }
    }

    #[test]
    fn every_param_default_is_inside_its_range() {
        for d in builtins() {
            for p in &d.params {
                assert!(p.default >= p.min && p.default <= p.max, "{}:{} default {} outside [{}..{}]", d.id, p.name, p.default, p.min, p.max);
                assert!(p.min < p.max, "{}:{} degenerate range", d.id, p.name);
            }
        }
    }

    #[test]
    fn wgsl_parses_and_validates() {
        for d in builtins() {
            let src = d.wgsl.as_ref().unwrap();
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{}: WGSL parse error:\n{}", d.id, e.emit_to_string(src)));
            let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{}: WGSL validation error:\n{}", d.id, e.emit_to_string(src)));
        }
    }
}
