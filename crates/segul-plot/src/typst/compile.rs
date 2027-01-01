//! Embedded Typst compiler and PDF/SVG/PNG exporters (`typst` feature).
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration, Smart};
use typst::layout::Abs;
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::{LazyHash, Scalar};
use typst::visualize::{Image, ImageFormat, RasterImage, SvgImage, VectorFormat};
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::{Page, PagedDocument};
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards, Timestamp};
use typst_render::RenderOptions;
use typst_svg::SvgOptions;

use crate::fonts::{PlotFonts, TypstFontSet};
use crate::typst::markup::string;
use crate::typst::{
    TypstOptions, TypstPdfStandard, check_png_page, check_png_size, png_pixel_per_pt, png_size,
};

/// Name of the source that includes a file from disk.
const MAIN_FILE: &str = "segul-import.typ";
/// Compiles a memoized Typst result outlives without being used again.
const KEPT_COMPILES: usize = 3;

static LIBRARY: LazyLock<LazyHash<Library>> =
    LazyLock::new(|| LazyHash::new(<Library as LibraryExt>::default()));

/// Files Typst source may read, by path.
pub(crate) type TypstFiles = HashMap<String, Arc<[u8]>>;

struct PlotWorld {
    fonts: Arc<TypstFontSet>,
    main_id: FileId,
    source: Source,
    files: HashMap<String, Bytes>,
    folder: Option<SourceFolder>,
}

impl PlotWorld {
    fn new(source: &str, fonts: Arc<TypstFontSet>, files: &TypstFiles) -> Self {
        let vpath = VirtualPath::new("plot.typ").expect("Valid virtual path");
        let main_id = FileId::new(RootedPath::new(VirtualRoot::Project, vpath));
        let source = Source::new(main_id, source.to_string());
        Self {
            fonts,
            main_id,
            source,
            files: files
                .iter()
                .map(|(path, bytes)| (path.clone(), Bytes::new(Arc::clone(bytes))))
                .collect(),
            folder: None,
        }
    }

    // Bytes of a file other than the main source.
    fn read(&self, id: FileId) -> FileResult<Bytes> {
        if let VirtualRoot::Package(package) = id.root() {
            return Err(FileError::Other(Some(
                format!("Typst packages such as {package} are not supported").into(),
            )));
        }
        let path = id.vpath().get_without_slash();
        match (self.files.get(path), &self.folder) {
            (Some(bytes), _) => Ok(bytes.clone()),
            (None, Some(folder)) => folder.read(id),
            (None, None) => Err(FileError::NotFound(path.into())),
        }
    }
}

/// The folder a Typst file on disk may read from, and what it read. Nothing
/// outside the folder opens, not even through links.
pub(crate) struct SourceFolder {
    root: PathBuf,
    read: Mutex<HashMap<FileId, FileResult<Bytes>>>,
}

impl SourceFolder {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        let root =
            fs::canonicalize(root).with_context(|| format!("Failed reading {}", root.display()))?;
        Ok(Self {
            root,
            read: Mutex::new(HashMap::new()),
        })
    }

    // Each file is read once, so it stays the same while compiling.
    fn read(&self, id: FileId) -> FileResult<Bytes> {
        let mut read = self.read.lock().map_err(|_| FileError::Other(None))?;
        read.entry(id)
            .or_insert_with(|| {
                let path = self.path(id)?;
                fs::read(&path)
                    .map(Bytes::new)
                    .map_err(|err| FileError::from_io(err, &path))
            })
            .clone()
    }

    fn path(&self, id: FileId) -> FileResult<PathBuf> {
        let name = || PathBuf::from(id.vpath().get_without_slash());
        let path = id
            .vpath()
            .realize(&self.root)
            .map_err(|_| FileError::AccessDenied)?;
        let path = fs::canonicalize(&path).map_err(|err| match err.kind() {
            ErrorKind::NotFound => FileError::NotFound(name()),
            _ => FileError::from_io(err, &name()),
        })?;
        if !path.starts_with(&self.root) {
            return Err(FileError::AccessDenied);
        }
        Ok(path)
    }

    // Paths of the files that opened.
    fn files(&self, root: &Path) -> Vec<PathBuf> {
        let Ok(read) = self.read.lock() else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = read
            .iter()
            .filter(|(_, bytes)| bytes.is_ok())
            .filter_map(|(id, _)| id.vpath().realize(root).ok())
            .collect();
        files.sort();
        files
    }
}

