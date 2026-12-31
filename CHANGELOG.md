# Release Notes

## v1.0.0 (Unreleased)

New Features:

- Phylogenetic tree inference, summary tree annotation, pairwise tree distances, tip renaming, and weak-branch collapsing.
- Interactive terminal tree viewer with side-by-side tree comparison and geologic timescales.
- Interactive terminal MAF alignment viewer.
- Alignment viewer updates: partition navigation, live DNA translation, interactive editing with undo/redo, and overview graphs of site occupancy, variable sites, Shannon entropy, GC content, ambiguous residues, missing data, and stop codons, with totals for the whole alignment.
- Mean Shannon entropy, complete sites, and ambiguous residues in alignment summaries.
- Shortest, longest, mean, and median locus length of each taxon in alignment summaries, without gaps and missing data.
- Summary viewer updates: contig and tree report support, plus cohort views and quality checks for read reports.
- Reports for every task that record how to rerun it, with SHA-256 checksums of input and output files, reruns from a report, batch runs, and ready-to-use Methods text.
- History of past runs with `segul history list`, cleared with `segul history clear`. It keeps the path to each report and its run time, never the report itself. Turn it off with `--no-history` or `SEGUL_HISTORY=off`, or move it with `SEGUL_HISTORY_DIR`.
- Estimate run times from past runs in the library.
- Expanded read summary metrics, automatic paired-end matching, cohort summaries, and technology-specific quality profiles.
- More accurate duplicate read percentages in read summaries, estimated from every read.
- Custom adapter and contaminant lists in read summaries.
- Overrepresented sequences now show matched known sequences, with its strand, overlap, and mismatches.
- Contig summary JSON reports and expanded CSV statistics.
- L50, L90, auN, length quartiles, and N per 100 kb in contig summaries, and a minimum contig length with `--min-length`.
- Support for combined summaries and plots in per-locus alignment summaries.
- Expanded partition support for merged, multi-range, and strided codon partitions, plus automatic format detection.
- Run SEGUL tasks from AI assistants.
- Download reads, genome assemblies, and sequences from GenBank and ENA by accession with `segul download`.
- Download multi-genome alignments (MAF) from UCSC with `segul download maf`, for a whole genome or chosen chromosomes.
- Search GenBank and ENA, look up accessions, and suggest organism names.
- Reports for figures exported from the SEGUI composer. `segul run` draws the figure again, and `segul report verify` checks its files.
- Colors in figure recipes and reports are hex codes.
- Give a composed figure the look of another one, from its report or recipe, in the library.
- PDF and Typst charts with `--plot-format`, PNG resolution with `--plot-dpi`, and archival PDF with `--plot-archival`.
- Text, lines, shapes, images, and panel borders in composed figures.
- Pages of composed figures that fit their panels.
- Separate top, bottom, left, and right margins in composed figures.
- Long axis labels of charts stay on one line and shrink to fit. Labels that are still too close are skipped.
- Text size, direction, bold and italic styles, and bar width for clade labels, plus bold and italic legend text, in tree figures.
- Silhouettes, such as those of PhyloPic, in composed figures and before or after the tip names of tree figures. Figure recipes keep the drawing with its license and credit, so figures can be drawn again offline.
- Silhouettes above, below, or on a node of tree figures, or beside every tip of a clade, with their own opacity. Drawings from files are credited apart from those of PhyloPic.
- Circular and fan-shaped tree figures, with silhouettes, timescale rings, and names that shrink to fit.
- Geologic timescale under dated trees in tree figures.
- Color and width of single lines between two trees drawn side by side.
- Group neighboring tips that share the start of their names, such as a species, under one label, with an optional band that fades from the bar toward the tips.

Performance:

- Smaller release binaries, by leaving out debug symbols. Build with `--profile debugging` for readable backtraces.
- Faster sequence, alignment, and contig processing on large and multi-locus datasets.
- Faster sequence ID mapping.
- Faster neighbor joining and BIONJ trees from DNA alignments, using less memory.
- Faster pairwise distances from DNA alignments.
- Faster tasks with many input or output files, by writing `report.json` sooner.
- Faster writing of many output files to one folder.
- Read summaries use less memory at the same speed.
- Read summaries of a few large files no longer slow down at random, by sharing threads evenly between files.
- Alignment, contig, read, and distance summaries use less memory when writing `report.json`.
- Faster all-vs-all tree distances that use about a tenth of the memory and accept up to about 31,600 trees instead of 10,000, when the trees share the same taxa and `--long` is off.
- Smaller `report.json` files that open faster, mostly in per-locus alignment summaries. Each list entry takes one line, and `per_locus` keeps only the counts of each taxon. Proportions and counts of each character are in the `per_locus` tables.

Breaking Changes:

- Standardize alignment summary CSV column names and write per-locus tables to a subfolder.
- Default read summaries to complete mode, rename the previous default mode to basic, and rename the summary CSV output.
- GC and AT content in alignment summaries are now shares of A, C, G, and T, not of all characters, so gaps no longer lower them.
- The alignment viewer ignores ambiguity codes when counting variable sites, as alignment summaries do.
- `WindowStat`, `Sites`, `SiteSummary`, `AlignOverview`, `LocusReport`, `TaxonReport`, and `TaxonRecords` have new fields; struct literals need them.
- Keep codon ranges and subset names as written when reading partitions.
- Library tasks that write a report now also return where the report was saved.
- `ReportContext` and `RerunOptions` have a new `history` field; struct literals need it or `..Default::default()`.
- `CladeLabelStyle` has a new `shade` field; struct literals need it or `..CladeLabelStyle::default()`.
- `PageItem` and `CladeMarkKind` have a new `Silhouette` variant, and `TreeScene` and `CladePlacement` have new fields for silhouettes; exhaustive matches and struct literals need them.
- `PageSize` of composed figures has a new `Fit` variant; exhaustive matches need it.
- Charts look different, as Typst now draws them all, like figures in SEGUI. PNG charts are 300 dpi, and SVG charts need a font.
- Remove `PlotRenderer`, `PlotBackend`, and the `render` and `pdf` features of `segul-plot`, and the `pdf` and `typst` features of `segul-core`. The `plot` feature of `segul-core` now writes every format.
- `margin_mm` of `CompositionLayout` and `PageStyle` is now a `PageMargins`, with a value for each side. Convert a number with `.into()`.
- `Rgb` is hex text in JSON instead of `r`, `g`, and `b`. Reading accepts both.
- `TaskKind` and `TaskParameters` have a new `FigureCompose` variant; exhaustive matches need it.
- `TreeFigureStyle` has new `timescale` and `shape` fields; struct literals need them or `..TreeFigureStyle::default()`.

Bug Fixes:

- N50, N75, and N90 of contigs no longer round the target length down, which could report a value one contig too long.
- Draw charts with shaded ranges, such as read quality by position, in composed figures.
- End the axis of tree figures at the tips when node bars reach past them.
- Fix alignment summary issues with invalid intervals and per-locus taxon ordering.
- Keep dots in locus names and prefixes when naming alignment summary and distance files. Loci such as `uce.1` and `uce.2`, or a prefix such as `v1.0`, no longer point to the same file.
- Stop per-locus summaries and distances before writing anything when two alignments have the same name.
- Quote names with commas in alignment summary tables.
- Fix read summary quality score rounding, compressed FASTQ sample naming, and counts of bases other than A, C, G, T, and N.
- Fix contig summaries of empty files, the length standard deviation of single contigs, and chart labels.
- Fix automatic reading frame detection for sequences ending in a stop codon.
- Record the full run time of partition conversions in `report.json`, which was close to zero.
- Fix alignment splitting order and range checks for merged and strided partitions.
- Stop with an error naming the file, instead of crashing, when an output file already exists, such as when rerunning into the same folder and prefix.
- Never overwrite existing output files. Distance, trimming, MAF summary, tree, and batch tables, tree files, and filtered copies now stop with the same error as other outputs. Reports and plots are still updated in place.
- Stop with an error when alignment distance cannot save a per-locus matrix.
- Exit with a normal error code instead of aborting when a file is malformed.
- Show why a FASTA, NEXUS, or PHYLIP file cannot be opened in the alignment viewer.

## v0.25.0 - 2026-11-09

New Features:

