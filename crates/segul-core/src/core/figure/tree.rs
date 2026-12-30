//! Trees as figure panels: how a tree is set up from its settings, what it
//! draws, and how it looks.
//!
//! [`FigureTree`] opens a tree as recorded. [`TreeScenery`] borrows the same
//! state from any viewer, so a viewer and a figure draw the same scene.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use segul_plot::color::{Colormap, Rgb, Theme};
use segul_plot::spec::LegendPosition;

use super::settings::{
    FigureLegend, FigureRows, FigureScale, FigureTimescale, PanelOverrides, SupportSymbols,
    TipGroups, TreeFigureSettings, TreeSourceSettings,
};
use crate::core::tree::figure::{
    LabelSpan, SceneBar, SceneBranch, SceneConnector, SceneNodeLabel, SceneSymbol, SceneTip,
    TreeFigureShape, TreeFigureStyle, TreeLegend, TreeLegendCorner, TreeLegendNames, TreeScene,
    TreeTimescale,
};
use crate::core::tree::recipe::CladeMark;
use crate::core::tree::support::{
    SupportClass, SupportClassifier, SupportParts, SupportScheme, SupportSource,
};
use crate::core::tree::tip_group::TipGroupRule;
use crate::core::tree::tip_label::{TipFormat, TipSpan};
use crate::core::tree::view::{
    AnnotationLayer, BranchLengthLayer, LayerValue, Segment, TreeLayer, TreeScale, TreeView,
    annotation_keys, support_layers, tip_values_vary,
};
use crate::parser::tree::{NodeId, ParseOptions, Tree, TreeFmt, TreeReader};
use crate::timescale::Rank;
use crate::timescale::band::{AgeScale, Band, RankSelection};

/// Logical pixels to points.
pub const PX_TO_PT: f64 = 0.75;

/// Values of one node a figure draws.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeMark {
    /// Values of the shown layers, joined by slashes.
    pub text: Option<String>,
    /// Branch color position from 0 to 1.
    pub color: Option<f64>,
    /// Node bar span across, in scale units.
    pub bar: Option<(f64, f64)>,
    pub support: Option<SupportClass>,
}

/// Grouped tips still under a label, and the rule that finds their shared
/// text.
#[derive(Debug, Clone)]
pub struct GroupedTips {
    rule: TipGroupRule,
    // Names of the tips as shown.
    names: HashSet<String>,
    hide: bool,
}

impl GroupedTips {
    /// The tips of `groups` a label of `marks` covers. None when the rule
    /// is invalid.
    pub fn new(
        groups: &TipGroups,
        marks: &[CladeMark],
        view: &TreeView,
        tip_names: &HashMap<String, String>,
    ) -> Option<Self> {
        let rule = TipGroupRule::new(groups.words as usize, Some(&groups.pattern)).ok()?;
        let grouped: HashSet<&str> = groups.tips.iter().map(String::as_str).collect();
        let labeled: HashSet<&str> = marks
            .iter()
            .filter(|m| m.is_label())
            .flat_map(|m| m.tips.iter().map(String::as_str))
            .filter(|t| grouped.contains(t))
            .collect();
        let tree = view.tree();
        let names = tree
            .leaves()
            .filter(|&id| tree.label(id).is_some_and(|l| labeled.contains(l)))
            .filter_map(|id| shown_label(view, tip_names, id).map(str::to_string))
            .collect();
        Some(Self {
            rule,
            names,
            hide: groups.hide,
        })
    }

