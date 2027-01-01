//! Draws Typst files from disk as images, to place them in a figure.
//!
//! The file is compiled alone, so its page rules, fonts, and names stay out
//! of the figure it is placed in. It may read files in its own folder, and
//! nothing else: packages are not downloaded.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::fonts::PlotFonts;
use crate::typst::compile;
use crate::typst::items::ImageAsset;

/// A page of a Typst file as an SVG image.
#[derive(Debug, Clone, PartialEq)]
pub struct TypstImport {
    pub image: ImageAsset,
    pub width_pt: f64,
    pub height_pt: f64,
    /// Pages in the file.
    pub page_count: usize,
    /// The file and every file it read.
    pub files: Vec<PathBuf>,
}

impl TypstImport {
    /// Draws `page` of the file at `path`, counting from 1. Text takes
    /// `family`, or the family of `fonts`, unless the file names a font.
    pub fn read(path: &Path, page: usize, fonts: &PlotFonts, family: Option<&str>) -> Result<Self> {
        let failed = || format!("Failed reading {}", path.display());
        let name = path.file_name().and_then(|n| n.to_str());
        let name = name.with_context(failed)?;
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        let (doc, files) = compile::compile_file(dir, name, fonts, family).with_context(failed)?;
        let page_count = doc.pages().len();
        let Some(drawn) = page.checked_sub(1).and_then(|i| doc.pages().get(i)) else {
            bail!("{} has no page {page}", path.display());
        };
        let size = drawn.frame.size();
        Ok(Self {
            image: ImageAsset::new(compile::export_svg_page(drawn).into_bytes())?,
            width_pt: size.x.to_pt(),
            height_pt: size.y.to_pt(),
            page_count,
            files,
        })
    }
}

#[cfg(test)]
mod test {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const DOT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
        <rect width=\"8\" height=\"8\" fill=\"#1b9e77\"/></svg>";

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn read(path: &Path, page: usize) -> Result<TypstImport> {
        TypstImport::read(path, page, &PlotFonts::system(), None)
    }

    fn error(path: &Path) -> String {
        format!("{:#}", read(path, 1).unwrap_err())
    }

    #[test]
    fn test_reads_its_folder() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "parts/style.typ", "#let size = 30pt");
        write(dir.path(), "dot.svg", DOT);
        write(dir.path(), "counts.csv", "a,b\n1,2\n");
        let path = write(
            dir.path(),
            "figure.typ",
            "#import \"parts/style.typ\": size\n\
             #set page(width: 100pt, height: 80pt, margin: 0pt)\n\
             #image(\"dot.svg\", width: size)#csv(\"counts.csv\").len()\n\
             #set page(width: 60pt)\nTwo",
        );
        let first = read(&path, 1).unwrap();
        assert_eq!((first.width_pt, first.height_pt), (100.0, 80.0));
        assert_eq!(first.page_count, 2);
        let mut files = vec![
            dir.path().join("counts.csv"),
            dir.path().join("dot.svg"),
            path.clone(),
            dir.path().join("parts").join("style.typ"),
        ];
        files.sort();
        assert_eq!(first.files, files);
        assert_eq!(read(&path, 2).unwrap().width_pt, 60.0);
        assert!(read(&path, 3).is_err());
        assert!(read(&path, 0).is_err());
    }

    #[test]
    fn test_sees_changed_files() {
        let dir = TempDir::new().unwrap();
        let path = write(
            dir.path(),
            "a.typ",
            "#import \"b.typ\": w\n#set page(width: w)\nA",
        );
        write(dir.path(), "b.typ", "#let w = 200pt");
        assert_eq!(read(&path, 1).unwrap().width_pt, 200.0);
        write(dir.path(), "b.typ", "#let w = 300pt");
        assert_eq!(read(&path, 1).unwrap().width_pt, 300.0);
    }

    #[test]
    fn test_stays_in_its_folder() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "secret.txt", "secret");
        let path = write(dir.path(), "in/figure.typ", "#read(\"../secret.txt\")");
        assert!(read(&path, 1).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("in").join("link.txt");
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), link).unwrap();
            let path = write(dir.path(), "in/linked.typ", "#read(\"link.txt\")");
            assert!(error(&path).contains("access denied"), "{}", error(&path));
        }
    }

    #[test]
    fn test_errors_name_the_cause() {
        let dir = TempDir::new().unwrap();
        let package = "#import \"@preview/cetz:0.3.0\"";
        let path = write(dir.path(), "package.typ", package);
        assert!(error(&path).contains("not supported"), "{}", error(&path));
        let path = write(dir.path(), "missing.typ", "A\n#image(\"plot.svg\")");
        assert!(error(&path).contains("plot.svg"), "{}", error(&path));
        assert!(
            error(&path).contains("missing.typ line 2:"),
            "{}",
            error(&path)
        );
    }
}
