//! Units and values for the scale bar and the axis.
use segul_core::core::tree::view::{AnnotationLayer, LayerValue, TreeLayer, TreeScale, TreeView};
use segul_core::parser::tree::{NodeId, Tree};
use segul_core::timescale::band::AgeUnit;

/// Units offered when cycling, after auto and none.
const PRESETS: [&str; 6] = ["subs/site", "Myr", "kyr", "yr", "Ma", "ka"];

/// A unit shown after the scale bar length or on the axis.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) enum UnitChoice {
    /// Picked from the tree: time units for dated trees, none otherwise.
    #[default]
    Auto,
    None,
    Preset(&'static str),
    Custom(String),
}

impl UnitChoice {
    /// Reads `auto`, `none`, or any other text as a custom unit.
    pub(super) fn parse(text: &str) -> Self {
        let text = text.trim();
        match text.to_lowercase().as_str() {
            "" | "auto" => Self::Auto,
            "none" => Self::None,
            _ => match PRESETS.iter().find(|p| p.eq_ignore_ascii_case(text)) {
                Some(preset) => Self::Preset(preset),
                None => Self::Custom(text.to_string()),
            },
        }
    }

    /// Auto, none, then each preset, and back to auto. A custom unit moves
    /// on to auto.
    pub(super) fn next(&self) -> Self {
        match self {
            Self::Auto => Self::None,
            Self::None => Self::Preset(PRESETS[0]),
            Self::Preset(unit) => match PRESETS.iter().position(|p| p == unit) {
                Some(i) if i + 1 < PRESETS.len() => Self::Preset(PRESETS[i + 1]),
                _ => Self::Auto,
            },
            Self::Custom(_) => Self::Auto,
        }
    }

    /// The unit text, with `auto` filled in.
    pub(super) fn resolve(&self, auto: Option<&str>) -> Option<String> {
        match self {
            Self::Auto => auto.map(str::to_string),
            Self::None => None,
            Self::Preset(unit) => Some(unit.to_string()),
            Self::Custom(unit) => Some(unit.clone()),
        }
    }

    /// Name for menus, with what auto picks.
    pub(super) fn label(&self, auto: Option<&str>) -> String {
        match self {
            Self::Auto => format!("auto ({})", auto.unwrap_or("none")),
            Self::None => String::from("none"),
            Self::Preset(unit) => unit.to_string(),
            Self::Custom(unit) => format!("{unit} (custom)"),
        }
    }

    /// Custom text to edit, empty for the others.
    pub(super) fn custom_text(&self) -> String {
        match self {
            Self::Custom(unit) => unit.clone(),
            _ => String::new(),
        }
    }
}

/// Age symbol, for points in time on the axis.
pub(super) fn age_symbol(unit: AgeUnit) -> &'static str {
    match unit {
        AgeUnit::Ma => "Ma",
        AgeUnit::Ka => "ka",
        AgeUnit::Years => "yr ago",
    }
}

/// Duration symbol, for spans of time on the scale bar.
pub(super) fn duration_symbol(unit: AgeUnit) -> &'static str {
    match unit {
        AgeUnit::Ma => "Myr",
        AgeUnit::Ka => "kyr",
        AgeUnit::Years => "yr",
    }
}

/// Values the scale bar measures.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) enum BarValues {
    /// The values the tree is drawn with, so the bar agrees with the axis.
    #[default]
    MatchTree,
    Heights,
    HeightMedians,
    Lengths,
    LengthMedians,
}

impl BarValues {
    const ALL: [Self; 5] = [
        Self::MatchTree,
        Self::Heights,
        Self::HeightMedians,
        Self::Lengths,
        Self::LengthMedians,
    ];

    pub(super) fn parse(text: &str) -> Option<Self> {
        match text.to_lowercase().as_str() {
            "match" | "auto" => Some(Self::MatchTree),
            "height" | "heights" => Some(Self::Heights),
            "height-median" => Some(Self::HeightMedians),
            "length" | "lengths" => Some(Self::Lengths),
            "length-median" => Some(Self::LengthMedians),
            _ => None,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::MatchTree => "match tree",
            Self::Heights => "node heights",
            Self::HeightMedians => "median node heights",
            Self::Lengths => "branch lengths",
            Self::LengthMedians => "median branch lengths",
        }
    }

    /// The next choice `view` has values for.
    pub(super) fn next(&self, view: &TreeView) -> Self {
        let start = Self::ALL.iter().position(|v| v == self).unwrap_or(0);
        (1..=Self::ALL.len())
            .map(|step| Self::ALL[(start + step) % Self::ALL.len()])
            .find(|v| v.depth(view).is_some() || *v == Self::MatchTree)
            .unwrap_or(Self::MatchTree)
    }

    /// The values the tree is drawn with in `scale`.
    pub(super) fn drawn(scale: TreeScale, view: &TreeView) -> Self {
        if scale == TreeScale::Height && view.has_heights() {
            Self::Heights
        } else {
            Self::Lengths
        }
    }