    /// Whether no tip is grouped.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// A tree set up as its settings recorded.
pub struct FigureTree {
    view: TreeView,
    layers: Vec<Box<dyn TreeLayer>>,
    tip_varies: Vec<bool>,
    tip_format: TipFormat,
    symbols: Option<SupportClassifier>,
    tip_names: HashMap<String, String>,
    marks: Vec<CladeMark>,
    groups: Option<GroupedTips>,
}

impl FigureTree {
    /// Opens the tree at `path` and sets it up as `settings` recorded.
    pub fn open(path: &Path, settings: &TreeSourceSettings) -> Result<Self> {
        let tree = read_tree(path, settings.tree_index)?;
        let mut layers = tree_layers(&tree, None).0;
        let mut view = TreeView::new(tree);
        // Folding a clade moves nothing else in the tree.
        view.set_keeps_folded_rows(true);
        let names = settings.support_names.as_slice();
        if !names.is_empty() {
            rename_support_layers(&mut layers, view.source_tree(), names);
        }
        if let Some(source) = &settings.view.support_source {
            view.set_support_source(source.parse::<SupportSource>().unwrap_or_default())?;
            layers = tree_layers(view.tree(), (!names.is_empty()).then_some(names)).0;
        }
        if let Some(symbols) = &settings.symbols {
            symbols.scheme()?;
        }
        settings.view.apply(&mut view)?;
        let symbols = settings
            .symbols
            .and_then(|symbols| symbol_classifier(&view, names, &symbols));
        let tip_format = match &settings.tip_format {
            Some(format) => format.format()?,
            None => TipFormat::default(),
        };
        let tip_names = settings.tip_names.clone().into_iter().collect();
        let groups = settings
            .tip_groups
            .as_ref()
            .and_then(|g| GroupedTips::new(g, &settings.marks, &view, &tip_names));
        let tip_varies = tip_varies(&layers, view.tree());
        // A clade drawn alone shows inside folded ones; its own folds stay.
        if let Some(tips) = &settings.clade {
            let id = find_clade(&view, tips)?;
            view.reveal(id);
        }
        Ok(Self {
            view,
            layers,
            tip_varies,
            tip_format,
            symbols,
            tip_names,
            marks: settings.marks.clone(),
            groups,
        })
    }

    pub fn view(&self) -> &TreeView {
        &self.view
    }

    /// What the tree draws, borrowed.
    pub fn scenery(&self) -> TreeScenery<'_> {
        TreeScenery {
            view: &self.view,
            layers: &self.layers,
            tip_varies: &self.tip_varies,
            tip_format: &self.tip_format,
            symbols: self.symbols.as_ref(),
            tip_names: &self.tip_names,
            marks: &self.marks,
            groups: self.groups.as_ref(),
        }
    }

    /// The scene of the whole tree, or of the clade `settings` names.
    pub fn scene(&self, settings: &TreeSourceSettings) -> Result<TreeScene> {
        let scenery = self.scenery();
        Ok(match &settings.clade {
            Some(tips) => scenery.clade_scene(&settings.rows, find_clade(&self.view, tips)?),
            None => scenery.scene(&settings.rows),
        })
    }
}

/// Everything a figure draws of a laid out tree.
#[derive(Clone, Copy)]
pub struct TreeScenery<'a> {
    pub view: &'a TreeView,
    pub layers: &'a [Box<dyn TreeLayer>],
    /// Per layer, whether tips differ; others are left off tips.
    pub tip_varies: &'a [bool],
    pub tip_format: &'a TipFormat,
    /// Support cutoffs when symbols are on.
    pub symbols: Option<&'a SupportClassifier>,
    /// Tip names edited by hand, keyed by the name in the file.
    pub tip_names: &'a HashMap<String, String>,
    /// Highlighted and labeled clades.
    pub marks: &'a [CladeMark],
    pub groups: Option<&'a GroupedTips>,
}

impl<'a> TreeScenery<'a> {
    /// The scene of the whole tree.
    pub fn scene(&self, rows: &FigureRows) -> TreeScene {
        self.scene_of(rows, None)
    }

