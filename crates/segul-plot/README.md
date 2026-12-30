# segul-plot

Renderer-agnostic chart specifications, PDF, SVG, PNG, and Typst output, and accessible color palettes extracted from [SEGUL](https://www.segul.app/).

## Modules

- `color`: Categorical palettes (ColorBrewer Dark2/Set1/Set2/Paired, Okabe-Ito, Paul Tol), continuous colormaps (Viridis, Cividis, Magma, Inferno, Plasma, ColorBrewer sequential/diverging), WCAG 2.2 contrast helpers, CIELAB color differences, CVD simulation, and `ui::ChartTokens`.
- `spec`: `PlotSpec`, `PlotStyle`, `ChartKind`, `PlotFormat`, `Axis`, `Series`, `HeatmapData`, and `BoxStats`.
- `typst`: Self-contained `.typ` source generation (`TypstExporter`, `TypstDocument`, `TypstFigure`, `TypstOptions`, `TypstPageLayout`), shared markup helpers for other figures (`typst::markup`), plus embedded Typst compilation to PDF, SVG, and PNG when the `typst` feature is enabled.
- `fonts` *(feature `typst`)*: `PlotFonts` for text in charts and figures.
- `batch` *(feature `typst`)*: `PlotWriter` for writing batches of charts into a directory.

## Cargo Features

| Feature | Default | Provides                                             |
|---------|---------|------------------------------------------------------|
| `typst` | Yes     | PDF, SVG, and PNG output with the embedded compiler   |

Front ends that draw their own charts or only need color palettes, chart specs, and `.typ` source export can disable default features:

```toml
[dependencies]
segul-plot = { version = "0.25", default-features = false }
```

## Example

```rust
use segul_plot::spec::{ChartKind, PlotSpec, Series};
use segul_plot::typst::{TypstDocument, TypstExporter, TypstFigure, TypstPageLayout};

let mut spec = PlotSpec::new("Example", ChartKind::Scatter, "x", "y");
spec.series.push(Series::xy("points", vec![1.0, 2.0, 3.0], vec![2.0, 4.0, 3.0]));

// Self-contained .typ source (requires no extra features or fonts).
let typst_src = TypstExporter::new(&spec).to_typst().unwrap();
assert!(typst_src.contains("#segul-chart()"));

// Multi-plot figure grid document.
let doc = TypstDocument::new(vec![TypstFigure::new(&spec).with_caption("Scatter")])
    .with_layout(TypstPageLayout {
        columns: 2,
        panel_labels: true,
        ..Default::default()
    });
assert!(doc.to_typst().unwrap().contains("#grid("));
```

## License

MIT