impl World for PlotWorld {
    fn library(&self) -> &LazyHash<Library> {
        &LIBRARY
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.fonts.book
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main_id {
            return Ok(self.source.clone());
        }
        let bytes = self.read(id)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| FileError::InvalidUtf8)?;
        // A byte order mark is not part of the text.
        let text = text.trim_start_matches('\u{feff}');
        Ok(Source::new(id, text.to_string()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main_id {
            return Ok(Bytes::from_string(self.source.text().to_string()));
        }
        self.read(id)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}

pub(crate) fn compile_document(
    source: &str,
    fonts: &PlotFonts,
    requested_family: Option<&str>,
    files: &TypstFiles,
) -> Result<PagedDocument> {
    // Text in SVG images keeps its own font when it is installed.
    let font_set = if files.values().any(|bytes| has_svg_text(bytes)) {
        fonts.all_typst_fonts()?
    } else {
        fonts.typst_fonts(requested_family)?
    };
    compile_world(&PlotWorld::new(source, font_set, files))
}

/// Compiles the Typst file `name` in `dir` as it is, and returns it with the
/// files it read. Text takes `family` unless the file names a font.
pub(crate) fn compile_file(
    dir: &Path,
    name: &str,
    fonts: &PlotFonts,
    family: Option<&str>,
) -> Result<(PagedDocument, Vec<PathBuf>)> {
    let font = family
        .or(fonts.family())
        .map(|f| format!("#set text(font: {})\n", string(f)))
        .unwrap_or_default();
    let source = format!("{font}#include {}\n", string(&format!("/{name}")));
    let mut world = PlotWorld::new(&source, fonts.all_typst_fonts()?, &TypstFiles::new());
    let path = VirtualPath::new(MAIN_FILE).expect("Valid virtual path");
    world.main_id = FileId::new(RootedPath::new(VirtualRoot::Project, path));
    world.source = Source::new(world.main_id, source);
    world.folder = Some(SourceFolder::new(dir)?);
    let doc = compile_world(&world)?;
    let files = world.folder.as_ref().map(|f| f.files(dir));
    Ok((doc, files.unwrap_or_default()))
}

fn has_svg_text(bytes: &[u8]) -> bool {
    matches!(
        ImageFormat::detect(bytes),
        Some(ImageFormat::Vector(VectorFormat::Svg))
    ) && bytes.windows(5).any(|w| w == b"<text")
}

fn compile_world(world: &PlotWorld) -> Result<PagedDocument> {
    let warned = typst::compile::<PagedDocument>(world);
    // Keep results the last few compiles used, so editing one part of a
    // figure reuses the rest, and drop older ones so long-running apps do
    // not keep growing.
    typst::comemo::evict(KEPT_COMPILES);
    for warning in &warned.warnings {
        log::warn!("Typst warning: {}", format_diagnostic(world, warning));
    }
    match warned.output {
        Ok(doc) => Ok(doc),
        Err(errors) => {
            let messages: Vec<String> = errors
                .iter()
                .map(|diag| format_diagnostic(world, diag))
                .collect();
            bail!("Failed compiling Typst: {}", messages.join("; "))
        }
    }
}

/// Decodes an image and returns its width and height in pixels.
pub(crate) fn image_size(bytes: Arc<[u8]>) -> Result<(f64, f64)> {
    let bytes = Bytes::new(bytes);
    let image = match ImageFormat::detect(&bytes) {
        Some(ImageFormat::Raster(format)) => Image::plain(
            RasterImage::plain(bytes, format)
                .map_err(|e| anyhow!("Failed reading the image: {e}"))?,
        ),
        Some(ImageFormat::Vector(VectorFormat::Svg)) => {
            Image::plain(SvgImage::new(bytes).map_err(|_| anyhow!("Failed reading the SVG image"))?)
        }
        _ => bail!("Unsupported image format"),
    };
    Ok((image.width(), image.height()))
}

pub(crate) fn export_pdf(doc: &PagedDocument, options: &TypstOptions) -> Result<Vec<u8>> {
    let standards = match options.pdf_standard {
        TypstPdfStandard::Default => PdfStandards::default(),
        TypstPdfStandard::PdfA2b => PdfStandards::new(&[PdfStandard::A_2b])
            .map_err(|e| anyhow!("Invalid PDF/A-2b standard: {}", e.message()))?,
        TypstPdfStandard::PdfA3b => PdfStandards::new(&[PdfStandard::A_3b])
            .map_err(|e| anyhow!("Invalid PDF/A-3b standard: {}", e.message()))?,
    };
    let timestamp = match options.pdf_standard {
        TypstPdfStandard::Default => None,
        TypstPdfStandard::PdfA2b | TypstPdfStandard::PdfA3b => Some(current_utc_timestamp()),
    };
    let pdf_options = PdfOptions {
        ident: Smart::Auto,
        creator: Smart::Custom(Some(format!("segul-plot {}", env!("CARGO_PKG_VERSION")))),
        timestamp,
        standards,
        tagged: options.tagged_pdf,
        ..Default::default()
    };
    typst_pdf::pdf(doc, &pdf_options).map_err(|errors| {
        let messages: Vec<String> = errors.iter().map(|e| e.message.to_string()).collect();
        anyhow!("Failed exporting Typst PDF: {}", messages.join("; "))
    })
}

fn current_utc_timestamp() -> Timestamp {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3_600) as u8;
    let minute = ((rem % 3_600) / 60) as u8;
    let second = (rem % 60) as u8;
    let (year, month, day) = civil_from_days(days);
    let dt = Datetime::from_ymd_hms(year, month, day, hour, minute, second)
        .or_else(|| Datetime::from_ymd_hms(2026, 1, 1, 0, 0, 0))
        .expect("Valid fallback UTC datetime");
    Timestamp::new_utc(dt)
}

// Howard Hinnant's civil-from-days conversion (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u8, d as u8)
}