    /// The scene of the clade of `top` alone, moved to the first row and to
    /// where the root of a tree sits. A folded clade keeps the branch above
    /// it, as nothing else gives the figure a width.
    pub fn clade_scene(&self, rows: &FigureRows, top: NodeId) -> TreeScene {
        let view = self.view;
        let scale = rows.scale.into();
        let mut scene = self.scene_of(rows, Some(top));
        let x_top = view.x(top, scale);
        let is_folded = view.is_folded(top);
        let dx = match view.tree().parent(top) {
            Some(parent) if is_folded => view.x(parent, scale),
            _ => x_top,
        };
        let dy = view.row_span(top).map_or(0, |(first, _)| first) as f64;
        let y_top = view.y(top);
        // The branch above the clade belongs to the rest of the tree.
        let is_stem = |b: &SceneBranch| !is_folded && Some(b.y) == y_top && b.to == x_top;
        let move_branch = |b: &mut SceneBranch| {
            if is_stem(b) {
                b.from = b.to;
            }
            b.y -= dy;
            b.from -= dx;
            b.to -= dx;
        };
        let move_connector = |c: &mut SceneConnector| {
            c.x -= dx;
            c.top_y -= dy;
            c.bottom_y -= dy;
        };
        scene.branches.iter_mut().for_each(move_branch);
        scene.connectors.iter_mut().for_each(move_connector);
        for highlight in &mut scene.highlights {
            highlight.branches.iter_mut().for_each(move_branch);
            highlight.connectors.iter_mut().for_each(move_connector);
        }
        for tip in &mut scene.tips {
            tip.x -= dx;
            tip.y -= dy;
            if let Some((top, bottom)) = &mut tip.fold_span {
                *top -= dy;
                *bottom -= dy;
            }
        }
        for label in &mut scene.node_labels {
            label.x -= dx;
            label.y -= dy;
        }
        for symbol in &mut scene.symbols {
            symbol.x -= dx;
            symbol.y -= dy;
        }
        for bar in &mut scene.bars {
            bar.from -= dx;
            bar.to -= dx;
            bar.y -= dy;
        }
        for clade in &mut scene.clade_boxes {
            clade.x -= dx;
            clade.tips_x -= dx;
            clade.top_y -= dy;
            clade.bottom_y -= dy;
        }
        for bar in &mut scene.clade_bars {
            bar.top_y -= dy;
            bar.bottom_y -= dy;
        }
        scene.row_count = view.tips_below(top);
        let row_count = scene.row_count;
        for item in &mut scene.silhouettes {
            item.move_to_clade(dx, dy, row_count);
        }
        scene.age_top = scene.age_top.map(|age| age - dx);
        let reach = scene
            .branches
            .iter()
            .map(|b| b.to)
            .chain(scene.bars.iter().flat_map(|b| [b.from, b.to]));
        scene.x_range = reach.fold((0.0f64, 0.0f64), |(lo, hi), x| (lo.min(x), hi.max(x)));
        if scene.x_range.0 == scene.x_range.1 {
            scene.x_range = view.x_range(scale);
        }
        scene
    }

    /// Values of `id` that `rows` shows, or none without any.
    pub fn node_mark(&self, id: NodeId, rows: &FigureRows) -> Option<NodeMark> {
        let tree = self.view.tree();
        let is_tip = tree.is_leaf(id);
        let decimals = rows.decimals.map(|d| d as usize);
        let layer = |i: u32| self.layers.get(i as usize);
        let values: Vec<String> = rows
            .layers
            .iter()
            // Values the same on every tip say nothing about a tip.
            .filter(|&&i| !is_tip || self.tip_varies.get(i as usize).copied().unwrap_or(true))
            .filter_map(|&i| layer(i))
            .filter_map(|l| l.value(tree, id))
            .map(|v| v.format(decimals))
            .collect();
        let color = rows
            .color
            .as_ref()
            .and_then(|c| match layer(c.layer)?.value(tree, id)? {
                LayerValue::Number(v) if c.max > c.min => Some((v - c.min) / (c.max - c.min)),
                LayerValue::Number(_) => Some(1.0),
                LayerValue::Range(..) | LayerValue::Text(_) => None,
            });
        let bar = rows
            .bar_layer
            .and_then(layer)
            .and_then(|layer| match layer.value(tree, id)? {
                LayerValue::Range(lo, hi) => {
                    self.view
                        .interval_x(id, layer.name(), (lo, hi), rows.scale.into())
                }
                _ => None,
            });
        let mark = NodeMark {
            text: (!values.is_empty()).then(|| values.join("/")),
            color,
            bar,
            support: self.support_class(id),
        };
        (mark != NodeMark::default()).then_some(mark)
    }

