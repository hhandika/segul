//! Tanglegrams as figure panels: two trees with lines between their tips.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::settings::TanglegramSourceSettings;
use super::tree::FigureTree;
use crate::core::tree::compare::visible_y;
use crate::core::tree::figure::TreeFigureStyle;
use crate::core::tree::tanglegram::{TanglegramLink, TanglegramScene, TanglegramStyle};
use crate::parser::tree::{NodeId, Tree};

impl TanglegramSourceSettings {
    /// Opens both trees, sets them up as recorded, and lays out the lines.
    pub fn scene(&self, left_path: &Path) -> Result<TanglegramScene> {
        let right_path = self.right_path(left_path);
        if !right_path.is_file() {
            bail!("Failed finding {}", right_path.display());
        }
        let left =
            FigureTree::open(left_path, &self.left).context("Failed opening the left tree")?;
        let right =
            FigureTree::open(&right_path, &self.right).context("Failed opening the right tree")?;
        let left_tips = tip_ids(left.view().tree());
        let right_tips = tip_ids(right.view().tree());
        let links = self
            .links
            .iter()
            .filter_map(|l| {
                Some(TanglegramLink {
                    left_y: visible_y(left.view(), *left_tips.get(l.left.as_str())?),
                    right_y: visible_y(right.view(), *right_tips.get(l.right.as_str())?),
                    color: l.color,
                    width: l.width,
                })
            })
            .collect();
        Ok(TanglegramScene {
            left: left.scenery().scene(&self.left.rows),
            right: right.scenery().scene(&self.right.rows),
            links,
        })
    }
}

/// Style of a tanglegram whose trees look like `tree`.
pub fn tanglegram_style(tree: TreeFigureStyle) -> TanglegramStyle {
    TanglegramStyle {
        // Lines keep the branch width, a little lighter.
        link_width_pt: (tree.branch_width_pt * 0.8).max(0.3),
        tree,
        ..TanglegramStyle::default()
    }
}

// Tips by name; the first of repeated names wins.
fn tip_ids(tree: &Tree) -> HashMap<&str, NodeId> {
    let mut ids = HashMap::new();
    for id in tree.leaves() {
        if let Some(name) = tree.label(id) {
            ids.entry(name).or_insert(id);
        }
    }
    ids
}
