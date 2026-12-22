//! Draws the geologic timescale of a dated tree figure.

use std::fmt::Write as _;

use segul_plot::color::{Rgb, blend};
use segul_plot::typst::markup::{self, TextAlign, TextStyle};

use super::style::{TreeAxisKind, TreeFigureStyle};
use super::{AXIS_GAP, CHAR_SHARE, Layout, TIMESCALE_MIN_BAND, TreeScene};
use crate::timescale::Rank;
use crate::timescale::band::{Band, RankSelection, fit_label, fitting_ranks};

/// One interval of a timescale row, between two positions across the tree.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Cell<'a> {
    pub name: &'a str,
    pub from: f64,
    pub to: f64,
    pub fill: Rgb,
    pub text: Rgb,
}

impl<'a> Layout<'a> {
    // Band rows under the axis numbers, or right under the tree without an
    // axis.
    pub(super) fn emit_timescale(&self, out: &mut String) {
        let size = axis_text_size(self.style);
        let height = timescale_row(self.style);
        let numbers = match self.style.axis {
            TreeAxisKind::None => 0.0,
            _ => numbers_height(self.style) - AXIS_GAP,
        };
        let top = self.axis_top() + numbers;
        for (row, cells) in self.timescale.iter().enumerate() {
            let y = top + row as f64 * height;
            for cell in cells {
                let (left, right) = (self.px(cell.from), self.px(cell.to));
                self.emit_cell(out, (left, right), (y, height), cell.fill);
                let chars = ((right - left - 2.0) / (size * CHAR_SHARE)).max(0.0) as usize;
                let label = fit_label(cell.name, chars);
                if label.is_empty() || !self.shows_text(size) {
                    continue;
                }
                self.text_box(
                    out,
                    left,
                    y,
                    right - left,
                    height,
                    &label,
                    TextStyle {
                        size_pt: size,
                        color: cell.text,
                        bold: false,
                        italic: false,
                        align: TextAlign::Center,
                    },
                );
            }
        }
    }

    // Faint columns of the finest row behind the tree.
    pub(super) fn emit_timescale_shades(&self, out: &mut String) {
        if !self.style.timescale.as_ref().is_some_and(|t| t.is_shaded) {
            return;
        }
        let background = self.tokens.background;
        let alpha = if background.luminance() < 0.5 {
            0.22
        } else {
            0.4
        };
        let top = self.top - self.style.row_pt * 0.5;
        let height = self.axis_top() - AXIS_GAP - top;
        for cell in self.timescale.last().into_iter().flatten() {
            let ends = (self.px(cell.from), self.px(cell.to));
            self.emit_cell(
                out,
                ends,
                (top, height),
                blend(cell.fill, background, alpha),
            );
        }
    }

    fn emit_cell(
        &self,
        out: &mut String,
        (left, right): (f64, f64),
        (y, height): (f64, f64),
        fill: Rgb,
    ) {
        let _ = writeln!(
            out,
            "#place(top + left, dx: {}pt, dy: {}pt, rect(width: {}pt, height: {}pt, fill: {}, stroke: none))",
            markup::num(left),
            markup::num(y),
            markup::num((right - left).max(0.0)),
            markup::num(height),
            markup::rgb(fill)
        );
    }
}

/// Size of axis numbers and band names, in points.
pub(super) fn axis_text_size(style: &TreeFigureStyle) -> f64 {
    style.node_label_size_pt.max(6.0)
}

/// Height from the tree to the bottom of the axis numbers, in points.
pub(super) fn numbers_height(style: &TreeFigureStyle) -> f64 {
    AXIS_GAP + 4.0 + axis_text_size(style) * 1.6
}

/// Height of one timescale row, in points.
pub(super) fn timescale_row(style: &TreeFigureStyle) -> f64 {
    axis_text_size(style) * 1.6
}

/// Position across where the axis ends: age zero or the farthest tip, even
/// when node bars reach past it.
pub(super) fn axis_end(scene: &TreeScene) -> f64 {
    let (lo, hi) = scene.x_range;
    let end = scene.age_top.map_or(hi, |top| top.min(hi));
    // A folded clade reaches past its node, by an unknown length.
    if scene.tips.iter().any(|t| t.folded_tips.is_some()) {
        return end;
    }
    let tips = scene.tips.iter().map(|t| t.x).fold(lo, f64::max);
    // Rounded heights leave tips a hair off age zero.
    if tips > lo && end - tips > (hi - lo) * 1e-3 {
        tips
    } else {
        end
    }
}

