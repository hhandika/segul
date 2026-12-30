# SEGUL <img src="https://raw.githubusercontent.com/hhandika/segui/main/assets/launcher/iconDesktop.png" alt="segul logo" align="right" width="150"/>

![Segul-Tests](https://github.com/hhandika/segul/workflows/Segul-Tests/badge.svg)
[![Crate-IO](https://img.shields.io/crates/v/segul)](https://crates.io/crates/segul)
[![Crate-IO-Core](https://img.shields.io/crates/v/segul-core?label=segul-core)](https://crates.io/crates/segul-core)
[![GH-Release](https://img.shields.io/github/v/tag/hhandika/segul?label=gh-releases&color=purple)](https://github.com/hhandika/segul/releases)
[![install with bioconda](https://img.shields.io/badge/install%20with-bioconda-brightgreen.svg)](http://bioconda.github.io/recipes/segul/README.html)
![Conda Version](https://img.shields.io/conda/vn/bioconda/segul?label=bioconda&color=brightgreen)
![Crates-Download](https://img.shields.io/crates/d/segul?color=orange&label=crates.io-downloads)
![GitHub Downloads (all assets, all releases)](https://img.shields.io/github/downloads/hhandika/segul/total?label=gh-download&color=purple)
![Pepy Total Downloads](https://img.shields.io/pepy/dt/pysegul?label=pypi-download&color=blue)
![Conda Downloads](https://img.shields.io/conda/dn/bioconda/segul?label=bioconda-download&color=brightgreen)
![last-commit](https://img.shields.io/github/last-commit/hhandika/segul)
![License](https://img.shields.io/github/license/hhandika/segul)
![GitHub top language](https://img.shields.io/github/languages/top/hhandika/segul)

SEGUL simplifies complex, tedious, and error-prone data wrangling and summarization for genomics and Sanger datasets. We develop it to be easy for beginners while providing advanced features for experienced users. SEGUL is also a high performance and memory efficient genomic tool. In our tests, it consistently offers a faster and more efficient (low memory footprint) alternative to existing applications for various genomic tasks ([see benchmark](https://segul.app/docs/cli_gui/#performance)).

SEGUL runs on many software platforms, from mobile devices and personal computers to high-performance computing clusters. It is available as a command-line interface (CLI), a graphical user interface (GUI) application, and a Rust library and Python package (see platform support [below](#installation)). SEGUL is part of [our ongoing effort](https://www.hhandika.com/software) to ensure that genomic software is accessible to everyone, regardless of their bioinformatic skills and computing resources.

Learn more about SEGUL in the [documentation](https://segul.app/docs/intro/). We welcome feedback if you find any issues, difficulties or have ideas to improve the app and its documentation (details [below](#contribution)).

## Citation

> Handika, H., and J. A. Esselstyn. 2024. SEGUL: Ultrafast, memory-efficient and mobile-friendly software for manipulating and summarizing phylogenomic datasets. _Molecular Ecology Resources_. [https://doi.org/10.1111/1755-0998.13964](https://doi.org/10.1111/1755-0998.13964).

## Essential Links

- **App Documentation**: [EN](https://segul.app/docs/intro/)
- **API Documentation:** [Rust](https://docs.rs/segul/) • [Python](https://segul.app/docs/api-usage/python/intro/)
- **GUI:** [Source code](https://github.com/hhandika/segui) • [Installation](https://segul.app/docs/installation/install_gui/) • [App Store](https://apps.apple.com/us/app/segui/id6447999874?itsct=apps_box_badge&itscg=30200) • [Google Play](https://play.google.com/store/apps/details?id=com.hhandika.segui&pcampaignid=pcampaignidMKT-Other-global-all-co-prtnr-py-PartBadge-Mar2515-1) • [Snap Store](https://snapcraft.io/segui) • [Microsoft Store](https://apps.microsoft.com/detail/SEGUI/9NP1BQ6FW9PW?mode=direct)
- **CLI:** [Downloads](https://github.com/hhandika/segul/releases) • [Docs](https://segul.app/docs/installation/install_cli/#pre-compiled-binary)
- **AI Agents (MCP):** [Setup & Privacy Guide](https://segul.app/docs/agent-usage/intro/) • [Crate README](crates/segul-mcp/README.md)
- **Bioconda (CLI):** [Package](https://anaconda.org/bioconda/segul) • [Docs](https://segul.app/docs/installation/install_cli/#conda)
- **Python package:** [Source code](https://github.com/hhandika/pysegul) • [PyPI](https://pypi.org/project/pysegul/) • [Docs](https://segul.app/docs/api-usage/python/intro/)

## Installation

### GUI Version

#### Desktop

<a href="https://apps.microsoft.com/detail/SEGUI/9NP1BQ6FW9PW?mode=direct"><img alt="Get it from Microsoft" src="https://get.microsoft.com/images/en-us%20dark.svg" height="48"></a>
<a href="https://apps.apple.com/us/app/segui/id6447999874?mt=12&itsct=apps_box_badge&itscg=30200"><img alt="Download on the Mac App Store" src="https://tools.applemediaservices.com/api/badges/download-on-the-mac-app-store/black/en-us?size=250x83&amp;releaseDate=1716076800" height="48"></a>
<a href="https://snapcraft.io/segui"><img alt="Get it from the Snap Store" src="https://snapcraft.io/static/images/badges/en/snap-store-black.svg" height="48"></a>

#### Mobile

<a href="https://apps.apple.com/us/app/segui/id6447999874?itsct=apps_box_badge&itscg=30200"><img alt="Download on the App Store" src="https://tools.applemediaservices.com/api/badges/download-on-the-app-store/black/en-us?size=250x83&amp;releaseDate=1716076800" height="48"></a>
<a href="https://play.google.com/store/apps/details?id=com.hhandika.segui&pcampaignid=pcampaignidMKT-Other-global-all-co-prtnr-py-PartBadge-Mar2515-1"><img alt="Get it on Google Play" src="https://play.google.com/intl/en_us/badges/static/images/badges/en_badge_web_generic.png" height="71"></a>

Learn more about device requirements and GUI app installation in the [documentation](https://segul.app/docs/installation/install_gui/).

### CLI Version

The CLI app may work in any Rust-supported [platform](https://doc.rust-lang.org/nightly/rustc/platform-support.html). However, we only tested and officially support the following platforms:

- Linux
- MacOS
- Windows
- Windows Subsystem for Linux (WSL)

> **Notes**: SEGUL v0.23.2 adds support for Windows on ARM64 architecture, bringing full support for both x86_64 and ARM64 architectures on Windows, Linux, and MacOS.

#### Quick Install

On Linux and macOS, install the latest release with one command:

```bash
curl -fsSL https://segul.app/install.sh | sh
```

On Windows, install it from PowerShell:

```powershell
irm https://segul.app/install.ps1 | iex
```

The scripts pick the right binary for your system and install it to `~/.local/bin` without administrator access. The Windows script also adds that folder to your user `PATH`. See the [installer options](https://segul.app/docs/installation/install_cli/#installer-script).

#### CLI Installation Methods

- Pre-compiled binaries: [[Releases]](https://github.com/hhandika/segul/releases) [[Docs]](https://segul.app/docs/installation/install_cli/#pre-compiled-binary)
- Bioconda: [[Package]](https://anaconda.org/bioconda/segul) [[Docs]](https://segul.app/docs/installation/install_cli/#conda)
- Package manager: [[Docs]](https://segul.app/docs/installation/install_cli/#cargo)
- From source: [[Docs]](https://segul.app/docs/installation/install_cli/#source-code)
- Beta version: [[Docs]](https://segul.app/docs/installation/install_cli/#source-code)

### API version

The API version is available for Rust and other programming languages. For Rust users, you can install it via Cargo:

```bash
cargo add segul
```

#### Python

We provide binding for Python (called [pysegul](https://pypi.org/project/pysegul/)). Use SEGUL just like any other Python package:

```python
pip install pysegul
```

Learn more about using SEGUL API in the [documentation](https://segul.app/docs/api-usage/python/intro/).

## What's New in SEGUL 0.25.0

### New Features 🚀

- `segul view align`: an interactive terminal alignment viewer for one or many alignments, with light and colorblind-safe themes. It detects DNA or amino acids and opens large FASTA files quickly. Tested on the concatenated Esselstyn et al. (2021) dataset (102 taxa, 5.4 million sites).
- `segul view summary`: browse alignment, distance, and read summary reports in the terminal with sortable tables, bar charts, histograms, and heatmaps.
- Summary commands write PNG, SVG, PDF, or Typst charts with `--plot`, using colorblind-safe palettes.
- `segul align summary` and `segul align distance` also write JSON reports with every statistic of the run.
- Improved `segul read summary`:
  - Adds read length median, SD, and N50, Q20 and Q30 bases, and per-read mean quality.
  - Complete mode adds per-position quality and N content, length, quality, and GC distributions, duplication, overrepresented sequences, and adapter content.
  - Detects the quality offset from the reads and supports quality scores above 'J', such as PacBio HiFi.
  - Recognizes gzip and BGZF FASTQ files from their content, regardless of extension.

### Performance ⚡

- `segul read summary` reads each file once and uses all cores. On a 2-million-read file, complete mode went from 8.5 s to 0.3 s for plain FASTQ and from 9.3 s to 0.9 s for gzip. Tested on AMD Ryzen 9 5900X with 12/24 cores/threads and 64 GB RAM running Ubuntu 26.04.1 LTS.

### Breaking Changes ⚠️

- Malformed FASTQ records now stop the run with the file name and read number instead of being skipped.
- Library users: `FastqMappedRead` and `FastqSummary::summarize_map` are removed. Per-position statistics are in `SampleReadReport::positions`.
- Library users: code that builds `AlignSummaryFiles`, `ReadSummaryFiles`, or `DistanceFiles` directly must set the new `report` (and `distributions`) fields.
- Library users: `SeqReadFmt` no longer decides decompression. It is detected from the file content.

### Bug Fixes 🐛

- Fix a missing `-i` input file on Windows reporting "Empty folders!" instead of naming the file.

Read more in [What's new](https://segul.app/docs/intro/#whats-new) in the documentation, or see the [release notes](CHANGELOG.md) for full details.

## Supported File Formats

Sequence formats:

1. NEXUS
2. Relaxed PHYLIP
3. FASTA
4. FASTQ (gzipped and uncompressed)
5. Multiple Alignment Format (MAF), including gzipped files
6. Variant Call Format (VCF) (In development)

All formats are supported in interleave and sequential versions. The app supports DNA and amino acid sequences, except for FASTQ, and MAF. VCF support is in development.

Alignment partition formats:

1. RaXML
2. NEXUS

The NEXUS partition can be written as a charset block embedded in NEXUS formatted sequences or a separate file.

## Features

[Feature guides](https://segul.app/docs/features/) · [Alignments](https://segul.app/docs/features/alignments/) · [Genomics](https://segul.app/docs/features/genomics/) · [Sequences](https://segul.app/docs/features/sequences/) · [Trees](https://segul.app/docs/features/trees/)

[File viewers](https://segul.app/docs/features/viewers/) · [Alignment](https://segul.app/docs/features/viewers/alignment/) · [MAF](https://segul.app/docs/features/viewers/maf/) · [Trees and tanglegrams](https://segul.app/docs/features/viewers/tree/) · [Reports](https://segul.app/docs/features/viewers/reports/) · [Tables](https://segul.app/docs/features/viewers/tables/)

> **NOTES**: To try beta features, follow the [installation instruction](https://segul.app/docs/installation/install_cli/#source-code) for the beta version.

| Features                       | Supported Input Formats | Guideline Quick Links                                                                                                                                                                                        |
| ------------------------------ | ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| [Alignment concatenation](https://segul.app/docs/features/alignments/#alignment-concatenation) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-concat/) / [GUI](https://segul.app/docs/gui-usage/align-concat/) / [Python](https://segul.app/docs/api-usage/python/align_concat/)                     |
| [Alignment conversion](https://segul.app/docs/features/alignments/#alignment-conversion) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-convert/) / [GUI](https://segul.app/docs/gui-usage/align-convert/) / [Python](https://segul.app/docs/api-usage/python/align_convert/)                  |
| [Alignment filtering](https://segul.app/docs/features/alignments/#alignment-filtering) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-filter/) / [GUI](https://segul.app/docs/gui-usage/align-filter/) / [Python](https://segul.app/docs/api-usage/python/align_filter/)                     |
| [Alignment splitting](https://segul.app/docs/features/alignments/#alignment-splitting) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-split/) / [GUI](https://segul.app/docs/gui-usage/align-split/) / [Python](https://segul.app/docs/api-usage/python/align_split/)                        |
| [Alignment partition conversion](https://segul.app/docs/features/alignments/#alignment-partition-conversion) | RaXML, NEXUS            | [CLI](https://segul.app/docs/cli-usage/align-partition/) / [GUI](https://segul.app/docs/gui-usage/align-partition/) / [Python](https://segul.app/docs/api-usage/python/align_partition/)            |
| [Alignment summary statistics](https://segul.app/docs/features/alignments/#alignment-summary) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-summary/) / [GUI](https://segul.app/docs/gui-usage/align-summary/) / [Python](https://segul.app/docs/api-usage/python/align_summary/)                  |
| [Alignment trimming](https://segul.app/docs/features/alignments/#alignment-trimming) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-trim/) / [GUI](https://segul.app/docs/gui-usage/align-trim/) / [Python](https://segul.app/docs/api-usage/python/align_trim/)                           |
| [Alignment unaligning](https://segul.app/docs/features/alignments/#alignment-unalignment) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-unalign/) / [GUI](https://segul.app/docs/gui-usage/align-unalign/) / [Python](https://segul.app/docs/api-usage/python/align_unalign/)                  |
| [Alignment viewer](https://segul.app/docs/features/viewers/alignment/) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/view-align/) / [GUI](https://segul.app/docs/gui-usage/viewer-alignment/)                                                                                        |
| [Genetic distance](https://segul.app/docs/features/alignments/#alignment-distance) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/align-distance/) / [GUI](https://segul.app/docs/gui-usage/align-distance/) / [Python](https://segul.app/docs/api-usage/python/align_distance/)               |
| [Genomic read summary](https://segul.app/docs/features/genomics/#read-summary) | FASTQ                   | [CLI](https://segul.app/docs/cli-usage/read-summary/) / [GUI](https://segul.app/docs/gui-usage/read-summary/) / [Python](https://segul.app/docs/api-usage/python/read_summary/)                     |
| [Genomic contig summary](https://segul.app/docs/features/genomics/#contig-summary) | FASTA (contigs)         | [CLI](https://segul.app/docs/cli-usage/contig-summary/) / [GUI](https://segul.app/docs/gui-usage/contig-summary/) / [Python](https://segul.app/docs/api-usage/python/contig_summary/)               |
| [Multiple alignment conversion](https://segul.app/docs/features/genomics/#maf-conversion) | MAF, BED                | [CLI](https://segul.app/docs/cli-usage/maf-convert/) / [GUI](https://segul.app/docs/gui-usage/maf-convert/) / [Python](https://segul.app/docs/api-usage/python/maf/)                                |
| [Multiple alignment summary](https://segul.app/docs/features/genomics/#maf-summary) | MAF                     | [CLI](https://segul.app/docs/cli-usage/maf-summary/) / [GUI](https://segul.app/docs/gui-usage/maf-summary/) / [Python](https://segul.app/docs/api-usage/python/maf/)                                |
| [Sequence addition](https://segul.app/docs/features/sequences/#sequence-addition) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-add/) / [GUI](https://segul.app/docs/gui-usage/sequence-add/) / [Python](https://segul.app/docs/api-usage/python/sequence_addition/)                |
| [Sequence extraction](https://segul.app/docs/features/sequences/#sequence-extraction) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-extract/) / [GUI](https://segul.app/docs/gui-usage/sequence-extract/) / [Python](https://segul.app/docs/api-usage/python/sequence_extract/)         |
| [Sequence filtering](https://segul.app/docs/features/sequences/#sequence-filtering) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-filter/) / [GUI](https://segul.app/docs/gui-usage/sequence-filter/) / [Python](https://segul.app/docs/api-usage/python/sequence_filter/)            |
| [Sequence ID extraction](https://segul.app/docs/features/sequences/#sequence-id-extraction) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-id/) / [GUI](https://segul.app/docs/gui-usage/sequence-id/) / [Python](https://segul.app/docs/api-usage/python/sequence_id/)                        |
| [Sequence ID mapping](https://segul.app/docs/features/sequences/#sequence-id-mapping) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-map/) / [GUI](https://segul.app/docs/gui-usage/sequence-id-map/) / [Python](https://segul.app/docs/api-usage/python/sequence_id/)                   |
| [Sequence ID renaming](https://segul.app/docs/features/sequences/#sequence-id-renaming) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-rename/) / [GUI](https://segul.app/docs/gui-usage/sequence-rename/) / [Python](https://segul.app/docs/api-usage/python/sequence_rename/)            |
| [Sequence removal](https://segul.app/docs/features/sequences/#sequence-removal) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-remove/) / [GUI](https://segul.app/docs/gui-usage/sequence-remove/) / [Python](https://segul.app/docs/api-usage/python/sequence_remove/)            |
| [Sequence translation](https://segul.app/docs/features/sequences/#sequence-translation) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-translate/) / [GUI](https://segul.app/docs/gui-usage/sequence-translate/) / [Python](https://segul.app/docs/api-usage/python/sequence_translation/) |
| [Sequence transposition](https://segul.app/docs/features/sequences/#sequence-transposition) | FASTA, NEXUS, PHYLIP    | [CLI](https://segul.app/docs/cli-usage/sequence-transpose/) / [GUI](https://segul.app/docs/gui-usage/sequence-transpose/) / [Python](https://segul.app/docs/api-usage/python/sequence_transpose/)   |
| [Summary report viewer](https://segul.app/docs/features/viewers/reports/) | JSON reports            | [CLI](https://segul.app/docs/cli-usage/view-summary/) / [GUI](https://segul.app/docs/gui-usage/viewer-summary-reports/) / [Python](https://segul.app/docs/api-usage/python/plots_reports/)          |

## Contribution

We welcome any contribution, from issue reporting and ideas to improve the app and documentation to code contribution. For ideas and issue reporting, please post on [the Github issues page](https://github.com/hhandika/segul/issues). For code contribution, please fork the repository and send pull requests to this repository.

## Acknowledgments

We thank Andre E. Moncrieff, Austin S. Chipps, Carl R. Hutter, Darwin Morales-Martínez, Diego J. Elias, Giovani Hernández-Canchola, Glaucia C. Del-Rio, Roberta C. Canton, Samantha L. Rutledge, Sarin Tiatragul, and Spenser J. Babb-Biernacki for their valuable feedback on the application and its documentation. We are grateful to Spenser J. Babb-Biernacki for suggesting the expansion of the SEGUL acronym. Financial support was provided by the National Science Foundation ([DEB-1754393](https://www.nsf.gov/awardsearch/showAward?AWD_ID=1754393) and [DEB-2244754](https://www.nsf.gov/awardsearch/showAward?AWD_ID=2244754)) and the Alfred L. Gardner and Mark S. Hafner Mammalogy Fund. Several features of SEGUL are inspired by [Phyluce](https://phyluce.readthedocs.io/en/latest/), [AMAS](https://github.com/marekborowiec/AMAS), [goalign](https://github.com/evolbioinfo/goalign), and [FrogCap](https://github.com/chutter/FrogCap-Sequence-Capture). Additionally, SEGUL benefited greatly from excellent open-source libraries, particularly those provided by the Rust and Flutter programming communities.