- Interactive terminal alignment viewer for DNA and amino acid alignments.
- Interactive terminal viewer for alignment, distance, and read summary reports.
- Export PNG and SVG charts directly from summary commands.
- JSON reports for alignment summaries and genetic distances.
- Expanded read summary metrics, automatic quality-offset detection (including long-read quality scores), and complete-mode QC checks.
- Automatic detection of compressed FASTQ files and clearer error reporting for malformed records.

Performance:

- Parallel read summaries run 10–28× faster in complete mode while keeping memory around 214 MB across 25 files.

Bug Fixes:

- Fix missing input file error messages on Windows.

## v0.24.0 - 2026-10-21

New Features:

- Compute pairwise genetic distances with locus summaries and optional within- and between-group mean distances.
- Generate per-file and per-species MAF summary statistics.
- Expand MAF conversion with BED-based locus extraction, strand-aware reverse complementing, block and species filtering, and gzipped input support.
- Read MAF files two to three times faster, and extract loci with much less memory by writing each one as soon as it is complete.
- Transpose locus alignments into per-sample sequence files.
- Add a one-line installer for Linux and macOS.

Breaking Changes:

- Update MAF conversion subcommand and options for consistency, including NEXUS output support.
- Simplify MAF sample names by default, skip unmatched BED blocks by default, and scan input directories non-recursively.

Performance:

- Cut peak memory usage roughly 3× for NEXUS reading, over 2× for interleaved NEXUS and PHYLIP writing, and by more than half when concatenating large alignments.
- Faster alignment conversion (~5×), contig summaries (5–10×), concatenation, and FASTA/PHYLIP parsing.

Bug Fixes:

- Make taxon ordering deterministic across runs when concatenating alignments or collecting IDs.
- Fix MAF and BED parsing issues with line endings, chromosome matching, multi-block loci, and negative scores.

Other Changes:

- Split the Rust library into a separate `segul-core` crate with optional features.
- Update dependencies to resolve security advisories.

## v0.23.2 - 2026-01-30

- Add Windows ARM64 support.

## v0.23.1 - 2026-01-30

- Fix ARM support for Linux.

## v0.23.0 - 2026-01-30

New Features:

- Convert alignments to unaligned sequences.
- Add sequence to an existing sequence files/alignments.
- Trim alignments.
- New options for filtering alignments:
  - Minimum or maximum sequence length.
  - Minimum or maximum of parsimony informative sites
  - Minimum taxon counts
  - Based on user-defined list of sequence IDs.

Breaking Changes:

- Filtering argument changes for better consistency.
- Remove `--ntax` option from alignment filtering because by default SEGUL automatically and fastly counts the number of unique taxa across all input alignments.

Bug Fixes:

- Fix max-gap filtering issues.
- Fix concatenation leading to missing data when sequence IDs in FASTA files contain trailing whitespace.

Other Changes:

- Migrate to Rust 2024 edition.
- Update dependencies.

## v0.22.1 - 2024-08-08

- Sequence filtering now does not enforce input is an alignment.

## v0.22.0 - 2024-08-05

New Features:

- Filter sequences based on gaps or sequence length.
- Add a proportion of missing data parameter to the alignment filtering.

API Breaking Changes:

- Rename classes and methods to improve clarity and consistency.
- Remove unnecessary mutability for conversion modules.
- Partition conversion moved to align module.
- Output directory and output format arguments for extraction are now required in the new instance of the extraction struct.

## v0.21.3 - 2024-05-14

- Try to fix ARM CI issues.

## v0.21.2 - 2024-05-14

- Fix auto detect sequence format issue does not match the GUI input.

## v0.21.1 - 2024-05-06

- Fix extra commas in the alignment summary CSV output.
- Fix missing proportion of missing data in alignment summary.
- Fix issues when inputting list of IDs for sequence extraction and removal. Now, require equal sign and semi-colon to separate the IDs.
- Fix spacing and incorrect symbol issues in the terminal output.

### v0.21.0

- Alignment summary now is written to file.
- Read summary with `complete` option now writes per read position results to compressed zip file.
- Prefix option for read, contig summary, and ID extraction.
- More consistent CSV header names for all summary statistics, and sequence ID map.

