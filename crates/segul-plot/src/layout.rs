//! Shared chart layout constants, ranges, tick formatting, and label helpers.
//!
//! Pure-Rust helpers used by both the Plotters renderer and the Typst exporter
//! so axis ranges, label truncation, label rotation, and tick formatting match
//! across backends.
use std::ops::Range;

use crate::spec::{PlotSpec, finite_range};

pub(crate) const TITLE_SIZE: f64 = 22.0;
pub(crate) const AXIS_TITLE_SIZE: f64 = 17.0;
pub(crate) const LABEL_SIZE: f64 = 14.0;
pub(crate) const MARGIN: u32 = 16;
pub(crate) const Y_LABEL_AREA: u32 = 80;
pub(crate) const X_LABEL_AREA: u32 = 56;
// Approximate legend row height and padding in pixels.
pub(crate) const LEGEND_ROW: u32 = 20;
pub(crate) const LEGEND_PADDING: u32 = 24;
pub(crate) const TITLE_AREA: u32 = 40;
// Approximate label character width in pixels at LABEL_SIZE.
pub(crate) const CHAR_WIDTH: u32 = 8;
pub(crate) const MAX_LABEL_CHARS: usize = 24;
// Smallest axis label in points; closer labels are skipped.
pub(crate) const MIN_LABEL_PT: f64 = 4.5;
pub(crate) const COLORBAR_SPACE: u32 = 110;
pub(crate) const COLORBAR_WIDTH: i32 = 20;
// Heatmaps with more cells than this skip value annotations.
pub(crate) const MAX_ANNOTATED_CELLS: usize = 144;
// Corner radius of bar ends in pixels, matching SEGUI chart bars.
pub(crate) const BAR_RADIUS: f64 = 4.0;
// Conversion factor from CSS pixels (96 DPI) to Typst points (72 pt/in).
pub(crate) const PX_TO_PT: f64 = 0.75;

/// Data range padded by 5% on each side. `from_zero` anchors bars at zero.
pub(crate) fn padded_range(values: &[f64], from_zero: bool) -> Range<f64> {
    let (mut min, mut max) = finite_range(values).unwrap_or((0.0, 1.0));
    if from_zero {
        min = min.min(0.0);
        max = max.max(0.0);
    }
    if min == max {
        let pad = if min == 0.0 { 1.0 } else { min.abs() * 0.1 };
        return (min - pad)..(max + pad);
    }
    let pad = (max - min) * 0.05;
    let start = if from_zero && min == 0.0 {
        0.0
    } else {
        min - pad
    };
    let end = if from_zero && max == 0.0 {
        0.0
    } else {
        max + pad
    };
    start..end
}

/// The y axis range of a chart: the padded `data` range with the spec's
/// fixed ends, plus room for a top legend unless the top end is fixed.
pub(crate) fn y_axis_range(spec: &PlotSpec, data: Range<f64>) -> Range<f64> {
    let range = spec.y_bounds(data);
    if !spec.legend.is_top() || spec.y_max.is_some_and(|max| range.end == max) {
        range
    } else {
        legend_headroom(range, spec.series.len(), spec.style.height)
    }
}

/// Extend the y range so the legend in the upper right corner sits above the data.
pub(crate) fn legend_headroom(range: Range<f64>, n_series: usize, height: u32) -> Range<f64> {
    if n_series < 2 {
        return range;
    }
    let plot_height = height
        .saturating_sub(MARGIN * 2 + TITLE_AREA + X_LABEL_AREA)
        .max(1) as f64;
    let legend_height = (n_series as u32 * LEGEND_ROW + LEGEND_PADDING) as f64;
    let fraction = (legend_height / plot_height).min(0.5);
    let span = range.end - range.start;
    range.start..range.start + span / (1.0 - fraction)
}

