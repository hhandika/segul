//! Node support symbols: filled for strong support, open for weak, none
//! below the weak cutoff, plus where the legend sits and which weak
//! branches are collapsed.

use anyhow::{Result, bail};
use segul_core::core::tree::collapse::CollapseRule;
use segul_core::core::tree::support::{
    SupportClass, SupportClassifier, SupportParts, SupportScheme, SupportSource, node_support,
};
use segul_core::parser::tree::{NodeId, Tree};

/// Cutoff steps for percentages and for values from 0 to 1.
const PERCENT_STEP: f64 = 5.0;
const FRACTION_STEP: f64 = 0.05;

/// Entries in the node symbol menu, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum SymbolMenuItem {
    Show,
    Source,
    Scheme,
    Value,
    ValueNames,
    Weak,
    Strong,
    Custom,
    Shape,
    Legend,
    Corner,
    Collapse,
    CollapseBelow,
}

pub(super) const SYMBOL_MENU: [SymbolMenuItem; 13] = [
    SymbolMenuItem::Show,
    SymbolMenuItem::Source,
    SymbolMenuItem::Scheme,
    SymbolMenuItem::Value,
    SymbolMenuItem::ValueNames,
    SymbolMenuItem::Weak,
    SymbolMenuItem::Strong,
    SymbolMenuItem::Custom,
    SymbolMenuItem::Shape,
    SymbolMenuItem::Legend,
    SymbolMenuItem::Corner,
    SymbolMenuItem::Collapse,
    SymbolMenuItem::CollapseBelow,
];

/// Short name of where support is read from, for the menu and messages.
pub(super) fn support_source_label(source: &SupportSource) -> String {
    match source {
        SupportSource::Auto => String::from("Auto"),
        SupportSource::Label => String::from("Node label"),
        SupportSource::Annotation(key) => key.clone(),
    }
}

/// Shape of node symbols.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum NodeShape {
    #[default]
    Circle,
    Square,
    Diamond,
    Triangle,
}

impl NodeShape {
    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "square" => Self::Square,
            "diamond" => Self::Diamond,
            "triangle" => Self::Triangle,
            _ => Self::Circle,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Circle => Self::Square,
            Self::Square => Self::Diamond,
            Self::Diamond => Self::Triangle,
            Self::Triangle => Self::Circle,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Diamond => "diamond",
            Self::Triangle => "triangle",
        }
    }

    /// Filled glyph for strong support, open for weak.
    pub(super) fn glyph(self, class: SupportClass) -> char {
        let is_strong = class == SupportClass::Strong;
        match (self, is_strong) {
            (Self::Circle, true) => '●',
            (Self::Circle, false) => '○',
            (Self::Square, true) => '■',
            (Self::Square, false) => '□',
            (Self::Diamond, true) => '◆',
            (Self::Diamond, false) => '◇',
            (Self::Triangle, true) => '▲',
            (Self::Triangle, false) => '△',
        }
    }
}

/// Corner of the canvas holding the legend.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) enum LegendCorner {
    #[default]
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

impl LegendCorner {
    fn next(self) -> Self {
        match self {
            Self::BottomLeft => Self::BottomRight,
            Self::BottomRight => Self::TopRight,
            Self::TopRight => Self::TopLeft,
            Self::TopLeft => Self::BottomLeft,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::BottomLeft => "bottom left",
            Self::BottomRight => "bottom right",
            Self::TopLeft => "top left",
            Self::TopRight => "top right",
        }
    }

    pub(super) fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub(super) fn is_left(self) -> bool {
        matches!(self, Self::BottomLeft | Self::TopLeft)
    }
}

/// Node symbol and legend settings, with the classifier for the tree shown.
pub(super) struct SymbolState {
    pub(super) show: bool,
    pub(super) shape: NodeShape,
    pub(super) show_legend: bool,
    pub(super) legend_corner: LegendCorner,
    classifier: SupportClassifier,
    // Whether any internal node has a support value.
    has_support: bool,
    // Names for the values in labels such as `82.1/99`; empty keeps the
    // guessed ones.
    names: Vec<String>,
    // Value custom cutoffs compare.
    part: usize,
    /// Whether weak branches are collapsed.
    pub(super) collapse: bool,
    // Collapse cutoff, or the weak cutoff until one is set.
    collapse_cutoff: Option<f64>,
}