## v0.20.2 - 2024-02-05

- Fix CI issues.

## v0.20.1 - 2024-02-05

- Fix empty result when summarizing a single contig file.
- Fix CI issues.

## v0.20.0 - 2024-01-20

- ID parsing result is now in a directory consistent with other subcommands.

## v0.19.2 - 2023-07-09

- Fix CI issues.

## v0.19.1 - 2023-07-08

- Fix CI issue when building windows binary.

## v0.19.0 - 2023-07-08

New features:

- Directory input auto detect sequence format based on the file extension.
- New summary statistics for raw reads and contigs.
- New command line structure.

Bug fixes:

- Fix translation table errors.
- Update deprecated dependencies.
- Fix extract output issues.

## v0.18.1 - 2022-09-21

- Fix colored terminal dependency deprecation issues.
- Fix inconsistent header alignment when printing summary statistics to the terminal.

## v0.18.0 - 2022-08-03

New features:

- Add an option to generate sequence statistics for each locus.
- More taxon statistics: proportion of missing data, nucleotide counts, GC content and AT content.
- Add message when choosing "no" folder exists.

Bug Fixes:

- Fix compiling issues.
- Fix command conflicts when using the option `remove-re-all`.

## v0.17.0 - 2022-07-01

New Features:

- Add a feature to remove sequence based on user-defined IDs.
- Add regular expression support to rename sequence IDs.
- Add string replacement option to rename sequence IDs.
- Add option to filter based on the present of all user-defined taxa.
- Replace site counts with character counts in the taxon summary.
- Add integration tests.

Bug Fixes:

- Fix error messages when finding empty matrix.
- Fix missing character counts in amino acid alignment summary.
- Fix input and output format character cases.
- Fix conflict with percent when filtering alignments.
- Fix command conflict errors.
- Make output name consistent with subcommand name for statistics function.

## v0.16.3 - 2022-03-10

- Fix output option show up when it does not use by the partition subcommand.
- Fix unclear error messages when failing to infer partition based on the file extension.

## v0.16.2 - 2022-03-09

- Fix version number errors.

## v0.16.1 - 2022-03-09

- Fix conflicting short commands.

## v0.16.0 - 2022-03-09

- New feature to convert partition formats.
- Now, can parse codon partition.
- Check partition format in the sequence file when splitting alignments.
- Fix incorrect data type in raxml partition when the input is amino acid sequences.
- Clearer command help output (now use clap v3).

## v0.15.0 - 2022-03-07

- Add an overwriting flag to all subcommands to allow overwriting existing output files or directories.
- Fix typos in error messages.
- Check sequences for duplicate IDs are the same. Let users know in the error messages.

## v0.14.0 - 2022-03-05

- Add support for RaXML partition that does not contain datatype.
- Add an option to prefix output filename when splitting alignments.
- Replace dot with underscore in the partition locus name.
- Print partition information when splitting alignments.

## v0.13.1 - 2022-03-02

- Fix issues including empty sequences in split alignments.
- Fix unmatched number of character counts in nexus and phylip output when splitting alignments.

## v0.13.0 - 2022-03-02

- Fix errors in the nexus output datatype for amino acid sequence.
- Add a feature to split alignment given partition information.

## v0.12.0 - 2022-02-14

- Add taxon summary to the summary stats feature.
- Summary stats now write the csv output files to a directory.
- Allow to add prefix for summary stats csv output files.
- Fix spaces issue in showing filtering parameters in the log output.

## v0.11.2 - 2022-02-10

- Fix confusing input name in the terminal output.
- Improve fasta parsing performance.
- Fix issues when the app keeps processing when no alignments left after filtering.

## v0.11.1 - 2021-12-29

- Fix file count formatting for sequence extraction terminal output.
- Fix outdated error messages.

## v0.11.0 - 2021-12-28

- Add feature to map sample distribution across a collection of alignments.
- Dir and file exist prompts now show the file names.
- Simplify input option. Wildcard option is now a part of input option.
- Print output format.

## v0.10.1 - 2021-12-22

- Fix spinner messages.
- Fix dry-run terminal output.

## v0.10.0 - 2021-12-21

