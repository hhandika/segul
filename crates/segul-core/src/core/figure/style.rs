//! Copies how one figure looks onto another.
//!
//! Pages match by position and panels by source kind and position. Extra
//! ones take the last match. Data, titles, captions, and grids stay.

use segul_plot::color::argb;
use segul_plot::typst::compose::{CompositionLayout, PanelBorder};
use segul_plot::typst::recipe::{FigureRecipe, RecipeSource};
use serde_json::{Map, Value};

use super::settings::{
    CHART_SOURCE, ChartSourceSettings, FigureLegend, TANGLEGRAM_SOURCE, TREE_SOURCE,
    TreeFigureSettings,
};

/// `target` with the page and panel styles of `donor`.
pub fn import_styles(target: &FigureRecipe, donor: &FigureRecipe) -> FigureRecipe {
    let mut styled = target.clone();
    styled.layout = CompositionLayout {
        title: target.layout.title.clone(),
        ..donor.layout.clone()
    };
    if let Some(last) = donor.pages.last() {
        for (index, page) in styled.pages.iter_mut().enumerate() {
            page.style = donor.pages.get(index).unwrap_or(last).style.clone();
        }
    }
    for kind in [TREE_SOURCE, TANGLEGRAM_SOURCE, CHART_SOURCE] {
        import_panels(&mut styled, donor, kind);
    }
    styled
}

fn import_panels(target: &mut FigureRecipe, donor: &FigureRecipe, kind: &str) {
    let donors: Vec<(Option<PanelBorder>, &RecipeSource)> = donor
        .pages
        .iter()
        .flat_map(|page| &page.panels)
        .filter_map(|panel| Some((panel.slot.border, donor.sources.get(&panel.source)?)))
        .filter(|(_, source)| source.kind == kind)
        .collect();
    let Some(last) = donors.last() else {
        return;
    };
    let sources = &mut target.sources;
    let panels = target
        .pages
        .iter_mut()
        .flat_map(|page| &mut page.panels)
        .filter(|panel| sources.get(&panel.source).is_some_and(|s| s.kind == kind));
    let mut matched = Vec::new();
    for (index, panel) in panels.enumerate() {
        let (border, source) = donors.get(index).unwrap_or(last);
        panel.slot.border.clone_from(border);
        // Panels that share a source keep the style of the first.
        if !matched.iter().any(|(id, _)| *id == panel.source) {
            matched.push((panel.source.clone(), *source));
        }
    }
    for (id, donor) in matched {
        if let Some(source) = sources.get_mut(&id) {
            import_source(source, donor);
        }
    }
}

fn import_source(target: &mut RecipeSource, donor: &RecipeSource) {
    match target.kind.as_str() {
        TREE_SOURCE => import_tree(&mut target.settings, &donor.settings),
        TANGLEGRAM_SOURCE => {
            for side in ["left", "right"] {
                if let (Some(to), Some(from)) =
                    (target.settings.get_mut(side), donor.settings.get(side))
                {
                    import_tree(to, from);
                }
            }
        }
        CHART_SOURCE => import_chart(target, donor),
        _ => return,
    }
    import_legend_position(&mut target.settings, &donor.settings);
}

// Edits the JSON in place, so settings of newer versions stay.
fn import_tree(target: &mut Value, donor: &Value) {
    let read = |settings: &Value| -> Option<TreeFigureSettings> {
        serde_json::from_value(settings.get("figure")?.clone()).ok()
    };
    let (Some(kept), Some(look)) = (read(target), read(donor)) else {
        return;
    };
    let legend = match (kept.legend, look.legend) {
        (Some(kept), Some(look)) => Some(FigureLegend {
            title: kept.title,
            entries: kept.entries,
            ..look
        }),
        (kept, _) => kept,
    };
    let styled = TreeFigureSettings {
        title: kept.title,
        scale_bar_length: kept.scale_bar_length,
        axis_unit: kept.axis_unit,
        axis_label: kept.axis_label,
        axis_decimals: kept.axis_decimals,
        timescale: kept.timescale,
        legend,
        ..look
    };
    if let Ok(figure) = serde_json::to_value(styled) {
        target["figure"] = figure;
    }
}

fn import_chart(target: &mut RecipeSource, donor: &RecipeSource) {
    let Ok(look) = ChartSourceSettings::of(donor) else {
        return;
    };
    if let Some(settings) = target.settings.as_object_mut() {
        match look.palette {
            Some(palette) => settings.insert("palette".to_string(), palette.into()),
            None => settings.remove("palette"),
        };
    }
    let Some(series) = target
        .settings
        .pointer_mut("/data/series")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    // Extra series keep their colors, so they stay distinct.
    for (series, look) in series.iter_mut().zip(look.data.series) {
        if let Some(map) = series.as_object_mut() {
            map.insert("color".to_string(), argb::to_hex(look.color).into());
            map.insert("dashed".to_string(), look.dashed.into());
        }
    }
}

