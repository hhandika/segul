//! Values shown on the nodes and branches of a tree, such as support.

use ahash::AHashSet;

use crate::core::tree::support::{SupportParts, node_support_parts};
use crate::parser::tree::{AnnotationValue, NodeId, SupportSource, Tree, split_entries};

/// A value a layer shows for a node.
#[derive(Debug, Clone, PartialEq)]
pub enum LayerValue {
    Number(f64),
    /// An interval, such as a 95% HPD, from low to high.
    Range(f64, f64),
    Text(String),
}

impl LayerValue {
    /// The value with exactly `decimals` digits after the point, or, with
    /// `None`, whole numbers without decimals and others with up to four.
    pub fn format(&self, decimals: Option<usize>) -> String {
        match self {
            Self::Number(v) => format_number(*v, decimals),
            Self::Range(lo, hi) => format!(
                "{{{},{}}}",
                format_number(*lo, decimals),
                format_number(*hi, decimals)
            ),
            Self::Text(s) => s.clone(),
        }
    }
}

impl std::fmt::Display for LayerValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format(None))
    }
}

pub(super) fn format_number(v: f64, decimals: Option<usize>) -> String {
    if let Some(decimals) = decimals {
        return format!("{v:.decimals$}");
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let text = format!("{v:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Per-node values drawn over the tree, such as support or annotations.
///
/// Implement this to add a new layer; viewers decide how to draw the values
/// (as labels or branch colors).
pub trait TreeLayer: Send + Sync {
    /// Short name shown in the viewer.
    fn name(&self) -> &str;

    /// Value for `id`, if it has one.
    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue>;
}

/// Branch support from labels or annotations.
pub struct SupportLayer;

impl TreeLayer for SupportLayer {
    fn name(&self) -> &str {
        "Support"
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        if tree.is_leaf(id) {
            return None;
        }
        tree.support_value(id).map(LayerValue::Number)
    }
}

/// One value of support labels with several, such as UFboot in IQ-TREE
/// `82.1/99`.
pub struct SupportPartLayer {
    index: usize,
    name: String,
}

impl SupportPartLayer {
    pub fn new(index: usize, name: &str) -> Self {
        Self {
            index,
            name: name.to_string(),
        }
    }
}

impl TreeLayer for SupportPartLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        node_support_parts(tree, id)
            .get(self.index)
            .copied()
            .flatten()
            .map(LayerValue::Number)
    }
}

/// Support layers of `tree`: one [`SupportLayer`], or one
/// [`SupportPartLayer`] per value when labels hold several, named from
/// [`SupportParts`] or `names`.
pub fn support_layers(tree: &Tree, names: Option<&[String]>) -> Vec<Box<dyn TreeLayer>> {
    let mut parts = SupportParts::detect(tree);
    if parts.len() < 2 {
        return vec![Box::new(SupportLayer)];
    }
    if let Some(names) = names {
        parts = parts.with_names(names);
    }
    parts
        .names()
        .iter()
        .enumerate()
        .map(|(i, name)| Box::new(SupportPartLayer::new(i, name)) as Box<dyn TreeLayer>)
        .collect()
}

/// Length of the branch leading to each node.
pub struct BranchLengthLayer;

impl TreeLayer for BranchLengthLayer {
    fn name(&self) -> &str {
        "Lengths"
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        if tree.is_root(id) {
            return None;
        }
        tree.branch_length(id).map(LayerValue::Number)
    }
}

/// One key from BEAST, FigTree, MrBayes, or NHX annotations.
pub struct AnnotationLayer {
    key: String,
}

impl AnnotationLayer {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_string(),
        }
    }
}

impl TreeLayer for AnnotationLayer {
    fn name(&self) -> &str {
        &self.key
    }

    fn value(&self, tree: &Tree, id: NodeId) -> Option<LayerValue> {
        tree.node_annotations(id)
            .iter()
            .chain(tree.branch_annotations(id))
            .flat_map(|a| split_entries(&a.entries))
            .find(|(k, _)| *k == self.key)
            .map(|(_, v)| match &v {
                AnnotationValue::Float(x) => LayerValue::Number(*x),
                AnnotationValue::Int(x) => LayerValue::Number(*x as f64),
                AnnotationValue::Str(s) => s
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map_or_else(|| LayerValue::Text(s.clone()), LayerValue::Number),
                AnnotationValue::Array(items) => match items.as_slice() {
                    [lo, hi] => match (number(lo), number(hi)) {
                        (Some(lo), Some(hi)) => LayerValue::Range(lo, hi),
                        _ => LayerValue::Text(v.to_string()),
                    },
                    _ => LayerValue::Text(v.to_string()),
                },
                other => LayerValue::Text(other.to_string()),
            })
    }
}

// A finite number from an annotation value.
pub(super) fn number(value: &AnnotationValue) -> Option<f64> {
    match value {
        AnnotationValue::Float(x) => Some(*x),
        AnnotationValue::Int(x) => Some(*x as f64),
        AnnotationValue::Str(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}

/// Whether tips of `tree` differ in `layer`. Values that are the same on
/// every tip, such as height 0 in trees without tip dates, say nothing
/// about a tip, so viewers leave them off tip labels.
pub fn tip_values_vary(layer: &dyn TreeLayer, tree: &Tree) -> bool {
    let mut values = tree.leaves().map(|id| layer.value(tree, id));
    let Some(first) = values.next() else {
        return false;
    };
    values.any(|value| value != first)
}

/// Annotation keys used anywhere in `tree`, in the order first seen.
pub fn annotation_keys(tree: &Tree) -> Vec<String> {
    let mut seen = AHashSet::new();
    let mut keys = Vec::new();
    for id in tree.preorder() {
        let annotations = tree.node_annotations(id).iter();
        for annotation in annotations.chain(tree.branch_annotations(id)) {
            for (key, _) in split_entries(&annotation.entries) {
                if seen.insert(key.clone()) {
                    keys.push(key);
                }
            }
        }
    }
    // Keys joined by `/` whose parts are keys of their own repeat them.
    let combined: Vec<String> = keys
        .iter()
        .filter(|key| key.contains('/') && key.split('/').all(|part| seen.contains(part.trim())))
        .cloned()
        .collect();
    keys.retain(|key| !combined.contains(key));
    // IQ-TREE `label` holds the support the Support value already shows.
    if label_gives_support(tree) {
        keys.retain(|key| !key.eq_ignore_ascii_case("label"));
    }
    keys
}

// Whether support comes from a numeric `label` annotation, as in IQ-TREE
// concordance trees.
pub(super) fn label_gives_support(tree: &Tree) -> bool {
    let reads_label = match tree.support_source() {
        SupportSource::Auto => true,
        SupportSource::Label => false,
        SupportSource::Annotation(key) => key.eq_ignore_ascii_case("label"),
    };
    reads_label
        && tree
            .preorder()
            .filter(|&id| !tree.is_leaf(id))
            .any(|id| tree.annotation_number(id, "label").is_some())
}
