//! Layers drawn over the tree: values as labels, one value as branch
//! colors, and one interval, such as a 95% HPD, as node bars. New layers
//! only need a `TreeLayer` from `segul-core` and a slot here; drawing does
//! not change.

use segul_core::core::tree::view::{
    AnnotationLayer, BranchLengthLayer, LayerValue, TreeLayer, annotation_keys, support_layers,
    tip_values_vary,
};
use segul_core::parser::tree::{NodeId, Tree};

/// A layer and whether its labels are shown.
pub(super) struct LayerSlot {
    pub(super) layer: Box<dyn TreeLayer>,
    pub(super) visible: bool,
    // Whether tips differ in this layer; values the same on every tip are
    // left off tip labels.
    varies_on_tips: bool,
    // Whether any node has an interval, so the layer can draw node bars.
    has_ranges: bool,
}

impl LayerSlot {
    fn new(layer: Box<dyn TreeLayer>, visible: bool, tree: &Tree) -> Self {
        let varies_on_tips = tip_values_vary(layer.as_ref(), tree);
        let has_ranges = tree
            .preorder()
            .any(|id| matches!(layer.value(tree, id), Some(LayerValue::Range(..))));
        Self {
            layer,
            visible,
            varies_on_tips,
            has_ranges,
        }
    }
}

/// Layers in drawing order, plus the one coloring the branches.
pub(super) struct Layers {
    pub(super) slots: Vec<LayerSlot>,
    /// Slot coloring the branches, with its smallest and largest value.
    color: Option<(usize, f64, f64)>,
    /// Slot drawn as node bars.
    bar: Option<usize>,
}