pub(crate) fn export_svg_page(page: &Page) -> String {
    typst_svg::svg(page, &SvgOptions::default())
}

pub(crate) fn export_svg_merged(doc: &PagedDocument, gap_pt: f64) -> String {
    typst_svg::svg_merged(doc, &SvgOptions::default(), Abs::pt(gap_pt.max(0.0)))
}

pub(crate) fn export_png_page(page: &Page, png_scale: f32) -> Result<Vec<u8>> {
    let size = page.frame.size();
    check_png_page(size.x.to_pt(), size.y.to_pt(), png_scale)?;
    let opts = render_options(png_scale);
    let pixmap = typst_render::render(page, &opts);
    pixmap.encode_png().context("Failed encoding PNG")
}

pub(crate) fn export_png_merged(
    doc: &PagedDocument,
    png_scale: f32,
    gap_pt: f64,
) -> Result<Vec<u8>> {
    if doc.pages().len() <= 1 {
        let page = doc
            .pages()
            .first()
            .context("Typst compilation produced no pages")?;
        return export_png_page(page, png_scale);
    }
    let (width_px, height_px) = merged_png_size(doc, png_scale, gap_pt);
    // Page images stay in memory beside the merged one, so count both.
    check_png_size(width_px, height_px.saturating_mul(2))?;
    let opts = render_options(png_scale);
    let pixmap = typst_render::render_merged(doc, &opts, Abs::pt(gap_pt.max(0.0)), None);
    pixmap.encode_png().context("Failed encoding PNG")
}

// Size of the image `typst_render::render_merged` draws.
fn merged_png_size(doc: &PagedDocument, png_scale: f32, gap_pt: f64) -> (u64, u64) {
    let pages: Vec<(u64, u64)> = doc
        .pages()
        .iter()
        .map(|page| {
            let size = page.frame.size();
            png_size(size.x.to_pt(), size.y.to_pt(), png_scale)
        })
        .collect();
    let gap = (gap_pt.max(0.0) * png_pixel_per_pt(png_scale)).round() as u64;
    let width = pages.iter().map(|p| p.0).max().unwrap_or(0);
    let height =
        pages.iter().map(|p| p.1).sum::<u64>() + gap * pages.len().saturating_sub(1) as u64;
    (width, height)
}

fn render_options(png_scale: f32) -> RenderOptions {
    RenderOptions {
        pixel_per_pt: Scalar::new(png_pixel_per_pt(png_scale)),
        render_bleed: false,
    }
}