/// Timescale rows of `scene` drawn `width` points wide, coarse to fine.
/// Empty without a timescale in `style` or ages in `scene`.
pub(super) fn timescale_rows<'a>(
    scene: &TreeScene,
    style: &'a TreeFigureStyle,
    width: f64,
) -> Vec<Vec<Cell<'a>>> {
    let (Some(timescale), Some(age_top)) = (&style.timescale, scene.age_top) else {
        return Vec::new();
    };
    let ages = timescale.ages;
    let young_ma = ages.to_ma((age_top - axis_end(scene)).max(0.0));
    let old_ma = ages.to_ma((age_top - scene.x_range.0).max(0.0));
    let visible = |band: &&Band| band.old_ma > young_ma && band.young_ma < old_ma;
    let of_rank = |rank: Rank| {
        timescale
            .bands
            .iter()
            .filter(visible)
            .filter(move |b| b.rank == rank)
    };
    let ranks = match &timescale.ranks {
        RankSelection::Auto => fitting_ranks(|r| of_rank(r).count(), width, TIMESCALE_MIN_BAND),
        RankSelection::Ranks(ranks) => {
            let mut ranks = ranks.clone();
            ranks.sort();
            ranks.dedup();
            ranks
        }
    };
    let to_x = |ma: f64| age_top - ages.from_ma(ma);
    ranks
        .into_iter()
        .map(|rank| {
            of_rank(rank)
                .map(|band| Cell {
                    name: &band.name,
                    from: to_x(band.old_ma.min(old_ma)),
                    to: to_x(band.young_ma.max(young_ma)),
                    fill: band.fill,
                    text: band.text,
                })
                .collect::<Vec<_>>()
        })
        .filter(|cells| !cells.is_empty())
        .collect()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::tree::figure::{LabelSpan, SceneTip, TreeFigure, TreeTimescale};
    use crate::timescale::Chart;
    use crate::timescale::band::AgeScale;
    use crate::timescale::theme::{ChartColors, TimescaleTheme};

    fn tip(y: f64, x: f64) -> SceneTip {
        SceneTip {
            y,
            x,
            label: vec![LabelSpan::plain("A")],
            folded_tips: None,
            fold_span: None,
        }
    }

    // Tips at age 0, a root 60 Ma old, and a bar older than the root.
    fn dated() -> TreeScene {
        TreeScene {
            row_count: 2,
            x_range: (-10.0, 60.0),
            age_top: Some(60.0),
            tips: vec![tip(0.0, 60.0), tip(1.0, 60.0)],
            ..TreeScene::default()
        }
    }

    fn style(ranks: RankSelection) -> TreeFigureStyle {
        let chart = Chart::bundled();
        let colors = ChartColors::new(&chart, TimescaleTheme::default());
        TreeFigureStyle {
            axis: TreeAxisKind::Ruler,
            timescale: Some(TreeTimescale::new(
                &chart,
                &colors,
                ranks,
                AgeScale::default(),
                70.0,
            )),
            ..TreeFigureStyle::default()
        }
    }

    #[test]
    fn test_timescale_rows() {
        let scene = dated();
        let style = style(RankSelection::Ranks(vec![Rank::Period, Rank::Era]));
        let layout = Layout::new(&scene, &style);
        assert_eq!(layout.timescale.len(), 2);
        let eras: Vec<&str> = layout.timescale[0].iter().map(|c| c.name).collect();
        assert_eq!(eras, ["Cenozoic", "Mesozoic"]);
        // From the oldest bar to the tips.
        assert_eq!(layout.timescale[0][0].to, 60.0);
        assert_eq!(layout.timescale[0][1].from, -10.0);
        let source = TreeFigure::new(&scene, &style).to_typst();
        assert!(source.contains("\"Paleogene\""));
        // The figure grows by the rows.
        let plain = TreeFigureStyle {
            timescale: None,
            ..style.clone()
        };
        let height = |style| TreeFigure::new(&scene, style).size_pt().1;
        let added = height(&style) - height(&plain);
        assert!((added - 2.0 * timescale_row(&style)).abs() < 1e-6);
    }

    #[test]
    fn test_auto_ranks_follow_width() {
        let style = style(RankSelection::Auto);
        let names = |width: f64| -> Vec<Vec<&str>> {
            timescale_rows(&dated(), &style, width)
                .iter()
                .map(|row| row.iter().map(|c| c.name).collect())
                .collect()
        };
        let (narrow, wide) = (names(100.0), names(600.0));
        assert!(narrow[1].contains(&"Cenozoic"));
        assert!(wide[1].contains(&"Eocene"));
    }

    #[test]
    fn test_undated_trees_draw_no_timescale() {
        let scene = TreeScene {
            age_top: None,
            ..dated()
        };
        let style = style(RankSelection::Auto);
        assert!(Layout::new(&scene, &style).timescale.is_empty());
    }

    #[test]
    fn test_timescale_shades() {
        let scene = dated();
        let mut style = style(RankSelection::Ranks(vec![Rank::Era]));
        let shades = |style: &TreeFigureStyle| {
            let mut out = String::new();
            Layout::new(&scene, style).emit_timescale_shades(&mut out);
            out.matches("rect(").count()
        };
        assert_eq!(shades(&style), 0);
        style.timescale.as_mut().unwrap().is_shaded = true;
        assert_eq!(shades(&style), 2);
    }

    #[test]
    fn test_axis_ends_at_tips() {
        // A bar past the tips widens the figure, not the axis.
        let mut scene = TreeScene {
            age_top: None,
            x_range: (0.0, 80.0),
            ..dated()
        };
        assert_eq!(axis_end(&scene), 60.0);
        let style = TreeFigureStyle::default();
        let ticks = Layout::new(&scene, &style).ruler_ticks();
        assert!(ticks.iter().all(|(x, _)| *x <= 60.0));
        // Ages end at zero.
        scene.age_top = Some(60.0);
        assert_eq!(axis_end(&scene), 60.0);
        // Folded clades hide how far their tips reach.
        scene.tips = vec![SceneTip {
            folded_tips: Some(3),
            ..tip(0.0, 20.0)
        }];
        assert_eq!(axis_end(&scene), 60.0);
    }
}