/// Short tick label: plain decimals for typical values, scientific notation
/// for very large or very small ones.
pub(crate) fn format_tick(value: &f64) -> String {
    let abs = value.abs();
    if abs == 0.0 {
        return "0".to_string();
    }
    if !(1e-3..1e6).contains(&abs) {
        return format!("{:.1e}", value);
    }
    let text = format!("{:.3}", value);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_string()
    } else {
        text.to_string()
    }
}

/// Shorten long labels in the middle, keeping both ends.
/// Sample names often differ only at the end.
pub(crate) fn truncate_label(label: &str) -> String {
    let chars: Vec<char> = label.chars().collect();
    if chars.len() <= MAX_LABEL_CHARS {
        return label.to_string();
    }
    let head = (MAX_LABEL_CHARS - 1) / 2;
    let tail = MAX_LABEL_CHARS - 1 - head;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{}…{}", start, end)
}

pub(crate) fn label_width(labels: &[String]) -> u32 {
    let chars = labels
        .iter()
        .map(|l| l.chars().count().min(MAX_LABEL_CHARS))
        .max()
        .unwrap_or(0);
    chars as u32 * CHAR_WIDTH
}

/// Text size and spacing of axis labels: every `step`th label is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LabelFit {
    pub(crate) size: f64,
    pub(crate) step: usize,
}

/// Fits single-line labels of up to `size` into `length`, with a label every
/// `slot`. Labels shrink to `min_size`, then some are skipped.
pub(crate) fn fit_labels(
    labels: &[String],
    size: f64,
    min_size: f64,
    slot: f64,
    length: f64,
) -> LabelFit {
    let widest = labels
        .iter()
        .map(|l| text_width_em(&truncate_label(l)))
        .fold(0.0, f64::max);
    let size = if widest > 0.0 {
        size.min(length / widest)
    } else {
        size
    };
    let size = size.min(slot).max(min_size);
    let step = (size / slot.max(f64::EPSILON)).ceil().max(1.0) as usize;
    LabelFit { size, step }
}

/// Approximate width of `text` in ems, on the wide side for common fonts.
pub(crate) fn text_width_em(text: &str) -> f64 {
    text.chars()
        .map(|c| match c {
            'M' | 'W' | 'm' | 'w' | '…' | '%' | '@' => 1.0,
            'i' | 'j' | 'l' | 't' | 'f' | 'r' | 'I' | '.' | ',' | ':' | '|' | ' ' | '-' => 0.42,
            c if c.is_uppercase() => 0.76,
            c if c.is_ascii() => 0.64,
            _ => 1.0,
        })
        .sum()
}

pub(crate) fn rotate_labels(categories: &[String], width: u32) -> bool {
    if categories.is_empty() {
        return false;
    }
    let plot_width = width.saturating_sub(Y_LABEL_AREA + MARGIN * 2);
    let slot = plot_width / categories.len() as u32;
    label_width(categories) + 8 > slot
}

pub(crate) fn x_label_area(categories: &[String], width: u32, height: u32) -> u32 {
    if rotate_labels(categories, width) {
        let max = height / 3;
        (label_width(categories) + AXIS_TITLE_SIZE as u32 * 2 + 8).min(max)
    } else {
        X_LABEL_AREA
    }
}

/// Heckbert 1-2-5 nice-number tick positions inside `[min, max]`.
pub(crate) fn nice_ticks(min: f64, max: f64, target_count: usize) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() {
        return vec![0.0];
    }
    if min >= max {
        return vec![if min == 0.0 { 0.0 } else { min }];
    }
    let count = target_count.max(2);
    let span = max - min;
    let raw_step = span / (count - 1) as f64;
    let mag = 10f64.powf(raw_step.log10().floor());
    let norm = raw_step / mag;
    let nice_frac = if norm <= 1.5 {
        1.0
    } else if norm <= 3.0 {
        2.0
    } else if norm <= 7.0 {
        5.0
    } else {
        10.0
    };
    let mut step = nice_frac * mag;
    if !step.is_finite() || step <= 0.0 {
        return vec![min, max];
    }

    for _ in 0..3 {
        let ticks = collect_ticks(min, max, step);
        if ticks.len() >= 2 {
            return ticks;
        }
        step *= 0.5;
    }
    vec![min, max]
}