    /// Support class of `id` when symbols are on.
    pub fn support_class(&self, id: NodeId) -> Option<SupportClass> {
        self.symbols?.classify(self.view.tree(), id)
    }

    /// Label of `id` as shown: a tip's edited name, or the file's label.
    pub fn shown_label(&self, id: NodeId) -> Option<&'a str> {
        shown_label(self.view, self.tip_names, id)
    }

    /// Tip `label` as shown in runs: without its shared text when it is
    /// grouped and the text is hidden.
    pub fn shown_spans(&self, label: &str) -> Vec<TipSpan> {
        let spans = self.tip_format.spans(label);
        let Some(groups) = self.groups.filter(|g| g.hide && g.names.contains(label)) else {
            return spans;
        };
        match groups.rule.rest_start(&self.tip_format.display(label)) {
            Some(start) => trim_spans(spans, start),
            None => spans,
        }
    }

    // Everything drawn, of the whole tree or within the clade of `top`, at
    // its place in the tree.
    fn scene_of(&self, rows: &FigureRows, top: Option<NodeId>) -> TreeScene {
        let within: Option<HashSet<NodeId>> =
            top.map(|top| clade_nodes(self.view.tree(), top).into_iter().collect());
        let is_within = |id: NodeId| within.as_ref().is_none_or(|nodes| nodes.contains(&id));
        let view = self.view;
        let tree = view.tree();
        let scale: TreeScale = rows.scale.into();
        let is_heights = rows.scale == FigureScale::Heights;
        let mut scene = TreeScene {
            row_count: view.row_count(),
            x_range: view.x_range(scale),
            age_top: (is_heights && view.has_heights()).then(|| view.age_at(0.0)),
            ..TreeScene::default()
        };
        for segment in view.segments(0, view.row_count(), scale) {
            match segment {
                Segment::Branch {
                    node, y, from, to, ..
                } if is_within(node) => {
                    let mark = self.node_mark(node, rows);
                    scene.branches.push(SceneBranch {
                        y,
                        from,
                        to,
                        color: mark.as_ref().and_then(|m| m.color),
                    });
                    if let Some(mark) = mark {
                        add_mark(&mut scene, mark, (to, y), tree.is_leaf(node));
                    }
                }
                Segment::Connector {
                    node,
                    x,
                    top_y,
                    bottom_y,
                    ..
                } if is_within(node) => {
                    scene.connectors.push(SceneConnector { x, top_y, bottom_y })
                }
                Segment::Branch { .. } | Segment::Connector { .. } => {}
            }
        }
        // Node bars may reach past the tree.
        for bar in &scene.bars {
            scene.x_range.0 = scene.x_range.0.min(bar.from.min(bar.to));
            scene.x_range.1 = scene.x_range.1.max(bar.from.max(bar.to));
        }
        let mut last = None;
        for row in 0..view.row_count() {
            let node = view.row_node(row);
            // A folded clade is on every row its tips take.
            if last.replace(node) != Some(node) && is_within(node) {
                scene.tips.push(self.scene_tip(node, row, scale));
            }
        }
        match top {
            None => scene.add_clade_marks(view, scale, self.marks),
            Some(top) => {
                let tips: HashSet<&str> = clade_nodes(tree, top)
                    .into_iter()
                    .filter(|&id| tree.is_leaf(id))
                    .filter_map(|id| tree.label(id))
                    .collect();
                let marks: Vec<CladeMark> = self
                    .marks
                    .iter()
                    .filter(|m| m.tips.iter().all(|t| tips.contains(t.as_str())))
                    .cloned()
                    .collect();
                scene.add_clade_marks(view, scale, &marks);
            }
        }
        scene
    }

    // The tip or folded clade `node` on `row`.
    fn scene_tip(&self, node: NodeId, row: usize, scale: TreeScale) -> SceneTip {
        let view = self.view;
        let is_folded = view.is_folded(node);
        let text = self.shown_label(node).unwrap_or_default();
        let label = if is_folded {
            vec![LabelSpan::plain(text.to_string())]
        } else {
            self.shown_spans(text)
                .into_iter()
                .map(|span| LabelSpan {
                    text: span.text,
                    italic: span.is_italic,
                })
                .collect()
        };
        SceneTip {
            y: view
                .y(node)
                .unwrap_or_else(|| view.row_of(node).unwrap_or(row) as f64),
            x: view.x(node, scale),
            label,
            folded_tips: is_folded.then(|| view.tips_below(node)),
            fold_span: view.fold_span(node),
        }
    }
}

