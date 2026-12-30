//! Colors of figure sources as hex text.

use segul_plot::color::{Rgb, argb};
use segul_plot::typst::recipe::FigureRecipe;
use serde_json::Value;

// Settings that hold a color. Some have other values under the same name,
// which stay.
const COLOR_KEYS: [&str; 4] = ["color", "bar_color", "fill", "text"];

/// `recipe` with the colors of its sources as hex text. Figures saved
/// before kept them as numbers or channels.
pub fn with_hex_colors(recipe: &FigureRecipe) -> FigureRecipe {
    let mut recipe = recipe.clone();
    for source in recipe.sources.values_mut() {
        convert(&mut source.settings);
    }
    recipe
}

fn convert(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match hex(value).filter(|_| COLOR_KEYS.contains(&key.as_str())) {
                    Some(hex) => *value = hex.into(),
                    None => convert(value),
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(convert),
        _ => {}
    }
}

fn hex(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => {
            let color = u32::try_from(number.as_u64()?).ok()?;
            Some(argb::to_hex(color))
        }
        Value::Object(_) => {
            let color: Rgb = serde_json::from_value(value.clone()).ok()?;
            Some(color.to_hex())
        }
        _ => None,
    }
}

#[cfg(test)]
mod test {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_converts_colors_only() {
        let mut settings = json!({
            "rows": {"color": {"layer": 0, "min": 1.0, "max": 2.0}},
            "marks": [{"color": {"r": 217, "g": 95, "b": 2}, "text": "Clade"}],
            "bands": [{"fill": 4294896594u32, "text": 4278190080u32}],
            "zones": [{"color": 1088891274u32, "from": 4280000119u32}],
            "bar_color": null,
            "series": [{"color": "#1B9E77"}],
        });
        convert(&mut settings);
        assert_eq!(
            settings,
            json!({
                "rows": {"color": {"layer": 0, "min": 1.0, "max": 2.0}},
                "marks": [{"color": "#D95F02", "text": "Clade"}],
                "bands": [{"fill": "#FEEBD2", "text": "#000000"}],
                "zones": [{"color": "#E7298A40", "from": 4280000119u32}],
                "bar_color": null,
                "series": [{"color": "#1B9E77"}],
            })
        );
    }
}