fn collect_ticks(min: f64, max: f64, step: f64) -> Vec<f64> {
    let eps = step * 1e-9;
    let start = (min / step - 1e-9).ceil() * step;
    let mut ticks = Vec::new();
    for i in 0..200 {
        let value = start + (i as f64) * step;
        if value > max + eps {
            break;
        }
        if value >= min - eps {
            let snapped = if value.abs() < step * 1e-12 {
                0.0
            } else {
                value
            };
            ticks.push(snapped);
        }
    }
    ticks
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_fit_labels() {
        let labels = vec!["GENUS_SPECIES_KU165320".to_string(); 3];
        let wide = text_width_em(&labels[0]);
        let fit = |slot, length| fit_labels(&labels, 10.0, 4.0, slot, length);
        // Enough room keeps the size.
        let roomy = LabelFit {
            size: 10.0,
            step: 1,
        };
        assert_eq!(fit(12.0, 500.0), roomy);
        // Short and narrow spaces shrink labels.
        assert!((fit(12.0, 100.0).size * wide - 100.0).abs() < 1e-9);
        assert_eq!(fit(6.0, 500.0).size, 6.0);
        // Labels at the smallest size are skipped instead.
        assert_eq!(fit(1.5, 500.0), LabelFit { size: 4.0, step: 3 });
        assert_eq!(fit_labels(&[], 10.0, 4.0, 5.0, 0.0).step, 1);
    }

    #[test]
    fn test_truncate_label() {
        assert_eq!(truncate_label("short"), "short");
        let label = "Genus_species_specimen_001_extra_long_name";
        let short = truncate_label(label);
        assert_eq!(short.chars().count(), MAX_LABEL_CHARS);
        assert!(short.starts_with("Genus_speci"));
        assert!(short.ends_with("long_name"));
    }

    #[test]
    fn test_format_tick() {
        assert_eq!(format_tick(&0.0), "0");
        assert_eq!(format_tick(&0.125), "0.125");
        assert_eq!(format_tick(&20.0), "20");
        assert_eq!(format_tick(&3.5952e-7), "3.6e-7");
        assert_eq!(format_tick(&2_500_000.0), "2.5e6");
    }

    #[test]
    fn test_padded_range() {
        assert_eq!(padded_range(&[5.0], false), 4.5..5.5);
        assert_eq!(padded_range(&[0.0], true), -1.0..1.0);
        let r = padded_range(&[10.0, 20.0], true);
        assert_eq!(r.start, 0.0);
        assert_eq!(r.end, 21.0);
    }

    #[test]
    fn test_nice_ticks_typical_and_negative() {
        assert_eq!(
            nice_ticks(0.0, 100.0, 6),
            vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]
        );
        assert_eq!(nice_ticks(-12.5, 3.2, 5), vec![-10.0, -5.0, 0.0]);
    }

    #[test]
    fn test_nice_ticks_scientific_and_narrow() {
        let tiny = nice_ticks(1e-7, 5e-7, 5);
        assert!(tiny.len() >= 2);
        assert!(
            tiny.iter()
                .all(|t| *t >= 1e-7 - 1e-16 && *t <= 5e-7 + 1e-16)
        );

        let huge = nice_ticks(1e6, 5e6, 5);
        assert!(huge.len() >= 2);
        assert!(huge.iter().all(|t| *t >= 1e6 - 1e-3 && *t <= 5e6 + 1e-3));

        let narrow = nice_ticks(0.2, 1.8, 2);
        assert!(narrow.len() >= 2);
    }

    #[test]
    fn test_nice_ticks_degenerate() {
        assert_eq!(nice_ticks(5.0, 5.0, 5), vec![5.0]);
        assert_eq!(nice_ticks(f64::NAN, 1.0, 5), vec![0.0]);
    }
}