impl SymbolState {
    /// Symbols hidden, with standard bootstrap cutoffs ready.
    pub(super) fn new(tree: &Tree) -> Self {
        Self {
            show: false,
            shape: NodeShape::default(),
            show_legend: false,
            legend_corner: LegendCorner::default(),
            classifier: SupportClassifier::new(SupportScheme::Bootstrap, tree),
            has_support: has_support(tree),
            names: Vec::new(),
            part: 0,
            collapse: false,
            collapse_cutoff: None,
        }
    }

    /// Reads the support values of a newly shown tree.
    pub(super) fn refresh(&mut self, tree: &Tree) {
        self.set_scheme(self.classifier.scheme, tree);
        self.has_support = has_support(tree);
    }

    pub(super) fn scheme(&self) -> SupportScheme {
        self.classifier.scheme
    }

    pub(super) fn set_scheme(&mut self, scheme: SupportScheme, tree: &Tree) {
        let parts = SupportParts::detect(tree).with_names(&self.names);
        self.classifier = SupportClassifier::with_parts(scheme, parts).with_part(self.part);
    }

    pub(super) fn support_names(&self) -> &[String] {
        &self.names
    }

    /// Names the values in support labels; empty names keep the guess.
    pub(super) fn set_support_names(&mut self, names: Vec<String>, tree: &Tree) {
        self.names = names;
        self.set_scheme(self.scheme(), tree);
    }

    /// Names of the values in the tree's support labels.
    pub(super) fn part_names(&self) -> &[String] {
        self.classifier.parts().names()
    }

    /// Name of the value the symbols use, such as `UFboot`.
    pub(super) fn part_name(&self) -> String {
        self.classifier.part_name()
    }

    /// Compares the next or previous value of the labels, as custom cutoffs
    /// on that value's scale.
    pub(super) fn cycle_part(&mut self, forward: bool, tree: &Tree) {
        let count = self.part_names().len();
        if count < 2 {
            return;
        }
        let current = self.classifier.part();
        let next = if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        let parts = self.classifier.parts();
        let (mut weak, mut strong) = self.cutoffs();
        match (parts.is_fraction(current), parts.is_fraction(next)) {
            (false, true) => (weak, strong) = (weak / 100.0, strong / 100.0),
            (true, false) => (weak, strong) = (weak * 100.0, strong * 100.0),
            _ => (),
        }
        self.part = next;
        if let Ok(scheme) = SupportScheme::custom(weak, strong) {
            self.set_scheme(scheme, tree);
            self.show = true;
        }
    }

    /// Whether symbols are drawn: turned on and the tree has support.
    pub(super) fn is_active(&self) -> bool {
        self.show && self.has_support
    }

    pub(super) fn has_support(&self) -> bool {
        self.has_support
    }

    /// Class of `id` when symbols are drawn.
    pub(super) fn class(&self, tree: &Tree, id: NodeId) -> Option<SupportClass> {
        if !self.is_active() {
            return None;
        }
        self.classifier.classify(tree, id)
    }

    /// Glyph for `id` when symbols are drawn.
    pub(super) fn glyph(&self, tree: &Tree, id: NodeId) -> Option<char> {
        self.class(tree, id).map(|class| self.shape.glyph(class))
    }

    /// Weak and strong cutoffs on the tree's scale.
    pub(super) fn cutoffs(&self) -> (f64, f64) {
        self.classifier.tree_cutoffs()
    }