    /// Distance from the root to its farthest tip in these values, or
    /// `None` when the tree lacks them.
    pub(super) fn depth(&self, view: &TreeView) -> Option<f64> {
        let tree = view.tree();
        let depth = match self {
            Self::MatchTree => return None,
            Self::Heights => height_depth(tree, "height")?,
            Self::HeightMedians => height_depth(tree, "height_median")?,
            Self::Lengths => {
                if !view.has_lengths() {
                    return None;
                }
                view.x_range(TreeScale::Length).1
            }
            Self::LengthMedians => length_depth(tree, "length_median")?,
        };
        (depth > 0.0 && depth.is_finite()).then_some(depth)
    }

    /// Bar units per drawn unit in `scale`: 1 when the bar matches the
    /// tree, else the ratio of tree depths. `None` when the tree lacks these
    /// values.
    pub(super) fn ratio(&self, scale: TreeScale, view: &TreeView) -> Option<f64> {
        let drawn = Self::drawn(scale, view);
        if *self == Self::MatchTree || *self == drawn {
            return Some(1.0);
        }
        Some(self.depth(view)? / drawn.depth(view)?)
    }
}

fn number(layer: &AnnotationLayer, tree: &Tree, id: NodeId) -> Option<f64> {
    match layer.value(tree, id) {
        Some(LayerValue::Number(value)) => Some(value),
        _ => None,
    }
}

// Root height less the youngest tip, when every internal node has `key`.
// Tips without it sit at age 0.
fn height_depth(tree: &Tree, key: &str) -> Option<f64> {
    let layer = AnnotationLayer::new(key);
    let mut root = None;
    let mut youngest = f64::INFINITY;
    for id in tree.preorder() {
        let value = number(&layer, tree, id);
        if tree.is_leaf(id) {
            youngest = youngest.min(value.unwrap_or(0.0));
        } else {
            let value = value?;
            root.get_or_insert(value);
        }
    }
    Some(root? - youngest)
}

// Longest root-to-tip sum of `key`, when every branch has it.
fn length_depth(tree: &Tree, key: &str) -> Option<f64> {
    let layer = AnnotationLayer::new(key);
    let mut sums = vec![0.0; tree.len()];
    let mut deepest = 0.0f64;
    for id in tree.preorder() {
        let Some(parent) = tree.parent(id) else {
            continue;
        };
        sums[id.index()] = sums[parent.index()] + number(&layer, tree, id)?;
        deepest = deepest.max(sums[id.index()]);
    }
    Some(deepest)
}

#[cfg(test)]
mod test {
    use super::*;
    use segul_core::parser::tree::parse_tree_str;

    #[test]
    fn test_unit_choice() {
        assert_eq!(UnitChoice::parse("auto"), UnitChoice::Auto);
        assert_eq!(UnitChoice::parse("MYR"), UnitChoice::Preset("Myr"));
        assert_eq!(
            UnitChoice::parse("generations"),
            UnitChoice::Custom(String::from("generations"))
        );
        assert_eq!(
            UnitChoice::Auto.resolve(Some("Myr")).as_deref(),
            Some("Myr")
        );
        assert_eq!(UnitChoice::None.resolve(Some("Myr")), None);
        let mut unit = UnitChoice::Auto;
        for _ in 0..PRESETS.len() + 2 {
            unit = unit.next();
        }
        assert_eq!(unit, UnitChoice::Auto);
    }

    #[test]
    fn test_bar_values() {
        // Mean lengths and heights that disagree, as in MCC summaries.
        let tree = parse_tree_str(
            "((A[&length=1.2,length_median=1.0]:1.2,B[&length=1.2,length_median=1.0]:1.2)\
             [&height=1.0,height_median=0.9,length=0.6,length_median=0.5]:0.6,\
             C[&length=2.0,length_median=1.5]:2.0)[&height=2.0,height_median=1.8];",
        )
        .unwrap();
        let view = TreeView::new(tree);
        assert_eq!(BarValues::Heights.depth(&view), Some(2.0));
        assert_eq!(BarValues::HeightMedians.depth(&view), Some(1.8));
        assert_eq!(BarValues::Lengths.depth(&view), Some(2.0));
        assert_eq!(BarValues::LengthMedians.depth(&view), Some(1.5));
        assert_eq!(
            BarValues::MatchTree.ratio(TreeScale::Height, &view),
            Some(1.0)
        );
        let ratio = BarValues::HeightMedians
            .ratio(TreeScale::Height, &view)
            .unwrap();
        assert!((ratio - 0.9).abs() < 1e-9);

        // Undated trees only offer branch lengths.
        let view = TreeView::new(parse_tree_str("((A:1,B:2):1,C:3);").unwrap());
        assert_eq!(BarValues::MatchTree.next(&view), BarValues::Lengths);
        assert_eq!(BarValues::Lengths.next(&view), BarValues::MatchTree);
    }
}
