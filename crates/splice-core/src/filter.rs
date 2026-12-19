//! Filter plug-in architecture.
//!
//! A plug-in *describes* itself with a [`FilterDescriptor`]: an id, a display
//! name, and an ordered list of parameters. A [`FilterInstance`] is what lives
//! on a clip: the descriptor id, a `enabled` flag, and a map of parameter
//! values. The renderer looks the descriptor up in a registry and turns the
//! instance into either a WGSL fragment stage (GPU path) or a CPU pixel pass
//! (export/headless path). The same values drive both.
//!
//! Plug-ins can be registered statically ([`FilterRegistry::with_builtins`])
//! or loaded from a manifest directory at runtime, so a third-party filter is
//! just a descriptor JSON plus a shader file.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Resolved parameter values passed to a filter implementation (name -> value).
pub type FilterValueMap = BTreeMap<String, f32>;

/// A single tunable parameter of a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    /// Machine name used in [`FilterInstance::values`] and as the WGSL field.
    pub name: String,
    /// Label shown in the inspector.
    pub label: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    /// Quantization step for UI drag (0 = continuous).
    pub step: f32,
}

impl ParamSpec {
    pub fn new(name: &str, label: &str, default: f32, min: f32, max: f32) -> ParamSpec {
        ParamSpec {
            name: name.to_string(),
            label: label.to_string(),
            default,
            min,
            max,
            step: 0.0,
        }
    }

    pub fn with_step(mut self, step: f32) -> ParamSpec {
        self.step = step;
        self
    }

    pub fn clamp(&self, v: f32) -> f32 {
        v.clamp(self.min, self.max)
    }
}

/// Static description of a filter plug-in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterDescriptor {
    /// Reverse-DNS style unique id, e.g. `splice.color_grade`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub params: Vec<ParamSpec>,
    /// WGSL source for the fragment stage (empty for CPU-only filters).
    pub wgsl: Option<String>,
    /// Whether the filter needs neighbouring pixels (blur, grain …).
    pub needs_neighborhood: bool,
    /// Whether the filter is time-dependent (grain, glitch …).
    pub time_dependent: bool,
}

impl FilterDescriptor {
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }

    /// A new instance with every parameter at its default.
    pub fn default_instance(&self) -> FilterInstance {
        FilterInstance {
            id: 0,
            filter: self.id.clone(),
            enabled: true,
            values: self
                .params
                .iter()
                .map(|p| (p.name.clone(), p.default))
                .collect(),
        }
    }
}

/// A filter as applied to a particular clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterInstance {
    /// Timeline-unique instance id (for the inspector / undo stack).
    pub id: u64,
    /// Descriptor id this instance refers to.
    pub filter: String,
    pub enabled: bool,
    /// Parameter values keyed by [`ParamSpec::name`]. Missing = default.
    pub values: BTreeMap<String, f32>,
}

impl FilterInstance {
    pub fn get(&self, name: &str) -> Option<f32> {
        self.values.get(name).copied()
    }

    /// Resolve against a descriptor: clamp every value and fill in defaults.
    pub fn resolved(&self, desc: &FilterDescriptor) -> BTreeMap<String, f32> {
        let mut out = BTreeMap::new();
        for p in &desc.params {
            let v = self.values.get(&p.name).copied().unwrap_or(p.default);
            out.insert(p.name.clone(), p.clamp(v));
        }
        out
    }
}

/// A filter slim: in-process registry with stable ordering.
#[derive(Debug, Default, Clone)]
pub struct FilterRegistry {
    descriptors: Vec<FilterDescriptor>,
}

impl FilterRegistry {
    pub fn new() -> FilterRegistry {
        FilterRegistry::default()
    }

    pub fn register(&mut self, d: FilterDescriptor) {
        if let Some(existing) = self.descriptors.iter_mut().find(|x| x.id == d.id) {
            *existing = d;
        } else {
            self.descriptors.push(d);
        }
    }

    pub fn get(&self, id: &str) -> Option<&FilterDescriptor> {
        self.descriptors.iter().find(|d| d.id == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &FilterDescriptor> {
        self.descriptors.iter()
    }

    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grade() -> FilterDescriptor {
        FilterDescriptor {
            id: "splice.color_grade".into(),
            name: "Color Grade".into(),
            description: "Exposure / contrast / saturation".into(),
            params: vec![
                ParamSpec::new("exposure", "Exposure", 0.0, -2.0, 2.0),
                ParamSpec::new("contrast", "Contrast", 1.0, 0.0, 2.0),
                ParamSpec::new("saturation", "Saturation", 1.0, 0.0, 2.0),
            ],
            wgsl: None,
            needs_neighborhood: false,
            time_dependent: false,
        }
    }

    #[test]
    fn default_instance_uses_defaults() {
        let d = grade();
        let i = d.default_instance();
        assert_eq!(i.get("contrast"), Some(1.0));
        assert_eq!(i.filter, "splice.color_grade");
        assert!(i.enabled);
    }

    #[test]
    fn resolved_clamps_out_of_range_values() {
        let d = grade();
        let mut i = d.default_instance();
        i.values.insert("contrast".into(), 9.0);
        i.values.insert("exposure".into(), -99.0);
        let r = i.resolved(&d);
        assert_eq!(r["contrast"], 2.0);
        assert_eq!(r["exposure"], -2.0);
        assert_eq!(r["saturation"], 1.0);
    }

    #[test]
    fn registry_upserts_by_id() {
        let mut reg = FilterRegistry::new();
        reg.register(grade());
        let mut other = grade();
        other.name = "Grade 2".into();
        reg.register(other);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.get("splice.color_grade").unwrap().name, "Grade 2");
    }
}
