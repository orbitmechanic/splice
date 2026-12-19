//! Picture-in-picture masks.
//!
//! A mask describes an alpha region in normalized clip space (0..1 on both
//! axes, origin top-left) plus a placement transform. The renderer turns this
//! into a shader-side `alpha_mask(uv)` (a matte) and a content transform, so
//! a masked clip composites over whatever is below it on the track stack.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskShape {
    /// Axis-aligned rectangle; `radius` (0..0.5 of the shorter side) rounds the corners.
    Rect,
    /// Ellipse inscribed in the mask box.
    Ellipse,
    /// Rounded rectangle with independent corner radius.
    RoundedRect,
    /// Feather width for soft edges, as a fraction of the mask's shorter side.
    Soft,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub shape: MaskShape,
    /// Mask box in parent-clip normalized coordinates (0..1), origin top-left.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Corner radius as a fraction of the shorter side (0..0.5).
    pub radius: f32,
    /// Feathering in the same normalized units (0 = hard edge).
    pub feather: f32,
    /// Counter-clockwise rotation in degrees about the box center.
    pub rotation_deg: f32,
    /// Whether content outside the mask shape is cut (true = PiP matte)
    /// or only the border is drawn (false = vignette-style frame).
    pub cut_outside: bool,
}

impl Default for Mask {
    fn default() -> Self {
        Mask {
            shape: MaskShape::Rect,
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            radius: 0.0,
            feather: 0.0,
            rotation_deg: 0.0,
            cut_outside: true,
        }
    }
}

impl Mask {
    /// A classic picture-in-picture placement: bottom-right corner, 28% wide.
    pub fn pip_corner() -> Mask {
        Mask {
            shape: MaskShape::RoundedRect,
            x: 0.68,
            y: 0.68,
            w: 0.28,
            h: 0.28,
            radius: 0.08,
            feather: 0.01,
            rotation_deg: 0.0,
            cut_outside: true,
        }
    }

    /// Signed distance to the mask shape in normalized units (negative = inside).
    pub fn signed_distance(&self, u: f32, v: f32) -> f32 {
        let cx = self.x + self.w * 0.5;
        let cy = self.y + self.h * 0.5;
        let mut px = u - cx;
        let mut py = v - cy;
        if self.rotation_deg != 0.0 {
            let a = -self.rotation_deg.to_radians();
            let (s, c) = a.sin_cos();
            let rx = px * c - py * s;
            let ry = px * s + py * c;
            px = rx;
            py = ry;
        }
        let hw = (self.w * 0.5).abs().max(1e-6);
        let hh = (self.h * 0.5).abs().max(1e-6);
        let r = self.radius.clamp(0.0, 0.5) * hw.min(hh);
        match self.shape {
            MaskShape::Ellipse => {
                let nx = px / hw;
                let ny = py / hh;
                let k = (nx * nx + ny * ny).sqrt();
                (k - 1.0) * hw.min(hh)
            }
            MaskShape::Rect | MaskShape::RoundedRect | MaskShape::Soft => {
                let qx = px.abs() - (hw - r);
                let qy = py.abs() - (hh - r);
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let inside = qx.max(qy).min(0.0);
                outside + inside - r
            }
        }
    }

    /// Alpha coverage (0..1) at a normalized point, including feathering.
    pub fn alpha_at(&self, u: f32, v: f32) -> f32 {
        let d = self.signed_distance(u, v);
        let f = self.feather.max(1e-6);
        // smoothstep over the feather band centred on the boundary
        let t = ((d + f * 0.5) / f).clamp(0.0, 1.0);
        let inside = 1.0 - t * t * (3.0 - 2.0 * t); // 1 inside, 0 outside
        if self.cut_outside { inside } else { 1.0 - inside }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_center_is_inside_corner_is_outside() {
        let m = Mask { x: 0.25, y: 0.25, w: 0.5, h: 0.5, ..Mask::default() };
        assert!(m.alpha_at(0.5, 0.5) > 0.99);
        assert!(m.alpha_at(0.0, 0.0) < 0.01);
    }

    #[test]
    fn full_frame_default_is_fully_opaque_inside() {
        let m = Mask::default();
        assert!(m.alpha_at(0.5, 0.5) > 0.99);
        assert!(m.alpha_at(0.001, 0.001) > 0.49);
    }

    #[test]
    fn pip_corner_box_contains_its_center_only() {
        let m = Mask::pip_corner();
        let cx = m.x + m.w * 0.5;
        let cy = m.y + m.h * 0.5;
        assert!(m.alpha_at(cx, cy) > 0.99);
        assert!(m.alpha_at(0.1, 0.1) < 0.01);
    }

    #[test]
    fn feather_softens_edge() {
        let hard = Mask { feather: 0.0, ..Mask::default() };
        let soft = Mask { feather: 0.1, cut_outside: true, ..Mask::default() };
        // On the boundary of a full-frame rect; the soft mask should be partial.
        let a = soft.alpha_at(0.0, 0.5);
        assert!(a > 0.0 && a < 1.0, "expected partial alpha on feathered edge, got {a}");
        assert!(hard.alpha_at(0.5, 0.5) > 0.99);
    }

    #[test]
    fn ellipse_corners_are_outside() {
        let m = Mask { shape: MaskShape::Ellipse, ..Mask::default() };
        assert!(m.alpha_at(0.5, 0.5) > 0.99);
        assert!(m.alpha_at(0.02, 0.02) < 0.01);
    }

    #[test]
    fn rotation_is_reversible_about_center() {
        let m = Mask { rotation_deg: 90.0, ..Mask::pip_corner() };
        let cx = m.x + m.w * 0.5;
        let cy = m.y + m.h * 0.5;
        assert!(m.alpha_at(cx, cy) > 0.99);
    }
}
