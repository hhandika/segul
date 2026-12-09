# segul-plot

Renderer-agnostic chart specifications, SVG/PNG/PDF rendering, and accessible color palettes extracted from [SEGUL](https://www.segul.app/).

## Modules

- `color`: Categorical palettes (ColorBrewer Dark2/Set1/Set2/Paired, Okabe-Ito, Paul Tol), continuous colormaps (Viridis, Cividis, Magma, Inferno, Plasma, ColorBrewer sequential/diverging), WCAG 2.2 contrast helpers, CIELAB color differences, CVD simulation, and `ui::ChartTokens`.
- `spec`: `PlotSpec`, `PlotStyle`, `ChartKind`, `PlotFormat`, `Axis`, `Series`, `HeatmapData`, and `BoxStats`.
- `fonts` *(feature `render`)*: `PlotFonts` for PNG and PDF text rendering.
- `render` *(feature `render`)*: `PlotRenderer` for SVG, PNG, and PDF (`pdf` feature) output.
- `batch` *(feature `render`)*: `PlotWriter` for writing batches of charts into a directory.

## Cargo Features

| Feature  | Default | Provides                                                |
|----------|---------|---------------------------------------------------------|
| `render` | Yes     | SVG/PNG rendering (`plotters`, `resvg`, `usvg`, `log`)  |
| `pdf`    | No      | PDF output via `svg2pdf` (implies `render`)             |

Front ends that draw their own charts or only need color palettes and chart specs can disable default features:

```toml
[dependencies]
segul-plot = { version = "0.25", default-features = false }
```

## Example

```rust
use segul_plot::fonts::PlotFonts;
use segul_plot::render::PlotRenderer;
use segul_plot::spec::{ChartKind, PlotFormat, PlotSpec, Series};

let mut spec = PlotSpec::new("Example", ChartKind::Scatter, "x", "y");
spec.series.push(Series::xy("points", vec![1.0, 2.0, 3.0], vec![2.0, 4.0, 3.0]));
let fonts = PlotFonts::new();
let svg = PlotRenderer::new(&spec, &fonts)
    .render_bytes(&PlotFormat::Svg)
    .unwrap();
assert!(String::from_utf8(svg).unwrap().contains("<svg"));
```

## License

MIT