- Add feature to batch renaming sequence IDs.

## v0.9.1 - 2021-11-29

- Fix missing file extension issues when converting multiple sequences

## v0.9.0 - 2021-11-29

- Add a DNA to Amino Acid translation feature.

## v0.8.6 - 2021-11-03

- Fix inconsistent DNA character ordering when using a single input for summary statistics.

## v0.8.5 - 2021-10-31

- Fix missing wildcard options for filter and id subcommands.

## v0.8.4 - 2021-09-15

- Fix errors in displaying proportion of parsimony informative sites for a single file input.

## v0.8.3 - 2021-09-03

- Minor performance improvement for sequence extraction.
- Fix multiple newlines after spinners when using ID subcommands.

## v0.8.2 - 2021-08-24

- Fix wrong help messages in the extract command arguments.
- Shows output directory in the stdout after extracting sequences.

## v0.8.1 - 2021-08-23

- Fix issues missing summary subcommands.

## v0.8.0 - 2021-08-22

- Add new feature to extract sequence file based on user-defined IDs.

## v0.7.1 - 2021-08-12

- Fix version unmatched version numbers.

## v0.7.0 - 2021-08-11

- Add spinner for converting a single file.
- Output names for concatenating filtered sequences is now default to the directory name with parameters as suffixes.
- Allow "ignore" in the summary data types.
- Fix issues on specifying a directory for summary stats.
- Help info now shows the type of values required for the arguments.
- Fix typos in panic messages.

## v0.6.6 - 2021-08-08

- Try to fix Windows CI issues.

## v0.6.5 - 2021-08-08

- Fix CI issues

## v0.6.4 - 2021-08-08

- Update release rules.

## v0.6.3 - 2021-08-08

- CI release changes.

## v0.6.2 - 2021-08-08

- Clearer terminal messages.

## v0.6.1 - 2021-08-08

- Fix CI token access.

## v0.6.0 - 2021-08-08

- Add support for percent parsimony informative.

## v0.5.0 - 2021-08-05

- Allow to specify both the directory and file name for concatenating alignments.
- Clearer prompt messages.
- More consistent letter cases and spacing for spinner.
- Concat filtered alignment now default to nexus. No need to specify.

## v0.4.0 - 2021-08-04

- Avoid overwriting existing files or directory. Now, ask user to remove or abort.
- Concatenate results now in a directory.
- Better error handling
- Fix stack overflow when getting unique ids.

## v0.3.16 - 2021-08-03

- Change panic implementation to C-style abort.
- Fix issues with too many redundant error messages when panic occurs in multi-threading tasks.

## v0.3.15 - 2021-08-02

- Print data type in the input information.

## v0.3.14 - 2021-08-02

- Fix another CI issue.

## v0.3.13 - 2021-08-02

- Update release steps.

## v0.3.12 - 2021-08-02

- CI fix with newer container.

## v0.3.11 - 2021-08-02

- Add support for older linux.

## v0.3.10 - 2021-08-02

- Change CI implementation.

## v0.3.9 - 2021-08-02

- Fix CI errors.

## v0.3.8 - 2021-08-02

- More consistent error messages for the filter subcommand.

## v0.3.7 - 2021-08-02

- Better error handling.

## v0.3.6 - 2021-08-02

- Fix issues when concatenating filtered alignments. Now, enforce users to input required arguments.

## v0.3.5 - 2021-08-01

- Change option "format" to "input-format" for consistency with "output-format".
- Fix missing a new line after spinner message in converting sequences in a directory.

## v0.3.4 - 2021-08-01

- Fix wildcard issues on windows.

## v0.3.3

- Fix issue with summary printing.

## v0.3.2 - 2021-07-31

- Fix error prematurely writing a log file.

## v0.3.1 - 2021-07-30

- Fix welcome screen showing up when checking the app version.

## v0.3.0 - 2021-07-30

- Add new features: alignment filtering, id finding, and summary statistics.
- More consistent terminal output.
- Add sequence checking for fasta input.
- Faster parser.
- Improvement in memory allocation.

## v0.2.0 - 2021-06-24

- Add support for interleaved outputs.

## v0.1.1

- Faster fasta concat.

## v0.1.0

- First release.