/// Reads tree `index` (zero-based) of the file at `path`.
fn read_tree(path: &Path, index: usize) -> Result<Tree> {
    let mut trees = TreeReader::open(path, TreeFmt::Auto, ParseOptions::default())?;
    if index > 0 {
        trees.skip_trees(index)?;
    }
    trees
        .next()
        .transpose()?
        .filter(|tree| !tree.is_empty())
        .with_context(|| format!("Failed finding tree {} in {}", index + 1, path.display()))
}

/// Layers of `tree`: support (one per value in labels such as `82.1/99`,
/// named by `names`), branch lengths, then each value key. Returns them with
/// how many are support.
pub fn tree_layers(tree: &Tree, names: Option<&[String]>) -> (Vec<Box<dyn TreeLayer>>, usize) {
    let mut layers = support_layers(tree, names);
    let support_count = layers.len();
    layers.push(Box::new(BranchLengthLayer));
    for key in annotation_keys(tree) {
        layers.push(Box::new(AnnotationLayer::new(&key)));
    }
    (layers, support_count)
}

/// Per layer, whether the tips of `tree` have different values.
pub fn tip_varies(layers: &[Box<dyn TreeLayer>], tree: &Tree) -> Vec<bool> {
    layers
        .iter()
        .map(|layer| tip_values_vary(layer.as_ref(), tree))
        .collect()
}

// Support layers lead, so the renamed ones replace as many.
fn rename_support_layers(layers: &mut Vec<Box<dyn TreeLayer>>, tree: &Tree, names: &[String]) {
    let support_count = support_layers(tree, None).len();
    let renamed = support_layers(tree, Some(names));
    if renamed.len() == support_count {
        layers.splice(0..support_count, renamed);
    }
}

/// `scheme` on the support values of `view`, named by `names`, with custom
/// cutoffs on value `part`.
pub fn support_classifier(
    view: &TreeView,
    names: &[String],
    scheme: SupportScheme,
    part: Option<u32>,
) -> SupportClassifier {
    // Collapsed branches still count, so values keep their scale.
    let parts = SupportParts::detect(view.source_tree()).with_names(names);
    SupportClassifier::with_parts(scheme, parts).with_part(part.unwrap_or(0) as usize)
}

/// `classifier` with its ranges starting at the collapse cutoff, as no
/// branch is left below it. SH-aLRT with UFboot has no range to move.
pub fn above_collapse(
    view: &TreeView,
    names: &[String],
    classifier: SupportClassifier,
) -> SupportClassifier {
    let Some(cutoff) = view.collapse_rule().map(|rule| rule.cutoff()) else {
        return classifier;
    };
    let (weak, strong) = classifier.tree_cutoffs();
    if classifier.scheme == SupportScheme::AlrtUfBoot || cutoff == weak {
        return classifier;
    }
    match SupportScheme::custom(cutoff, strong.max(cutoff)) {
        Ok(scheme) => {
            let part = u32::try_from(classifier.part()).ok();
            support_classifier(view, names, scheme, part)
        }
        Err(_) => classifier,
    }
}