    /// Next or previous preset, then custom cutoffs when set.
    pub(super) fn cycle_scheme(&mut self, forward: bool, tree: &Tree) {
        let presets = SupportScheme::PRESETS;
        let current = presets.iter().position(|s| *s == self.scheme());
        let len = presets.len();
        let next = match (current, forward) {
            (Some(i), true) => (i + 1) % len,
            (Some(i), false) => (i + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        self.set_scheme(presets[next], tree);
        self.show = true;
    }

    /// Moves the weak or strong cutoff one step, as custom cutoffs. The
    /// other cutoff follows when they would cross.
    pub(super) fn step_cutoff(&mut self, is_strong: bool, forward: bool, tree: &Tree) {
        let step = if self.classifier.is_fraction() {
            FRACTION_STEP
        } else {
            PERCENT_STEP
        };
        let step = if forward { step } else { -step };
        let (mut weak, mut strong) = self.cutoffs();
        // Round to the step, so cutoffs stay tidy after many steps.
        let round = |v: f64| ((v / step.abs()).round() * step.abs() * 1e6).round() / 1e6;
        if is_strong {
            strong = round((strong + step).max(0.0));
            weak = weak.min(strong);
        } else {
            weak = round((weak + step).max(0.0));
            strong = strong.max(weak);
        }
        // Custom cutoffs keep reading the value the preset read.
        self.part = self.classifier.part();
        if let Ok(scheme) = SupportScheme::custom(weak, strong) {
            self.set_scheme(scheme, tree);
            self.show = true;
        }
    }

    /// Custom cutoffs typed as `WEAK,STRONG`, or a preset name.
    pub(super) fn set_text(&mut self, text: &str, tree: &Tree) -> Result<()> {
        let scheme = text.parse::<SupportScheme>()?;
        self.part = self.classifier.part();
        self.set_scheme(scheme, tree);
        self.show = true;
        Ok(())
    }

    /// Branches below this value are collapsed, on the tree's scale.
    pub(super) fn collapse_cutoff(&self) -> f64 {
        self.collapse_cutoff.unwrap_or_else(|| self.cutoffs().0)
    }

    /// Rule for collapsing weak branches on the value the symbols read,
    /// when collapsing is on and the tree has support.
    pub(super) fn collapse_rule(&self) -> Option<CollapseRule> {
        (self.collapse && self.has_support).then(|| {
            CollapseRule::new(self.collapse_cutoff()).with_part_index(self.collapse_part())
        })
    }

    /// Collapse cutoff with the value it reads, such as `70 (UFboot)`.
    pub(super) fn collapse_label(&self) -> String {
        let names = self.part_names();
        let cutoff = self.collapse_cutoff();
        match names.get(self.collapse_part()) {
            Some(name) if names.len() > 1 => format!("{cutoff} ({name})"),
            _ => cutoff.to_string(),
        }
    }

    // Value the collapse compares: the one the symbols read, or UFboot or
    // the first with symbols off.
    fn collapse_part(&self) -> usize {
        if self.show {
            self.classifier.part()
        } else {
            self.classifier.parts().default_part()
        }
    }

    /// Moves the collapse cutoff one step and turns collapsing on.
    pub(super) fn step_collapse(&mut self, forward: bool) {
        let parts = self.classifier.parts();
        let step = if parts.is_fraction(self.collapse_part()) {
            FRACTION_STEP
        } else {
            PERCENT_STEP
        };
        let next = self.collapse_cutoff() + if forward { step } else { -step };
        let rounded = ((next.max(0.0) / step).round() * step * 1e6).round() / 1e6;
        self.collapse_cutoff = Some(rounded);
        self.collapse = true;
    }

    /// Collapse cutoff typed as a number, which turns collapsing on.
    pub(super) fn set_collapse_text(&mut self, text: &str) -> Result<()> {
        let cutoff = text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0);
        let Some(cutoff) = cutoff else {
            bail!("Invalid collapse cutoff: {text}");
        };
        self.collapse_cutoff = Some(cutoff);
        self.collapse = true;
        Ok(())
    }

    /// Collapses branches below `cutoff`.
    pub(super) fn set_collapse_cutoff(&mut self, cutoff: f64) {
        self.collapse_cutoff = Some(cutoff);
        self.collapse = true;
    }

    pub(super) fn cycle_shape(&mut self) {
        self.shape = self.shape.next();
    }

    pub(super) fn cycle_corner(&mut self) {
        self.legend_corner = self.legend_corner.next();
    }
}

fn has_support(tree: &Tree) -> bool {
    tree.preorder().any(|id| !node_support(tree, id).is_empty())
}

#[cfg(test)]
mod test {
    use super::*;

    use segul_core::parser::tree::parse_tree_str;

