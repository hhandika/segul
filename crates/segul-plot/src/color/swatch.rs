//! Named colors for picking a single color, such as a highlight or a box.
//!
//! Two groups: black, grays, and white at even CIELAB lightness steps, then
//! nine hues in a light, mid, and deep shade (about L* 80, 55, and 35;
//! yellow is lighter so it still reads as yellow). Use [`Palette`] for chart
//! series instead; these colors are not designed to stay distinct with color
//! vision deficiencies.
//!
//! [`Palette`]: super::Palette
use super::Rgb;

/// A named color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swatch {
    /// Stable name for saving, such as `deep-blue`.
    pub name: &'static str,
    /// Name for menus and tooltips, such as `Deep blue`.
    pub label: &'static str,
    pub color: Rgb,
}

impl Swatch {
    const fn new(name: &'static str, label: &'static str, rgb: u32) -> Self {
        Self {
            name,
            label,
            color: Rgb::from_u32(rgb),
        }
    }

    /// The swatch called `name`, in any group.
    pub fn find(name: &str) -> Option<Self> {
        GRAYS
            .iter()
            .chain(HUES.iter().flatten())
            .find(|s| s.name == name)
            .copied()
    }
}

/// A labeled group of swatches, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwatchGroup {
    pub label: &'static str,
    pub swatches: Vec<Swatch>,
}

/// Hue names, in the order of [`hues`].
pub const HUE_LABELS: [&str; 9] = [
    "Red", "Orange", "Yellow", "Green", "Teal", "Blue", "Purple", "Pink", "Brown",
];

/// Shade names, in the order of each hue in [`hues`].
pub const SHADE_LABELS: [&str; 3] = ["Light", "Mid", "Deep"];

const GRAYS: [Swatch; 8] = [
    Swatch::new("black", "Black", 0x000000),
    Swatch::new("darkest-gray", "Darkest gray", 0x303030),
    Swatch::new("dark-gray", "Dark gray", 0x525252),
    Swatch::new("gray", "Gray", 0x777777),
    Swatch::new("light-gray", "Light gray", 0x9E9E9E),
    Swatch::new("lighter-gray", "Lighter gray", 0xC6C6C6),
    Swatch::new("lightest-gray", "Lightest gray", 0xE8E8E8),
    Swatch::new("white", "White", 0xFFFFFF),
];

const HUES: [[Swatch; 3]; 9] = [
    [
        Swatch::new("light-red", "Light red", 0xFEB4AC),
        Swatch::new("red", "Red", 0xE3524F),
        Swatch::new("deep-red", "Deep red", 0x952D2D),
    ],
    [
        Swatch::new("light-orange", "Light orange", 0xF4BA94),
        Swatch::new("orange", "Orange", 0xC96B1B),
        Swatch::new("deep-orange", "Deep orange", 0x824005),
    ],
    [
        Swatch::new("light-yellow", "Light yellow", 0xFCE18C),
        Swatch::new("yellow", "Yellow", 0xE7C50D),
        Swatch::new("deep-yellow", "Deep yellow", 0x9A8200),
    ],
    [
        Swatch::new("light-green", "Light green", 0xA5D29F),
        Swatch::new("green", "Green", 0x2D9735),
        Swatch::new("deep-green", "Deep green", 0x0F601A),
    ],
    [
        Swatch::new("light-teal", "Light teal", 0x6ED7D5),
        Swatch::new("teal", "Teal", 0x0A9391),
        Swatch::new("deep-teal", "Deep teal", 0x005C5C),
    ],
    [
        Swatch::new("light-blue", "Light blue", 0x9CCAFF),
        Swatch::new("blue", "Blue", 0x008AD4),
        Swatch::new("deep-blue", "Deep blue", 0x045687),
    ],
    [
        Swatch::new("light-purple", "Light purple", 0xD1BDF7),
        Swatch::new("purple", "Purple", 0x9070E1),
        Swatch::new("deep-purple", "Deep purple", 0x5A4494),
    ],
    [
        Swatch::new("light-pink", "Light pink", 0xFBB1D2),
        Swatch::new("pink", "Pink", 0xDE4B99),
        Swatch::new("deep-pink", "Deep pink", 0x922861),
    ],
    [
        Swatch::new("light-brown", "Light brown", 0xDFBA9C),
        Swatch::new("brown", "Brown", 0xA1724B),
        Swatch::new("deep-brown", "Deep brown", 0x664426),
    ],
];

/// Black, grays, and white, from dark to light.
pub fn grays() -> &'static [Swatch] {
    &GRAYS
}

/// Each hue of [`HUE_LABELS`] in the shades of [`SHADE_LABELS`].
pub fn hues() -> &'static [[Swatch; 3]] {
    &HUES
}

/// The grays, then the hues hue by hue.
pub fn swatch_groups() -> Vec<SwatchGroup> {
    vec![
        SwatchGroup {
            label: "Black & gray",
            swatches: GRAYS.to_vec(),
        },
        SwatchGroup {
            label: "More colors",
            swatches: HUES.iter().flatten().copied().collect(),
        },
    ]
}

#[cfg(test)]
mod test {
    use std::collections::HashSet;

    use super::*;
    use crate::color::{Lab, delta_e};

    #[test]
    fn test_names_are_unique() {
        let all: Vec<Swatch> = swatch_groups()
            .into_iter()
            .flat_map(|g| g.swatches)
            .collect();
        let names: HashSet<&str> = all.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), all.len());
        assert_eq!(
            all.len(),
            GRAYS.len() + HUE_LABELS.len() * SHADE_LABELS.len()
        );
    }

    #[test]
    fn test_grays_go_dark_to_light() {
        let lightness: Vec<f64> = grays().iter().map(|s| Lab::from_rgb(s.color).l).collect();
        assert!(lightness.windows(2).all(|w| w[0] < w[1]));
        assert!(
            grays()
                .iter()
                .all(|s| s.color.r == s.color.g && s.color.g == s.color.b)
        );
    }

    #[test]
    fn test_shades_are_distinct() {
        for shades in hues() {
            let l: Vec<f64> = shades.iter().map(|s| Lab::from_rgb(s.color).l).collect();
            assert!(l[0] > l[1] && l[1] > l[2]);
            assert!(delta_e(shades[0].color, shades[1].color) > 10.0);
            assert!(delta_e(shades[1].color, shades[2].color) > 10.0);
        }
    }

    #[test]
    fn test_find() {
        assert_eq!(
            Swatch::find("deep-blue").unwrap().color,
            Rgb::from_u32(0x045687)
        );
        assert_eq!(Swatch::find("black").unwrap().color, Rgb::BLACK);
        assert!(Swatch::find("rainbow").is_none());
    }
}