/// Cutoffs that draw `symbols` on `view`; none when they are invalid.
pub fn symbol_classifier(
    view: &TreeView,
    names: &[String],
    symbols: &SupportSymbols,
) -> Option<SupportClassifier> {
    let scheme = symbols.scheme().ok()?;
    let classifier = support_classifier(view, names, scheme, symbols.part_index);
    Some(above_collapse(view, names, classifier))
}

/// The node whose tips are exactly `tips`, by their names in the file.
pub fn find_clade(view: &TreeView, tips: &[String]) -> Result<NodeId> {
    let tree = view.tree();
    let names: HashSet<&str> = tips.iter().map(String::as_str).collect();
    let mut found = vec![0; tree.len()];
    // Children come before parents in postorder.
    for id in tree.postorder() {
        if tree.is_leaf(id) && tree.label(id).is_some_and(|l| names.contains(l)) {
            found[id.index()] = 1;
        }
        if found[id.index()] == tips.len() && view.tips_below(id) == tips.len() {
            return Ok(id);
        }
        if let Some(parent) = tree.parent(id) {
            found[parent.index()] += found[id.index()];
        }
    }
    bail!("Failed finding the clade in the tree")
}

/// Nodes of the clade of `top`, parents first.
pub fn clade_nodes(tree: &Tree, top: NodeId) -> Vec<NodeId> {
    let mut nodes = Vec::new();
    let mut stack = vec![top];
    while let Some(id) = stack.pop() {
        nodes.push(id);
        stack.extend(tree.children(id));
    }
    nodes
}

/// Label of `id` as shown: a tip's name in `tip_names`, or the file's label.
pub fn shown_label<'a>(
    view: &'a TreeView,
    tip_names: &'a HashMap<String, String>,
    id: NodeId,
) -> Option<&'a str> {
    let label = view.label(id)?;
    if !tip_names.is_empty()
        && view.tree().is_leaf(id)
        && let Some(name) = tip_names.get(label)
    {
        return Some(name);
    }
    Some(label)
}

// Adds the values of the node at `x`, `y`; tips only have bars.
fn add_mark(scene: &mut TreeScene, mark: NodeMark, (x, y): (f64, f64), is_tip: bool) {
    if let Some((from, to)) = mark.bar {
        scene.bars.push(SceneBar { y, from, to });
    }
    if is_tip {
        return;
    }
    if let Some(support) = mark.support {
        scene.symbols.push(SceneSymbol {
            y,
            x,
            strong: support == SupportClass::Strong,
        });
    }
    if let Some(text) = mark.text.filter(|t| !t.is_empty()) {
        scene.node_labels.push(SceneNodeLabel { y, x, text });
    }
}

// `spans` without their first `start` bytes of text.
fn trim_spans(spans: Vec<TipSpan>, start: usize) -> Vec<TipSpan> {
    let mut skip = start;
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if skip >= span.text.len() {
            skip -= span.text.len();
            continue;
        }
        let text = span.text[skip..].to_string();
        skip = 0;
        out.push(TipSpan {
            text,
            is_italic: span.is_italic,
        });
    }
    out
}