    #[test]
    fn test_symbols() {
        let tree = parse_tree_str("((A,B)98,(C,D)60,(E,F)20);").unwrap();
        let mut state = SymbolState::new(&tree);
        let ab = tree.parent(tree.leaves().next().unwrap()).unwrap();
        assert_eq!(state.glyph(&tree, ab), None);
        state.show = true;
        assert_eq!(state.glyph(&tree, ab), Some('●'));
        state.cycle_shape();
        assert_eq!(state.glyph(&tree, ab), Some('■'));

        state.cycle_scheme(true, &tree);
        assert_eq!(state.scheme(), SupportScheme::UfBoot);
        state.cycle_scheme(false, &tree);
        state.cycle_scheme(false, &tree);
        assert_eq!(state.scheme(), SupportScheme::AlrtUfBoot);

        state.set_scheme(SupportScheme::Bootstrap, &tree);
        state.step_cutoff(true, false, &tree);
        assert_eq!(state.cutoffs(), (50.0, 65.0));
        state.step_cutoff(false, true, &tree);
        state.step_cutoff(false, true, &tree);
        state.step_cutoff(false, true, &tree);
        state.step_cutoff(false, true, &tree);
        // Strong follows weak up.
        assert_eq!(state.cutoffs(), (70.0, 70.0));

        assert!(state.set_text("40,80", &tree).is_ok());
        assert_eq!(state.cutoffs(), (40.0, 80.0));
        assert!(state.set_text("80,40", &tree).is_err());
        assert_eq!(state.cutoffs(), (40.0, 80.0));
    }

    #[test]
    fn test_no_support() {
        let tree = parse_tree_str("((A,B),C);").unwrap();
        let mut state = SymbolState::new(&tree);
        state.show = true;
        assert!(!state.is_active());
    }

    #[test]
    fn test_fraction_steps() {
        let tree = parse_tree_str("((A,B)0.98,(C,D)0.6,E);").unwrap();
        let mut state = SymbolState::new(&tree);
        state.step_cutoff(true, true, &tree);
        assert_eq!(state.cutoffs(), (0.5, 0.75));
    }

    #[test]
    fn test_parts() {
        let tree = parse_tree_str("((A,B)90/0.99/99,(C,D)70/0.6/96,(E,F)85/0.3/80);").unwrap();
        let mut state = SymbolState::new(&tree);
        state.show = true;
        assert_eq!(state.part_names(), ["SH-aLRT", "aBayes", "UFboot"]);
        state.set_scheme(SupportScheme::UfBoot, &tree);
        assert_eq!(state.part_name(), "UFboot");
        // Custom cutoffs keep the value the preset read.
        state.step_cutoff(true, false, &tree);
        assert_eq!(state.part_name(), "UFboot");
        assert_eq!(state.cutoffs(), (70.0, 90.0));
        // Cycling back from UFboot moves to aBayes, on its 0 to 1 scale.
        state.cycle_part(false, &tree);
        assert_eq!(state.part_name(), "aBayes");
        assert_eq!(state.cutoffs(), (0.7, 0.9));
        state.cycle_part(true, &tree);
        assert_eq!(state.part_name(), "UFboot");

        state.set_support_names(vec![String::from("alrt")], &tree);
        assert_eq!(state.part_names()[0], "alrt");
        // SH-aLRT with UFboot needs the SH-aLRT name, so it reads UFboot.
        state.set_scheme(SupportScheme::AlrtUfBoot, &tree);
        assert_eq!(state.part_name(), "UFboot");
    }

    #[test]
    fn test_collapse() {
        let tree = parse_tree_str("((A,B)90/99,(C,D)70/96,(E,F)85/80);").unwrap();
        let mut state = SymbolState::new(&tree);
        assert_eq!(state.collapse_rule(), None);
        state.set_collapse_cutoff(95.0);
        // UFboot with symbols off.
        assert_eq!(state.collapse_label(), "95 (UFboot)");
        state.step_collapse(false);
        assert_eq!(state.collapse_cutoff(), 90.0);
        assert_eq!(
            state.collapse_rule(),
            Some(CollapseRule::new(90.0).with_part_index(1))
        );
        // The value the symbols read once they show.
        state.show = true;
        state.set_scheme(
            SupportScheme::Custom {
                weak: 50.0,
                strong: 80.0,
            },
            &tree,
        );
        assert_eq!(state.collapse_label(), "90 (SH-aLRT)");
        assert!(state.set_collapse_text("x").is_err());
        assert!(state.set_collapse_text("75").is_ok());
        assert_eq!(state.collapse_cutoff(), 75.0);

        let plain = parse_tree_str("((A,B),C);").unwrap();
        let mut state = SymbolState::new(&plain);
        state.collapse = true;
        assert_eq!(state.collapse_rule(), None);
    }
}
