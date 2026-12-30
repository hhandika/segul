//! Write a batch of charts into one directory.
//!
//! Used by the summary commands to write every chart that applies to their
//! output. A chart that cannot be built (for example, GC content for amino
//! acid data) is skipped with a warning, so one missing column does not stop
//! the rest.
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::fonts::PlotFonts;
use crate::spec::{PlotFormat, PlotSpec, PlotStyle};
use crate::typst::{TypstExporter, TypstOptions};

/// Renders charts to `<output_dir>/<prefix>_<name>.<ext>`.
pub struct PlotWriter<'a> {
    output_dir: &'a Path,
    prefix: Option<&'a str>,
    format: &'a PlotFormat,
    style: &'a PlotStyle,
    fonts: &'a PlotFonts,
    typst_options: TypstOptions,
}

impl<'a> PlotWriter<'a> {
    pub fn new(
        output_dir: &'a Path,
        prefix: Option<&'a str>,
        format: &'a PlotFormat,
        style: &'a PlotStyle,
        fonts: &'a PlotFonts,
    ) -> Self {
        Self {
            output_dir,
            prefix,
            format,
            style,
            fonts,
            typst_options: TypstOptions::default(),
        }
    }

    /// Sets the size, colors, and PDF standard of the charts.
    pub fn with_typst_options(mut self, options: TypstOptions) -> Self {
        self.typst_options = options;
        self
    }

    pub fn style(&self) -> &'a PlotStyle {
        self.style
    }

    /// Render one chart. Returns `None`, with a warning, when the chart
    /// cannot be built or written.
    pub fn write(&self, name: &str, spec: Result<PlotSpec>) -> Option<PathBuf> {
        let output = self.output_path(name);
        let mut options = self.typst_options.clone();
        if options.font_family.is_none() {
            options.font_family = self.fonts.family().map(str::to_string);
        }
        let result = spec.and_then(|spec| {
            TypstExporter::new(&spec)
                .with_options(options)
                .render(&output, self.format, self.fonts)
        });
        match result {
            Ok(()) => Some(output),
            Err(error) => {
                log::warn!("Skipped chart {}: {:#}", name, error);
                None
            }
        }
    }

    fn output_path(&self, name: &str) -> PathBuf {
        let file_name = match self.prefix {
            Some(prefix) => format!("{}_{}.{}", prefix, name, self.format.extension()),
            None => format!("{}.{}", name, self.format.extension()),
        };
        self.output_dir.join(file_name)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::spec::{ChartKind, Series};

    #[test]
    fn test_write_and_skip() {
        let dir = tempfile::TempDir::with_prefix("plot").unwrap();
        let output_dir = dir.path().join("plots");
        let style = PlotStyle::default();
        let fonts = PlotFonts::new();
        let format = PlotFormat::Typst;
        let writer = PlotWriter::new(&output_dir, Some("run"), &format, &style, &fonts);
        let mut spec = PlotSpec::new("t", ChartKind::Scatter, "x", "y");
        spec.series.push(Series::xy("s", vec![1.0], vec![1.0]));
        let path = writer.write("scatter", Ok(spec)).unwrap();
        assert_eq!(
            path,
            output_dir.join(format!("run_scatter.{}", format.extension()))
        );
        assert!(path.is_file());
        assert!(
            writer
                .write("broken", Err(anyhow::anyhow!("missing column")))
                .is_none()
        );
        assert!(
            !output_dir
                .join(format!("run_broken.{}", format.extension()))
                .exists()
        );
    }

    #[test]
    fn test_write_typst_source() {
        let dir = tempfile::TempDir::with_prefix("plot_typ").unwrap();
        let output_dir = dir.path().join("plots");
        let style = PlotStyle::default();
        let fonts = PlotFonts::new();
        let writer = PlotWriter::new(&output_dir, None, &PlotFormat::Typst, &style, &fonts);
        let mut spec = PlotSpec::new("t", ChartKind::Scatter, "x", "y");
        spec.series.push(Series::xy("s", vec![1.0], vec![1.0]));
        let path = writer.write("scatter", Ok(spec)).unwrap();
        assert_eq!(path, output_dir.join("scatter.typ"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("#segul-chart()")
        );
    }

    #[test]
    fn test_write_pdf() {
        let fonts = PlotFonts::system();
        if fonts.is_empty() {
            return;
        }
        let dir = tempfile::TempDir::with_prefix("plot_typ_pdf").unwrap();
        let output_dir = dir.path().join("plots");
        let style = PlotStyle::default();
        let writer = PlotWriter::new(&output_dir, Some("t"), &PlotFormat::Pdf, &style, &fonts);
        let mut spec = PlotSpec::new("t", ChartKind::Scatter, "x", "y");
        spec.series.push(Series::xy("s", vec![1.0], vec![1.0]));
        let path = writer.write("scatter", Ok(spec)).unwrap();
        assert_eq!(path, output_dir.join("t_scatter.pdf"));
        assert_eq!(&std::fs::read(&path).unwrap()[..5], b"%PDF-");
    }
}