impl Layers {
    /// Support, one slot per value in labels such as IQ-TREE `82.1/99`
    /// (named by `support_names` or guessed), branch lengths, then every
    /// annotation key in `tree`. Visibility and branch colors carry over
    /// from `previous` by name.
    pub(super) fn for_tree(
        tree: &Tree,
        previous: Option<&Layers>,
        support_names: &[String],
    ) -> Self {
        let names = (!support_names.is_empty()).then_some(support_names);
        let mut slots: Vec<LayerSlot> = support_layers(tree, names)
            .into_iter()
            .map(|layer| LayerSlot::new(layer, true, tree))
            .collect();
        slots.push(LayerSlot::new(Box::new(BranchLengthLayer), false, tree));
        for key in annotation_keys(tree) {
            slots.push(LayerSlot::new(
                Box::new(AnnotationLayer::new(&key)),
                false,
                tree,
            ));
        }
        let mut layers = Self {
            slots,
            color: None,
            bar: None,
        };
        // Node age intervals show as bars from the start, as in FigTree.
        layers.bar = previous
            .and_then(|p| p.bar_name())
            .and_then(|name| layers.find(name))
            .or_else(|| layers.find("height_95%_HPD"))
            .or_else(|| {
                layers
                    .slots
                    .iter()
                    .position(|s| s.layer.name().starts_with("height"))
            })
            .filter(|&i| layers.slots[i].has_ranges);
        if let Some(previous) = previous {
            for slot in &mut layers.slots {
                if let Some(old) = previous.find(slot.layer.name()) {
                    slot.visible = previous.slots[old].visible;
                }
            }
            if let Some(name) = previous.color_name() {
                let index = layers.find(name);
                layers.set_color(tree, index);
            }
        }
        layers
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.layer.name() == name)
    }

    /// Show or hide slot `index`.
    pub(super) fn toggle(&mut self, index: usize) -> bool {
        match self.slots.get_mut(index) {
            Some(slot) => {
                slot.visible = !slot.visible;
                true
            }
            None => false,
        }
    }

    /// Name of the layer coloring the branches.
    pub(super) fn color_name(&self) -> Option<&str> {
        self.color.map(|(i, _, _)| self.slots[i].layer.name())
    }

    /// Layer coloring the branches, with its smallest and largest value.
    pub(super) fn color_range(&self) -> Option<(&str, f64, f64)> {
        self.color
            .map(|(i, lo, hi)| (self.slots[i].layer.name(), lo, hi))
    }

    /// Color branches by the next layer with numbers, then by none.
    pub(super) fn cycle_color(&mut self, tree: &Tree) {
        let start = self.color.map_or(0, |(i, _, _)| i + 1);
        for index in start..self.slots.len() {
            if self.set_color(tree, Some(index)) {
                return;
            }
        }
        self.color = None;
    }

    // Colors by slot `index` when any node has a number for it. Scans the
    // tree once for the value range.
    fn set_color(&mut self, tree: &Tree, index: Option<usize>) -> bool {
        self.color = None;
        let Some(index) = index else {
            return false;
        };
        let layer = &self.slots[index].layer;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for id in tree.preorder() {
            if let Some(LayerValue::Number(v)) = layer.value(tree, id) {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if lo > hi {
            return false;
        }
        self.color = Some((index, lo, hi));
        true
    }

    /// Name of the layer drawn as node bars.
    pub(super) fn bar_name(&self) -> Option<&str> {
        self.bar.map(|i| self.slots[i].layer.name())
    }

    /// Layer drawn as node bars.
    pub(super) fn bar_layer(&self) -> Option<&dyn TreeLayer> {
        self.bar.map(|i| self.slots[i].layer.as_ref())
    }

    /// Draw the next layer with intervals as node bars, then none.
    pub(super) fn cycle_bar(&mut self) {
        let start = self.bar.map_or(0, |i| i + 1);
        self.bar = (start..self.slots.len()).find(|&i| self.slots[i].has_ranges);
    }

    /// Bar layer name and interval of `id`.
    pub(super) fn bar_at(&self, tree: &Tree, id: NodeId) -> Option<(&str, (f64, f64))> {
        let layer = &self.slots[self.bar?].layer;
        match layer.value(tree, id)? {
            LayerValue::Range(lo, hi) => Some((layer.name(), (lo, hi))),
            _ => None,
        }
    }

    /// Visible values for `id`, joined by slashes, with `decimals` digits
    /// or picked ones. Tips leave out values that are the same on every tip.
    pub(super) fn labels(
        &self,
        tree: &Tree,
        id: NodeId,
        decimals: Option<usize>,
    ) -> Option<String> {
        let is_tip = tree.is_leaf(id);
        let values: Vec<String> = self
            .slots
            .iter()
            .filter(|s| s.visible && (!is_tip || s.varies_on_tips))
            .filter_map(|s| s.layer.value(tree, id))
            .map(|v| v.format(decimals))
            .collect();
        (!values.is_empty()).then(|| values.join("/"))
    }

    /// Every layer value for `id`, as `name value` pairs.
    pub(super) fn describe(&self, tree: &Tree, id: NodeId, decimals: Option<usize>) -> Vec<String> {
        self.slots
            .iter()
            .filter_map(|s| {
                s.layer
                    .value(tree, id)
                    .map(|v| format!("{} {}", s.layer.name(), v.format(decimals)))
            })
            .collect()
    }

    /// Branch color position of `id`, from 0 to 1.
    pub(super) fn color_at(&self, tree: &Tree, id: NodeId) -> Option<f64> {
        let (index, lo, hi) = self.color?;
        match self.slots[index].layer.value(tree, id)? {
            LayerValue::Number(v) if hi > lo => Some((v - lo) / (hi - lo)),
            LayerValue::Number(_) => Some(1.0),
            LayerValue::Range(..) | LayerValue::Text(_) => None,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use segul_core::parser::tree::parse_tree_str;

    #[test]
    fn test_layers() {
        let tree = parse_tree_str("((A[&rate=1]:1,B[&rate=3]:2)90:1,C:3);").unwrap();
        let mut layers = Layers::for_tree(&tree, None, &[]);
        let names: Vec<&str> = layers.slots.iter().map(|s| s.layer.name()).collect();
        assert_eq!(names, ["Support", "Lengths", "rate"]);

        let a = tree.leaves().next().unwrap();
        let clade = tree.parent(a).unwrap();
        assert_eq!(layers.labels(&tree, clade, None).as_deref(), Some("90"));
        assert_eq!(layers.labels(&tree, a, None), None);
        layers.toggle(1);
        assert_eq!(layers.labels(&tree, clade, None).as_deref(), Some("90/1"));
        assert_eq!(
            layers.labels(&tree, clade, Some(2)).as_deref(),
            Some("90.00/1.00")
        );
        assert!(!layers.toggle(9));

        layers.cycle_color(&tree);
        assert_eq!(layers.color_name(), Some("Support"));
        assert_eq!(layers.color_range(), Some(("Support", 90.0, 90.0)));
        assert_eq!(layers.color_at(&tree, clade), Some(1.0));
        layers.cycle_color(&tree);
        layers.cycle_color(&tree);
        assert_eq!(layers.color_name(), Some("rate"));
        assert_eq!(layers.color_at(&tree, a), Some(0.0));
        layers.cycle_color(&tree);
        assert_eq!(layers.color_name(), None);

        layers.cycle_color(&tree);
        let next = Layers::for_tree(&tree, Some(&layers), &[]);
        assert!(next.slots[1].visible);
        assert_eq!(next.color_name(), Some("Support"));
    }

    #[test]
    fn test_tip_values_and_bars() {
        let tree = parse_tree_str(
            "((A[&height=0]:1,B[&height=0]:1)[&height=1,height_95%_HPD={0.8,1.2}]:1,\
             C[&height=0]:2)[&height=2,height_95%_HPD={1.5,2.5}];",
        )
        .unwrap();
        let mut layers = Layers::for_tree(&tree, None, &[]);
        let height = layers.find("height").unwrap();
        layers.toggle(height);
        let a = tree.leaves().next().unwrap();
        let clade = tree.parent(a).unwrap();
        // Every tip is at height 0, so tips show no height.
        assert_eq!(layers.labels(&tree, a, None), None);
        assert_eq!(layers.labels(&tree, clade, None).as_deref(), Some("1"));

        assert_eq!(layers.bar_name(), Some("height_95%_HPD"));
        assert_eq!(
            layers.bar_at(&tree, clade),
            Some(("height_95%_HPD", (0.8, 1.2)))
        );
        assert_eq!(layers.bar_at(&tree, a), None);
        layers.cycle_bar();
        assert_eq!(layers.bar_name(), None);
        layers.cycle_bar();
        assert_eq!(layers.bar_name(), Some("height_95%_HPD"));
    }

    #[test]
    fn test_support_parts() {
        let tree = parse_tree_str("((A:1,B:1)82.1/0.97/99:1,(C:1,D:1)70/0.5/80:1,E:2);").unwrap();
        let layers = Layers::for_tree(&tree, None, &[]);
        let names: Vec<&str> = layers.slots.iter().map(|s| s.layer.name()).collect();
        assert_eq!(names, ["SH-aLRT", "aBayes", "UFboot", "Lengths"]);
        let a = tree.leaves().next().unwrap();
        let clade = tree.parent(a).unwrap();
        // Every value shows, as in the file.
        assert_eq!(
            layers.labels(&tree, clade, None).as_deref(),
            Some("82.1/0.97/99")
        );

        let names = [String::from("alrt"), String::from("abayes")];
        let layers = Layers::for_tree(&tree, None, &names);
        assert_eq!(layers.slots[0].layer.name(), "alrt");
        assert_eq!(layers.slots[2].layer.name(), "UFboot");
    }
}