fn import_legend_position(target: &mut Value, donor: &Value) {
    let Some(target) = target.as_object_mut() else {
        return;
    };
    match donor.pointer("/overrides/legend").filter(|l| !l.is_null()) {
        Some(legend) => {
            let overrides = target
                .entry("overrides")
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(overrides) = overrides.as_object_mut() {
                overrides.insert("legend".to_string(), legend.clone());
            }
        }
        None => {
            if let Some(overrides) = target.get_mut("overrides").and_then(Value::as_object_mut) {
                overrides.remove("legend");
            }
        }
    }
}

#[cfg(test)]
mod test {
    use std::path::Path;

    use segul_plot::color::Theme;
    use segul_plot::typst::recipe::RecipePanel;
    use serde_json::json;

    use super::*;
    use crate::core::figure::colors::with_hex_colors;

    fn fixture() -> FigureRecipe {
        let path = Path::new("..")
            .join("..")
            .join("tests")
            .join("files")
            .join("figure")
            .join("figure.segul-figure.json");
        FigureRecipe::read(&path).unwrap()
    }

    // Ids of the sources of `kind` in panel order.
    fn ids(recipe: &FigureRecipe, kind: &str) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for panel in recipe.pages.iter().flat_map(|p| &p.panels) {
            if recipe.sources[&panel.source].kind == kind && !ids.contains(&panel.source) {
                ids.push(panel.source.clone());
            }
        }
        ids
    }

    #[test]
    fn test_own_styles_change_nothing() {
        let recipe = with_hex_colors(&fixture());
        assert_eq!(import_styles(&recipe, &recipe), recipe);
    }

    #[test]
    fn test_page_styles() {
        let mut target = fixture();
        target.layout.title = Some("Mine".to_string());
        let mut donor = fixture();
        donor.layout.title = Some("Theirs".to_string());
        donor.layout.theme = Theme::Dark;
        donor.layout.margin_mm = 3.0.into();
        donor.pages.truncate(1);
        donor.pages[0].style.label_size_pt = Some(21.0);
        let styled = import_styles(&target, &donor);
        assert_eq!(styled.layout.title.as_deref(), Some("Mine"));
        assert_eq!(styled.layout.theme, Theme::Dark);
        assert_eq!(styled.layout.margin_mm, 3.0.into());
        assert_eq!(styled.pages.len(), target.pages.len());
        for (page, before) in styled.pages.iter().zip(&target.pages) {
            assert_eq!(page.style.label_size_pt, Some(21.0));
            assert_eq!((page.grid, &page.items), (before.grid, &before.items));
        }
    }

    #[test]
    fn test_tree_styles_keep_data() {
        let target = with_hex_colors(&fixture());
        let mut donor = fixture();
        let trees = ids(&donor, TREE_SOURCE);
        let first = donor.sources.get_mut(&trees[0]).unwrap();
        first.settings["figure"]["row_height"] = json!(33.0);
        first.settings["figure"]["title"] = json!("Theirs");
        first.settings["figure"]["axis_label"] = json!("Theirs");
        // Every tree takes the style of the only one.
        donor.pages.truncate(1);
        donor.pages[0].panels = vec![RecipePanel::new(trees[0].clone())];
        let styled = import_styles(&target, &donor);
        for id in &trees {
            let (new, old) = (&styled.sources[id].settings, &target.sources[id].settings);
            assert_eq!(new["figure"]["row_height"], json!(33.0));
            for key in ["title", "axis_label", "timescale"] {
                assert_eq!(new["figure"].get(key), old["figure"].get(key), "{id} {key}");
            }
            for key in ["view", "marks", "rows", "tip_names"] {
                assert_eq!(new.get(key), old.get(key), "{id} {key}");
            }
        }
    }

    #[test]
    fn test_chart_styles_keep_values() {
        let target = fixture();
        let mut donor = fixture();
        let charts = ids(&donor, CHART_SOURCE);
        let source = donor.sources.get_mut(&charts[0]).unwrap();
        source.settings["data"]["series"][0]["color"] = json!(0xFF00_0000_u32);
        source.settings["palette"] = json!("okabe-ito");
        source.settings["data"]["series"][0]["y"] = json!([]);
        source.settings["overrides"] = json!({ "legend": "hidden", "title": "Theirs" });
        let styled = import_styles(&target, &donor);
        let (new, old) = (
            &styled.sources[&charts[0]].settings,
            &target.sources[&charts[0]].settings,
        );
        assert_eq!(new["data"]["series"][0]["color"], json!("#000000"));
        assert_eq!(new["palette"], json!("okabe-ito"));
        assert_eq!(new["data"]["series"][0]["y"], old["data"]["series"][0]["y"]);
        assert_eq!(new["overrides"]["legend"], json!("hidden"));
        assert_eq!(
            new["overrides"].get("title"),
            old.get("overrides").and_then(|o| o.get("title"))
        );
    }
}
