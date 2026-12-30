//! Report charts as figure panels.

use anyhow::Result;
use segul_plot::color::Rgb;
use segul_plot::spec::{ChartKind, PlotSpec, Series, YZone};
use segul_plot::typst::compose::PanelContent;
use segul_plot::typst::recipe::RecipeSource;

use super::settings::{ChartSourceSettings, FigureChart, FigureChartKind, PanelOverrides};

// PNG pixels per point of a chart alone; pages set their own.
const PANEL_PNG_SCALE: f64 = 2.0;

/// The chart `source` as a panel.
pub fn chart_panel(source: &RecipeSource) -> Result<PanelContent> {
    let settings = ChartSourceSettings::of(source)?;
    let mut spec = chart_spec(settings.data, PANEL_PNG_SCALE);
    PanelOverrides::of(source).apply_to_chart(&mut spec);
    spec.validate()?;
    Ok(PanelContent::Chart(Box::new(spec)))
}

/// Plot specification of `chart`, with `png_scale` pixels per point.
pub fn chart_spec(chart: FigureChart, png_scale: f64) -> PlotSpec {
    let kind = match chart.kind {
        FigureChartKind::Bar => ChartKind::Bar,
        FigureChartKind::Line => ChartKind::Line,
    };
    let mut spec = PlotSpec::new(chart.title.trim(), kind, &chart.x_label, &chart.y_label);
    spec.categories = chart.categories;
    spec.series = chart
        .series
        .into_iter()
        .map(|s| Series {
            name: s.name,
            x: s.x,
            y: s.y,
            lower: s.lower,
            upper: s.upper,
            color: Some(Rgb::from_argb(s.color)),
            dashed: s.dashed,
        })
        .collect();
    spec.y_min = chart.y_min;
    spec.y_max = chart.y_max;
    spec.zones = chart
        .zones
        .into_iter()
        .map(|z| YZone::new(z.from, z.to, Rgb::from_argb(z.color), alpha(z.color)))
        .collect();
    spec.style.png_scale = png_scale.clamp(0.5, 8.0) as f32;
    spec
}

impl PanelOverrides {
    /// Changes the text and legend of a chart.
    pub fn apply_to_chart(&self, spec: &mut PlotSpec) {
        if let Some(title) = &self.title {
            spec.title = title.trim().to_string();
        }
        if let Some(label) = &self.x_label {
            spec.x_axis.label = label.trim().to_string();
        }
        if let Some(label) = &self.y_label {
            spec.y_axis.label = label.trim().to_string();
        }
        if let Some(legend) = self.legend {
            spec.legend = legend;
        }
    }
}

// Opacity of a `0xAARRGGBB` color, from 0 to 1.
fn alpha(argb: u32) -> f64 {
    f64::from(argb >> 24) / 255.0
}

#[cfg(test)]
mod test {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::core::figure::settings::CHART_SOURCE;

    // JSON has the missing values of a shaded range as null.
    #[test]
    fn test_missing_values() {
        let mut source = RecipeSource::new(CHART_SOURCE, Path::new(""));
        source.settings = json!({
            "report": "read-summary",
            "chart": "quality",
            "data": {
                "kind": "Line", "title": "Quality", "x_label": "Position", "y_label": "Q",
                "categories": [], "y_min": null, "y_max": null, "zones": [],
                "series": [{
                    "name": "Q1–Q3", "x": [1.0, 2.0], "y": [null, null],
                    "lower": [30.0, 31.0], "upper": [35.0, null],
                    "color": "#1B9E77", "dashed": false,
                }],
            },
        });
        let PanelContent::Chart(spec) = chart_panel(&source).unwrap() else {
            panic!("Not a chart");
        };
        assert!(spec.series[0].y.iter().all(|y| y.is_nan()));
        assert_eq!(spec.series[0].lower, Some(vec![30.0, 31.0]));
    }
}