fn format_diagnostic(world: &PlotWorld, diag: &SourceDiagnostic) -> String {
    if let Some(range) = world.range(diag.span)
        && let Some(id) = diag.span.id()
        && let Ok(source) = world.source(id)
        && let Some((line, col)) = source.lines().byte_to_line_column(range.start)
    {
        let file = if id == world.main_id {
            String::new()
        } else {
            format!("{} ", id.vpath().get_without_slash())
        };
        return format!("{file}line {}:{}: {}", line + 1, col + 1, diag.message);
    }
    diag.message.to_string()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::color::{CvdKind, Theme};
    use crate::spec::{BoxStats, ChartKind, HeatmapData, PlotFormat, PlotSpec, Series};
    use crate::typst::{
        TypstDocument, TypstDocumentMode, TypstExporter, TypstFigure, TypstPageLayout,
        TypstPageSize, compile_to_png,
    };

    fn test_fonts() -> PlotFonts {
        PlotFonts::system()
    }

    fn all_chart_specs() -> Vec<PlotSpec> {
        let mut scatter = PlotSpec::new("Scatter #1", ChartKind::Scatter, "x [bp]", "y ($)");
        scatter.series.push(Series::xy(
            "alpha",
            vec![1.0, 2.0, 3.0],
            vec![3.0, 1.0, 2.5],
        ));
        scatter
            .series
            .push(Series::xy("beta", vec![1.0, 2.5], vec![2.0, 2.8]));

        let mut line = PlotSpec::new("Line Band", ChartKind::Line, "pos", "depth");
        let mut s = Series::xy(
            "cov",
            vec![1.0, 2.0, 3.0, 4.0, 5.0],
            vec![10.0, 14.0, f64::NAN, 12.0, 16.0],
        );
        s.lower = Some(vec![7.0, 10.0, f64::NAN, 9.0, 12.0]);
        s.upper = Some(vec![13.0, 18.0, f64::NAN, 15.0, 20.0]);
        line.series.push(s);

        let mut bar = PlotSpec::new("Bars", ChartKind::Bar, "sample", "delta");
        bar.categories = vec![
            "Genus_species_specimen_001_long".into(),
            "sample_B".into(),
            "sample_C".into(),
        ];
        bar.series
            .push(Series::categorical("a", vec![5.0, -2.0, 3.0]));
        bar.series
            .push(Series::categorical("b", vec![3.0, f64::NAN, 4.0]));

        let mut stacked = PlotSpec::new("Stacked", ChartKind::StackedBar, "sample", "count");
        stacked.categories = vec!["s1".into(), "s2".into()];
        stacked
            .series
            .push(Series::categorical("a", vec![2.0, 4.0]));
        stacked
            .series
            .push(Series::categorical("b", vec![3.0, 1.0]));

        let mut hist = PlotSpec::new("Histogram", ChartKind::Histogram, "gc", "loci");
        hist.series
            .push(Series::histogram("gc", &[0.3, 0.4, 0.42, 0.55, 0.6], 4));

        let mut heatmap = PlotSpec::new("Heatmap", ChartKind::Heatmap, "col", "row");
        heatmap.heatmap = Some(
            HeatmapData::new(
                vec!["r1".into(), "r2".into()],
                vec!["c1".into(), "c2".into()],
                vec![0.0, 0.5, f64::NAN, 1.0],
            )
            .unwrap(),
        );
        heatmap.style.cvd = Some(CvdKind::Deuteranopia);

        let mut boxes = PlotSpec::new("Boxes", ChartKind::BoxPlot, "group", "len");
        boxes
            .boxes
            .push(BoxStats::from_values("g1", &[1.0, 2.0, 3.0, 4.0, 25.0]).unwrap());
        boxes
            .boxes
            .push(BoxStats::from_values("g2", &[2.0, 3.0, 3.5, 4.0]).unwrap());

        vec![scatter, line, bar, stacked, hist, heatmap, boxes]
    }

    #[test]
    fn test_compile_all_chart_kinds_to_pdf_svg_png() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        for spec in all_chart_specs() {
            let exporter = TypstExporter::new(&spec);
            let pdf = exporter.render_pdf(&fonts).unwrap();
            assert_eq!(&pdf[..5], b"%PDF-", "failed PDF for {:?}", spec.kind);

            let svg = exporter.render_svg(&fonts).unwrap();
            assert!(svg.contains("<svg"), "failed SVG for {:?}", spec.kind);

            let png = exporter.render_png(&fonts).unwrap();
            assert_eq!(
                &png[..8],
                b"\x89PNG\r\n\x1a\n",
                "failed PNG for {:?}",
                spec.kind
            );
        }
    }

    #[test]
    fn test_compile_empty_fonts_fails() {
        let spec = all_chart_specs().into_iter().next().unwrap();
        let fonts = PlotFonts::new();
        let exporter = TypstExporter::new(&spec);
        assert!(exporter.render_pdf(&fonts).is_err());
        assert!(exporter.render_svg(&fonts).is_err());
        assert!(exporter.render_png(&fonts).is_err());
    }

    #[test]
    fn test_compile_fragment_mode_and_pdf_a2b_dark_theme() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        let spec = &all_chart_specs()[0];
        let options = TypstOptions {
            mode: TypstDocumentMode::Fragment,
            theme: Theme::Dark,
            pdf_standard: TypstPdfStandard::PdfA2b,
            ..Default::default()
        };
        let pdf = TypstExporter::new(spec)
            .with_options(options)
            .render_pdf(&fonts)
            .unwrap();
        assert_eq!(&pdf[..5], b"%PDF-");
    }

    #[test]
    fn test_compile_multi_plot_document() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        let specs = all_chart_specs();
        let figures: Vec<TypstFigure> = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                TypstFigure::new(s)
                    .with_caption(format!("Panel {} [summary]", i + 1))
                    .with_label(format!("fig-{}", i + 1))
            })
            .collect();
        let layout = TypstPageLayout {
            page: TypstPageSize::A4,
            columns: 2,
            title: Some("SEGUL Summary Report".into()),
            subtitle: Some("All 7 chart kinds".into()),
            panel_labels: true,
            ..Default::default()
        };
        let doc = TypstDocument::new(figures).with_layout(layout);
        let pdf = doc.render_pdf(&fonts).unwrap();
        assert_eq!(&pdf[..5], b"%PDF-");

        let svg_pages = doc.render_svg_pages(&fonts).unwrap();
        assert!(!svg_pages.is_empty());
        assert!(svg_pages.iter().all(|s| s.contains("<svg")));

        let merged_svg = doc.render_svg_merged(&fonts, 12.0).unwrap();
        assert!(merged_svg.contains("<svg"));

        let png_pages = doc.render_png_pages(&fonts).unwrap();
        assert_eq!(png_pages.len(), svg_pages.len());
        assert_eq!(&png_pages[0][..8], b"\x89PNG\r\n\x1a\n");

        let dir = tempfile::TempDir::with_prefix("typst_doc").unwrap();
        let out_pdf = dir.path().join("report.pdf");
        doc.render(&out_pdf, &PlotFormat::Pdf, &fonts).unwrap();
        assert!(out_pdf.is_file());
    }

    #[test]
    fn test_figure_function_draws_in_figures() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        let mut source = String::new();
        let block = "#block(width: 90pt, height: 40pt)[\n#text(\"Tip\")\n]\n";
        crate::typst::markup::figure_function(&mut source, "segul-tree", block);
        source.push_str("#figure(scale(50%, reflow: true, segul-tree()), caption: [Tree])\n");
        let pages =
            crate::typst::compile_to_svg(&source, &fonts, &TypstOptions::default()).unwrap();
        assert_eq!(pages.len(), 1);
    }

    #[test]
    fn test_png_size_limits() {
        // 0.75 pt per pixel at scale 1.
        assert_eq!(png_size(75.0, 150.0, 1.0), (100, 200));
        assert_eq!(png_size(75.0, 150.0, 4.0), (400, 800));
        assert!(check_png_size(10_000, 10_000).is_ok());
        assert!(check_png_size(10_000, 10_001).is_err());
        assert!(check_png_size(100, 40_000).is_err());
    }

    #[test]
    fn test_png_too_large_fails_without_rendering() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        let source = "#set page(width: 400pt, height: 100000pt)\nTall";
        let err = compile_to_png(source, &fonts, &TypstOptions::default(), 4.0).unwrap_err();
        assert!(err.to_string().contains("too large for PNG"));
    }

    #[test]
    fn test_compile_png_dimensions_match_style() {
        let fonts = test_fonts();
        if fonts.is_empty() {
            return;
        }
        let spec = &all_chart_specs()[0];
        let png = TypstExporter::new(spec).render_png(&fonts).unwrap();
        // PNG IHDR stores big-endian width and height at byte offsets 16..24.
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        let expected_w = (spec.style.width as f32 * spec.style.png_scale).round() as u32;
        let expected_h = (spec.style.height as f32 * spec.style.png_scale).round() as u32;
        assert!((width as i32 - expected_w as i32).abs() <= 1);
        assert!((height as i32 - expected_h as i32).abs() <= 1);
    }
}