/// Style of a tree figure in `theme`, `width_pt` wide or sized to the
/// content.
pub fn tree_style(
    settings: TreeFigureSettings,
    theme: Theme,
    width_pt: Option<f64>,
) -> Result<TreeFigureStyle> {
    let colormap = match settings.colormap.as_deref() {
        Some(name) => name
            .parse::<Colormap>()
            .map_err(|e| anyhow::anyhow!(e))
            .context("Failed reading the branch colormap")?,
        None => Colormap::Viridis,
    };
    let tip_size = settings.tip_font_size * PX_TO_PT;
    Ok(TreeFigureStyle {
        shape: match settings.open_angle {
            Some(open_angle) => TreeFigureShape::Circular { open_angle },
            None => TreeFigureShape::Rectangular,
        },
        theme,
        font_family: None,
        title: settings.title.filter(|t| !t.trim().is_empty()),
        width_pt,
        row_pt: (settings.row_height * PX_TO_PT).max(tip_size),
        branch_width_pt: settings.branch_width * PX_TO_PT,
        colormap,
        tip_size_pt: tip_size,
        bold_tips: settings.bold_tips,
        show_tip_names: settings.show_tip_names,
        align_tips: settings.align_tips,
        node_label_size_pt: tip_size * 0.8,
        show_node_labels: settings.show_node_labels,
        symbol_size_pt: tip_size * 0.6,
        bar_color: settings.bar_color.map(Rgb::from_argb),
        bar_opacity: settings.bar_opacity,
        bar_thickness: settings.bar_thickness,
        axis: settings.axis,
        grid: settings.grid,
        scale_bar_length: settings.scale_bar_length,
        scale_bar_align: settings.scale_bar_align,
        axis_unit: settings.axis_unit,
        axis_label: settings.axis_label.filter(|l| !l.trim().is_empty()),
        axis_decimals: settings.axis_decimals.map(|d| d as usize),
        legend: settings.legend.map(tree_legend),
        timescale: settings.timescale.map(tree_timescale),
        ..TreeFigureStyle::default()
    })
}

fn tree_legend(legend: FigureLegend) -> TreeLegend {
    TreeLegend {
        title: legend.title.filter(|t| !t.trim().is_empty()),
        entries: legend.entries,
        corner: legend.corner,
        background: legend.background,
        is_row: legend.is_row,
        names: if legend.names_hidden {
            TreeLegendNames::Hidden
        } else if legend.names_last {
            TreeLegendNames::Last
        } else {
            TreeLegendNames::First
        },
        size_pt: legend.font_size * PX_TO_PT,
        bold: legend.bold,
        italic: legend.italic,
    }
}

fn tree_timescale(settings: FigureTimescale) -> TreeTimescale {
    TreeTimescale {
        bands: settings
            .bands
            .into_iter()
            .map(|band| Band {
                rank: band.rank.into(),
                id: String::new(),
                name: band.name,
                young_ma: band.young_ma,
                old_ma: band.old_ma,
                fill: Rgb::from_argb(band.fill),
                text: Rgb::from_argb(band.text),
            })
            .collect(),
        // No ranks picks them to fit.
        ranks: if settings.ranks.is_empty() {
            RankSelection::Auto
        } else {
            RankSelection::Ranks(settings.ranks.into_iter().map(Rank::from).collect())
        },
        ages: AgeScale::new(settings.unit.into(), settings.tip_age_ma),
        is_shaded: settings.is_shaded,
    }
}

impl PanelOverrides {
    /// Changes the text and legend of a tree.
    pub fn apply_to_tree(&self, style: &mut TreeFigureStyle) {
        let text = |t: &String| Some(t.trim().to_string()).filter(|t| !t.is_empty());
        if let Some(title) = &self.title {
            style.title = text(title);
        }
        if let Some(label) = &self.x_label {
            style.axis_label = text(label);
        }
        match self.legend {
            Some(LegendPosition::Hidden) => style.legend = None,
            Some(position) => {
                if let Some(legend) = style.legend.as_mut() {
                    legend.corner = legend_corner(position);
                }
            }
            None => {}
        }
    }
}

fn legend_corner(position: LegendPosition) -> TreeLegendCorner {
    match position {
        LegendPosition::TopLeft => TreeLegendCorner::TopLeft,
        LegendPosition::BottomLeft => TreeLegendCorner::BottomLeft,
        LegendPosition::BottomRight => TreeLegendCorner::BottomRight,
        LegendPosition::TopRight | LegendPosition::Hidden => TreeLegendCorner::TopRight,
    }
}
