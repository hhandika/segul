//! CIELAB conversion and color differences.
//!
//! Uses the D65 white point and the CIE 1976 color difference (ΔE*ab),
//! which is enough to tell whether two neighboring fills look distinct.
use super::{Rgb, linear_to_srgb};

// sRGB (linear) to CIE XYZ, D65.
const RGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];

const XYZ_TO_RGB: [[f64; 3]; 3] = [
    [3.2404542, -1.5371385, -0.4985314],
    [-0.9692660, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
];

const WHITE: [f64; 3] = [0.95047, 1.0, 1.08883];
const EPSILON: f64 = 216.0 / 24389.0;
const KAPPA: f64 = 24389.0 / 27.0;

/// A CIELAB color. `l` is lightness from 0 (black) to 100 (white).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

impl Lab {
    /// Convert an sRGB color to CIELAB.
    pub fn from_rgb(color: Rgb) -> Self {
        let xyz = multiply(&RGB_TO_XYZ, &color.to_linear());
        let f = |i: usize| {
            let t = xyz[i] / WHITE[i];
            if t > EPSILON {
                t.cbrt()
            } else {
                (KAPPA * t + 16.0) / 116.0
            }
        };
        let (fx, fy, fz) = (f(0), f(1), f(2));
        Self {
            l: 116.0 * fy - 16.0,
            a: 500.0 * (fx - fy),
            b: 200.0 * (fy - fz),
        }
    }

    /// Convert back to sRGB, clipping colors outside the sRGB gamut.
    pub fn to_rgb(self) -> Rgb {
        let fy = (self.l + 16.0) / 116.0;
        let fx = fy + self.a / 500.0;
        let fz = fy - self.b / 200.0;
        let inverse = |f: f64| {
            let cube = f * f * f;
            if cube > EPSILON {
                cube
            } else {
                (116.0 * f - 16.0) / KAPPA
            }
        };
        let xyz = [
            inverse(fx) * WHITE[0],
            inverse(fy) * WHITE[1],
            inverse(fz) * WHITE[2],
        ];
        let rgb = multiply(&XYZ_TO_RGB, &xyz);
        Rgb::new(
            linear_to_srgb(rgb[0]),
            linear_to_srgb(rgb[1]),
            linear_to_srgb(rgb[2]),
        )
    }

    /// The same hue and chroma at a different lightness.
    pub fn with_lightness(self, l: f64) -> Self {
        Self {
            l: l.clamp(0.0, 100.0),
            ..self
        }
    }
}

/// CIE 1976 color difference between two colors. About 2.3 is the smallest
/// difference people notice side by side; 10 or more reads as clearly different.
pub fn delta_e(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (Lab::from_rgb(a), Lab::from_rgb(b));
    ((a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)).sqrt()
}

fn multiply(matrix: &[[f64; 3]; 3], v: &[f64; 3]) -> [f64; 3] {
    let row = |r: &[f64; 3]| r[0] * v[0] + r[1] * v[1] + r[2] * v[2];
    [row(&matrix[0]), row(&matrix[1]), row(&matrix[2])]
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_lab_round_trip() {
        for hex in ["#FEEBD2", "#9AD9DD", "#0072B2", "#000000", "#FFFFFF"] {
            let color = Rgb::from_hex(hex).unwrap();
            assert_eq!(Lab::from_rgb(color).to_rgb(), color);
        }
    }

    #[test]
    fn test_lab_white_black() {
        let white = Lab::from_rgb(Rgb::WHITE);
        assert!((white.l - 100.0).abs() < 0.01);
        assert!(Lab::from_rgb(Rgb::BLACK).l.abs() < 0.01);
    }

    #[test]
    fn test_delta_e() {
        assert_eq!(delta_e(Rgb::WHITE, Rgb::WHITE), 0.0);
        assert!(delta_e(Rgb::WHITE, Rgb::BLACK) > 99.0);
    }
}
