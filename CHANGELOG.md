# Release Notes

## Unreleased

Installation:

- The README shows how to install the CLI on Windows with `irm https://segul.app/install.ps1 | iex`.
- The snap package description says genomic instead of phylogenomic.
- The `segul` CLI runs every task on the CPU and no longer includes GPU support, which halves the binary size. The `segul-gpu` crate stays in the workspace for future use.

New Features:

- `segul align summary --per-locus` also writes every combined summary (locus, taxon, and text summaries) and works with `--plot`. Its `report.json` holds the full statistics plus the taxa of each locus.
- New `segul tree distance` subcommand for computing pairwise phylogenetic tree distances (`rf`, `nrf`, `wrf`, `kf`, or `all`) across all-vs-all, reference `--target`, and two-set `--against` modes, supporting per-file `--burnin`, `--rooted`/`--unrooted` auto-detection, `--allow-partial-taxa` bitset split projection, `--triangle`/`--diagonal`/`--long` CSV outputs, optional `segul-gpu` CubeCL acceleration, Schema v3 `report.json` + rerun, and `--plot` heatmaps, histograms, and target distance charts.
- `segul tree distance` subsamples large tree sets after burn-in with `--thin N` (every N-th tree) or `--sample N` (N evenly spaced trees per file). Runs that would compare too many tree pairs stop with an error that suggests how many trees to keep, instead of running out of memory.
- New `segul tree summary` subcommand for high-performance phylogenetic summary tree construction and annotation (`mcc` default, `mrc`, `mre`, `strict`, `map`, and `target` modes), supporting per-file burn-in (`count` or `%`), parallel Zobrist-hashed clade accumulation, $O(N \log N)$ Euler-RMQ Common Ancestor (`ca`) node heights, exact Chen–Shao 95% HPD intervals, BEAST/FigTree/NHX numeric and categorical annotation summarization, optional `--allow-partial-taxa` decisive-tree gCF mapping and shared-taxon consensus, per-clade and topology credible-set CSVs, post-summary rooting, and Newick/Extended Newick/NEXUS/PhyloXML/NeXML output.
- New `segul tree infer` subcommand for inferring phylogenetic trees from DNA or amino acid alignments using distance-based methods (`nj`, `bionj`, `upgma` with `p`, `jc69`, `k2p`, `tn93`, and `poisson` models) and Maximum Parsimony (`mp`/`parsimony` with exact Branch-and-Bound, parallel stepwise addition + NNI/SPR/TBR swapping, `acctran`/`deltran`/`none` branch lengths, and `missing`/`fifth` gap handling), plus parallel bootstrapping (`--bootstrap`), outgroup/midpoint rooting, and single- or multi-tree output across Newick, NEXUS, PhyloXML, and NeXML.
- Unified reproducible `report.json` (`<prefix>_report.json`) written by every SEGUL command across CLI, SEGUI, and PySEGUL, recording Schema v3 provenance, sorted POSIX-relative input/output manifests, canonical `parameters`, chained `parent_reports`, and task `statistics` (preserving existing summary report payloads under `"statistics"`).
- Global `--checksum <none|outputs|inputs|all>` flag (and `SEGUL_CHECKSUM` env var) for opt-in SHA-256 hashing of input and output files.
- New `segul report verify` command (with `--scope`, `--json`, `--input-dir`, and `--output-dir`) to check recorded SHA-256 digests and file sizes, exiting non-zero on missing or mismatched files.
- `report.json` is now Schema v3. `run.platform` records the OS version, kernel, build target, CPU model, physical cores, and total memory, and whether the task ran on a GPU, with the GPU backend and model. Schema v2 reports still open.
- New `segul run <report.json|segul-workflow.json>` command to deterministically rerun single analyses or multi-step pipelines with optional `--verify-inputs`.
- `segul run` runs a workflow on new samples: `--input <STEP>=<PATH>` swaps in files or a folder for a step, and `--batch <DIR>` runs the workflow once per subfolder (or per file with `--batch-by file`) into its own output folder, keeps going when a sample fails, and writes `batch-summary.csv` comparing the samples.
- New `segul report workflow` and `segul report methods` commands to export multi-step `segul-workflow.json` recipes and publication-ready Methods text in Markdown or plain text.
- `segul read summary` now defaults to `--mode complete` (matching SEGUI) and renames the middle mode from `default` to `basic` (`--mode default` remains accepted as an alias). The per-sample CSV is named `read-summary.csv`.
- `segul read summary` adds error-probability–aware quality metrics (`effective_mean_QScore`, `mean_error_rate`, `Q10_pct`, `Q15_pct`, `Q40_pct`, `distinct_QScores`, expected errors per read and per 100 bp, expected error-free read share, and read-level base survival at Q10/Q20/Q30), sequence complexity (`mean_complexity`, `low_complexity_reads_pct`), homopolymer run and 3'-terminal tail statistics with homopolymer quality gap, extended length metrics (`N90`, `L50`, `auN`, `empty_reads`), strand skew (`AT_skew`, `GC_skew`), quantitative GC shape (`GC_stdev`, `GC_normal_divergence_pct`, `GC_peaks`), and lightweight FASTQ header metadata (`platform`, Illumina chastity-failed reads, run/lane group count) in both `basic` and `complete` modes.
- Complete mode adds relative-position (0-100%) quality and base profiles (`relative-pos.csv`), read length × quality summaries (`length-quality.csv`), expected-error and complexity distributions, per-position effective quality and read survival, and summary scalars (`QScore_tail_drop`, `effective_Q20_span`, `effective_Q30_span`, `head_bias_bp`), plus matching `--plot` presets (`rel-pos-qscore`, `length-qscore`, `expected-errors`, `complexity-dist`, `pair-q30`) and `segul view summary` charts and columns.
- `segul read summary` automatically pairs R1/R2 files (`pairs.csv` and `ReadReport::pairs`) to check read-count sync and R2 quality drop, computes run-level pooling balance (median depth, P90/P10 ratio, CV, Gini, low-yield dropouts) and cohort-relative robust outliers (`ReadReport::cohort`), and adds `--qc-profile` (`auto`, `short-wgs`, `amplicon`, `long-ont`, `long-hifi`) for technology- and library-aware QC checks.
- `segul view summary` adds a `Cohort` tab (depth balance, R1/R2 pair consistency, cohort outliers), an `r` toggle between absolute (bp) and relative (0-100%) read positions, Expected Errors and Quality-by-Length charts, and profile-aware QC checks.
- `segul view summary` shows read reports like the SEGUI read viewer.
- New `segul view maf` browses the blocks of a MAF file, plain or gzipped, in the terminal: an overview of blocks along the reference, a block list, the bases of one block, and notes on missing species. Go to a block or a reference position, and hide columns where the reference has a gap.
- `segul view summary` opens `tree summary`, `tree infer`, and `tree distance` reports with charts of clade support, top topologies, consistency index, tree length, and pairwise distances, and shows counts for other reports. The overview also lists the SEGUL core version, run time, and platform.
- `segul contig summary` also writes `contig-report.json` with totals across samples, per-sample statistics, and contig length distributions. Open it with `segul view summary`.
- The contig summary CSV adds N count, unknown characters, and contig length SD as the last columns.
- `segul partition convert` and `segul align split` now support merged and multi-range partitions (e.g., PartitionFinder `1-100, 201-300` or `1-100 201-300`), arbitrary site strides (`start-end\step`), NEXUS `charpartition` model assignments and charset merges (such as IQ-TREE `best_scheme.nex`), NEXUS `[comments]`, multi-line statements, `#` comments, and single-site ranges.
- `segul partition convert` infers input partition formats automatically when `-p` is omitted and supports `-o` to write converted files into a target directory.
- `segul view align` calls runs of sites windows instead of chunks. Set their size with `--window`; `--chunk` still works.
- `segul view align` shows the partitions of concatenated alignments, read from a NEXUS `sets` block in the file or a `<name>_partition.nex` or `<name>_partition.txt` file next to it. A track above the ruler names each partition, `{` and `}` jump between them, Ctrl+G goes to a site, partition, `partition:site` (a site counted within the partition), or taxon and suggests matching partitions as you type, and the sidebar lists partitions with their gap and variable-site shares (Ctrl+K T switches between windows and partitions). Codon position subsets of a gene share one band.
- `segul view align` translates DNA. Ctrl+K A switches between bases, amino acids (one letter per codon over its three sites), and bases colored by their amino acid, and Ctrl+K R changes the reading frame, counted from the start of each partition. Stop codons stand out in red, `(` and `)` jump to the previous or next stop, the overview can show stop codons along the alignment, and the status bar shows the codon under the cursor. Set the genetic code with `--table` and the starting frame with `--reading-frame`.
- `segul view align` edits alignments. Ctrl+K E switches between view and edit mode. In edit mode, `x` deletes the selected taxa, `n` renames one, Alt+↑ and Alt+↓ move taxa, `v` marks sites that `X` deletes, and Ctrl+K G trims sites that are gaps or missing in every taxon. Undo with `u` or Ctrl+Z and redo with `U` or Ctrl+Y. Ctrl+S saves over the file after asking, Ctrl+K W saves a copy as FASTA, NEXUS, or PHYLIP, and partitions follow deleted sites. Quitting or switching files with unsaved edits asks first. Edits do not copy the alignment, so they work on files of any size.
- `segul view align` no longer has paged windows (Ctrl+K P), which showed one window at a time. Windows, their sizes, and `[` and `]` stay.
- `segul view align` switches the overview above the alignment between residues, site occupancy (share of taxa with data at each site), variable and parsimony-informative sites, and a missing-data map of every taxon with F5 or Ctrl+K O. The legend line shows a key to each graph, and the sidebar lists the share of informative sites (PI) with gaps and variable sites.
- New `segul view tree` opens Newick, Extended Newick, NEXUS, PhyloXML, and NeXML trees in an interactive terminal viewer laid out like `segul view align`. It stays fast on trees with hundreds of thousands of tips and draws only the rows in view. Fold clades with Space, move between trees in a file with `[` and `]`, find tips with Ctrl+F, switch between branch lengths and a cladogram with F4, and copy a subtree as Newick with Ctrl+C. Support, branch lengths, and annotation values (such as BEAST `posterior`) are layers you show or hide with 1 to 9, and F2 colors branches by a layer.
- `segul view tree` roots the tree on the branch above the cursor with `r`, at the midpoint with `R`, and goes back to the file's root with Ctrl+R. Support values and annotations stay with their branches. Zoom keeps the spot under the cursor or mouse in place, Option+wheel zooms as well as Ctrl+wheel, `0` fits the whole tree, and a branch length scale sits below the tree as well as above it.
- `segul view tree` and the SEGUI tree viewer center each clade's node midway between its first and last child, so nested clades no longer drift toward their top tips.
- `segul view tree --compare` opens a second tree beside the first, mirrored, with lines between tips with the same name or paired in an `--associations` CSV or TSV, such as hosts and their parasites. Clades rotate to cross fewer lines unless `--keep-order` is set or `u` turns it off. `Tab` moves between the trees, `w` swaps them, and `x` switches to a conflict view that colors clades the other tree contradicts or leaves unresolved and draws a line from each moved clade to where the other tree puts it. The toolbar shows the Robinson–Foulds distance and the lines that cross.
- `segul view tree --compare` draws lines up to each tip's name and scrolls both trees together (`l` toggles it). `b` roots both trees: rooting on a branch roots the other tree on the matching clade and changes neither tree when there is none. `k` colors the lines of tips in clades the other tree contradicts.
- `segul view tree` opens BEAST and other time trees on node heights, with rulers that count ages back from the tips; F4 now switches between lengths, heights, and cladogram. Intervals such as `height_95%_HPD` show as node bars (F5 or Ctrl+K B picks the layer), and tip labels leave out values that are the same on every tip, such as height 0.
- `segul view tree` spreads tips over one to three lines (Ctrl+K H), draws heavy branch lines (Ctrl+K W), turns rulers (Ctrl+K A), grid lines (Ctrl+K G), and a scale bar (Ctrl+K L) on and off on their own, draws the scale bar with or without end marks (Ctrl+K E) and its length on the right or centered above or below (Ctrl+K P), places it above or below the tree (Ctrl+K V) and left, center, or right (Ctrl+K J), steps its length through round values (Ctrl+K + and -, Ctrl+K 0 for automatic), and steps the decimals of values (Ctrl+K .) and axis labels (Ctrl+K ,). Tips whose interval is `{0,0}` get no node bar.
- `segul view tree` switches the overview between tip depth along rows, lineages through time, tip depth density, branch lengths, support, and node age density (Ctrl+K D), ladderizes clades (Ctrl+K Z), makes the tree narrower or wider beyond the zoom (Ctrl+K [ and ]), and widens the axis so node bars past the tree stay in view. Scale bar end marks start off.
- `segul view tree` clears the selection when you click empty space or press Esc; a second Esc quits.
- `segul view tree` rotates the selected clade with `t`, flipping the order of its child clades; ladderizing again (Ctrl+K Z) drops rotations. Clicking anywhere on a branch selects the node it leads to, and clicking the line joining sister clades selects their parent.
- `segul tree summary` takes branch lengths of rooted trees from mean or median node heights, as TreeAnnotator does, so BEAST summaries are ultrametric. Unrooted trees keep mean or median branch lengths. Tips that are always at height 0 get no height annotations.
- `segul view tree` sizes the name column to the longest tip name, up to half the screen, instead of a fixed 24 columns. `<` and `>` still resize it, and a resized width carries over to other trees.
- `segul view tree` opens with a ruler above the tree and a scale bar centered below it, with its length under the bar, instead of rulers above and below. Ctrl+K A steps from the top ruler, to rulers above and below, to none.
- `segul view tree` styles tip names: Ctrl+K X lines them up after the farthest tip, Ctrl+K U shows underscores as spaces, Ctrl+K N makes them bold, Ctrl+K I italicizes the genus and species (with subspecies, the first words, or a regex), and Ctrl+K F finds and replaces text or regex matches, like `segul sequence rename`. Renaming changes only what the viewer shows; search, the status bar, and copied subtrees keep the names in the file.
- `segul tree rename` renames tip labels with a table of names (`--replace-id`), or by removing or replacing text and regex matches, with the same options as `segul sequence rename`. Internal labels and annotations are kept, `--dry-run` lists the new names, and output can be any tree format.
- `segul tree infer` outgroup and midpoint rooting keep internal labels, such as support values, and annotations on the right branches instead of dropping them. Rooting a network is refused.
- `segul view tree` shows the geologic timescale (ICS International Chronostratigraphic Chart) under dated trees, one colored band per division. Ctrl+G picks the divisions (eon, era, period, sub-period, epoch, age, or automatic to fit), the colors (ICS colorblind friendly by default, ICS standard, greyscale, or SEGUL colorblind friendly), faint shading behind the tree, and the unit of node ages, and shows the chart version, license, and citation, which Y copies. `--timescale`, `--timescale-theme`, `--timescale-ranks`, `--age-unit`, and `--tip-age` set these from the command line. With `--timescale auto` (the default), the viewer checks for a newer chart at most once a week and keeps using the bundled chart offline.
- `segul view tree` lines up the lineages through time, tip depth density, and node age density overviews with the tree's columns, following zoom and scrolling, and labels the y-axis of every overview plot with its top value and what it counts. Branch length and support histograms use fewer, wider bars.
- `segul view tree` shows units on the scale bar and the axis. Dated trees show durations on the bar (such as `1 Myr`) and ages on the axis (`Ma`), following `--age-unit`; other trees show none until you pick one. Ctrl+K L opens scale bar settings: show or hide it, what it measures (the values the tree is drawn with by default, or node heights, median heights, branch lengths, or median branch lengths, marked `≈` when they differ from the axis), its unit and the axis unit (auto, none, `subs/site`, `Myr`, `kyr`, `yr`, `Ma`, `ka`, or custom text), its length, decimals, label, place, and end marks. The bar has its own decimals instead of the axis ones. `--scale-bar-values`, `--scale-bar-unit`, and `--axis-unit` set these from the command line.
- New `segul tree timescale` command shows the chart version and source (`info`), prints its citation (`cite`), downloads the latest chart from the ICS (`update`), checks a chart file (`validate`), and saves the chart as JSON (`export`, or `convert` from the ICS `chart.ttl`).
- `segul view tree` marks internal nodes by their support: filled symbols for strong support, open ones for weak, and none below the weak cutoff. Pick standard bootstrap, UFboot, posterior, or SH-aLRT with UFboot cutoffs, or set your own (`--node-symbols`, or F6 and Ctrl+K Y in the viewer), and a circle, square, diamond, or triangle (`--node-shape`). IQ-TREE labels such as `82.1/99` work, and values from 0 to 1 work with every preset.
- `segul view tree` shows a legend for node symbols, branch colors, and node bars (`--legend`, or Ctrl+K K), in a corner of your choice.
- `segul view tree` and the SEGUI tree viewer read IQ-TREE labels with several values. `82.1/99` (SH-aLRT/UFboot), `82.1/0.97/99` (SH-aLRT/aBayes/UFboot), and concordance labels such as `99/45.2/38.1` (support/gCF/sCF) become one layer per value, named from the label shape. Rename them with `--support-labels` or in the SEGUI style panel. Symbol presets read their own value (UFboot, aBayes, or the first), custom cutoffs can read any value (Value in the F6 menu), and each value keeps its own 0 to 1 or percentage scale. The support overview plots UFboot or the first value, and these labels no longer show as clade names.
- `segul view tree` and the SEGUI tree viewer collapse weak branches into polytomies. Turn it on and set the cutoff with Collapse in the F6 menu or `--collapse 70`. It reads the value the node symbols use, or UFboot or the first value with symbols off. Collapsed lengths move to the branches below, so tips stay at the same distance from the root and node ages stay. Rooting works on the collapsed tree, Ctrl+C on the root copies it as Newick, and the toolbar and legend show what was collapsed.
- `segul view tree`, tree tools, and the SEGUI tree viewer find the Newick files IQ-TREE writes: `.contree`, `.ufboot`, `.boottrees`, `.parstree`, `.bionj`, `.mltrees`, `.runtrees`, `.suptree`, `.treels`, and `.treefiles`.
- `segul view tree` and the SEGUI tree viewer read support from IQ-TREE concordance trees, which store it as `label` (`concord.cf.tree.nex`) or `BS/gSF` (`concord.cf.tree`). Keys joined by a slash show as one value each, combined keys such as `gCF/gDF1/gDF2/gDFP` are hidden when their parts are listed, and the key that gives support is shown as `Support`. Pick where support is read from (node labels or any value, such as `gCF`) with `--support-from` or `Support from` in the F6 menu, or in the SEGUI style panel.
- `segul view tree` calls the values drawn on the tree values instead of layers.
- `segul view tree` cycles between tip names with branch values, names only, values only, and no labels (Ctrl+K Q). With names hidden the tree uses the whole canvas, and a dot marks tips that match a search. The timescale menu (Ctrl+G) sets the age of the youngest tip, the F6 menu renames the values of labels such as `82.1/99`, and Enter on the scale bar length types any length. Zoom goes up to 64×, and after rotating clades the first Ctrl+K Z puts back the current order.
- New `segul tree collapse` command collapses branches with support below `--cutoff` in tree files and writes the trees in any tree format. `--support-value` picks the value in labels such as `82.1/99` (UFboot or the first by default), and cutoffs follow each value's scale, so `70` and `0.7` work alike.
- New `segul mcp` privacy-first local `stdio` MCP server (and `segul-mcp` crate) exposing 9 compact tools across all 27 SEGUL tasks, defaulting to `blind` mode with mounted workspaces (`--mount`, `--mount-rw`, supporting `~` expansion), interactive MCP Elicitation and local CLI grants (`segul mcp grant`/`grants`/`revoke`), append-only audit logging, interactive terminal guidance, and setup helpers (`segul mcp check` and `segul mcp config`).

Bug Fixes:

- `segul align summary` no longer hangs on an interval of 0 or panics on an interval that does not divide 100.
- Per-locus `report.json` files now open in `segul view summary` and `segul run`.
- Per-locus taxon tables list taxa in name order.
- `segul-mcp` accepts only intervals of 1, 2, 5, or 10 for `align.summary`, defaults to 5, and finds the text summary when plotting.
- `report.json` and the "Compute device" log line say GPU only when at least one kernel ran on the GPU. Runs where every kernel fell back to the CPU, such as small alignments in auto mode, record the CPU.
- `segul view tree` joins every clade to the exact middle of the line linking its children, including clades of two tips, instead of on its last child's line. A blank line goes between children only where a clade needs one to be centered. Clicks and scrolling follow the new layout.
- `segul view tree` and the SEGUI tree viewer read support labels with a missing value, such as `82/NA/99`, keeping each value under its own name instead of shifting later values into the wrong one.
- `segul view tree` reports a malformed tree in a file with several trees instead of treating it as the last tree, and refuses trees with no tips instead of crashing.
- `segul view tree` no longer shows "Counting trees…" in the sidebar while it checks for a newer timescale.
- `segul view tree`: ← in the scale bar menu steps back through units, values, decimals, label place, and alignment instead of forward; `--collapse` on a tree without support values says so; `Y` and `C` copy the timescale citation as the menu shows; folded clades show their label as written, without tip renaming or italics; and help lists the rooting and scale bar chord keys.
- `segul view tree` draws the scale bar as long as the axis says: its end marks were one column too close together, so short bars looked shorter than their length.
- `segul run` reruns `sequence rename` reports made with `--replace-id` instead of failing, and reports an unknown rename mode as an error.
- Per-read mean quality scores now round to the nearest integer instead of truncating, and `mean_read_QScore` averages exact per-read means.
- Read sample names strip compound FASTQ extensions (`.fastq.gz`, `.fq.gz`) instead of leaving `.fastq` attached, and non-ACGTN bases are reported in `other_bases`.
- Contig summaries of empty files no longer fail, and single-contig files report a length SD of 0 instead of NaN.
- Long contig charts are labeled ">750 bp" and so on, matching the counts of contigs longer than each length.
- Automatic reading frame detection accepts the stop codon at the end of a complete coding sequence, including before a partial codon, gaps, or missing data, instead of picking another frame or failing.
- `segul align split` now extracts merged and strided partitions in ascending alignment column order and validates site bounds against alignment length before writing output files.
- Tree figures that would draw more than 250,000 lines, labels, and symbols, such as full figures of trees with hundreds of thousands of tips, now stop at once with an error that says how many tips of the tree fit, instead of running out of memory. Shrunken panels in composed figures merge lines first, so large trees still fit there, and the trees still open in viewers.
- Tree figures draw square branch corners. Vertical lines used to stop at the middle of the branches they join, which left a small notch at each corner.
- PNG figure exports too large to hold in memory, such as large trees at high resolution, now stop at once with an error that suggests PDF, SVG, or a lower resolution, instead of using many gigabytes of memory or crashing. Images are capped at 100 million pixels and 32,767 pixels per side.

Performance:

- Sequence parsing, writing, concatenation, splitting, trimming, translation, and alignment/contig summaries now operate on contiguous raw bytes instead of per-sequence `String`s, reducing memory usage and speeding up large and multi-locus runs.
- `segul sequence id --map` reads only taxon IDs instead of loading full sequence data.
- Typst figures drop compiler results unused for three compiles, so apps that draw many figures, such as SEGUI, no longer keep growing in memory, while edits to one part of a figure still reuse the rest. Tree figures also keep one copy of their Typst source while drawing.
- Tree figures shrunk into a small panel (`TreeFigureStyle::display_scale` below 1) leave out text too small to read and merge lines that overlap on the page, so a 20,000-tip tree in a composed figure draws in a fraction of the time.

Library Changes:

- New `core::maf::view::MafView` indexes the blocks of a plain or gzipped MAF file and reads one block at a time, with each block's `s`, `i`, and `e` lines. `overview` groups blocks into bars along the reference, `find_block` finds the block at or after a reference position, and `MafRow::position_at` gives the position of the base at a column.
- `AlignmentView` edits alignments without copying residues: `delete_rows`, `rename_row`, `move_rows`, `delete_sites`, and `trim_gap_sites`, with `undo`, `redo`, `can_undo`, `can_redo`, and `is_edited`. `edited_partitions` moves a `PartitionTrack` onto the sites left, `save_as` writes the edited alignment in any output format with optional partitions, and `save` writes it over the open file, including memory-mapped ones, and reopens it.
- `AlignmentView::codon_tile`, `stop_summary`, `stop_profile`, and `next_stop` translate alignments for viewers with a `CodonFrame` (genetic code, reading frame, and segment starts such as partitions). `helper::translation::translate_codon` translates one codon, resolving ambiguity codes that code for one amino acid. `ResiduePalette` adds `stop` and `on_stop` colors. The `translation` module now also builds with the `align` feature.
- Added named colors to `color`: `Swatch`, `swatch_groups`, `grays` (black, six grays, white), and `hues` (nine hues in light, mid, and deep shades), for picking a single color such as a highlight.
- Added `CvdKind::matrix`, the color vision deficiency simulation as a linear RGB matrix for image filters.
- Added `stats::sequence::DEFAULT_INTERVAL` (5), also exported from `core::align::summarize`. `AlignmentSummary::new` and `Completeness::new` use it for an interval of 0 or above 100.
- Added `AlignmentSummary::summarize_per_locus`, which returns `AlignSummaryFiles` with `per_locus_dir` set. `summarize_locus_with_report` now writes the full summary too, and its report `statistics` is an `AlignReport`.
- `AlignReport` adds `per_locus` (taxa of each alignment, only in per-locus runs) and count fields next to each proportion: `prop_conserved`, `prop_variable`, `prop_informative`, `gc_count`, `at_count`, `nucleotides`, `prop_nucleotides`, and `char_counts` on loci and taxa, and `gc_count`, `at_count`, and `prop_nucleotides` on the summary. Older reports still open.
- `AlignSummaryParams` defaults `interval` to 5 and `per_locus` to false when missing. Added `SummaryCsv::has_any_column` and `column_f64_any`.
- Panels of composed figures take an optional title (`PanelSlot::title`, `Panel::with_title`), drawn centered or at the left above the panel, or after its label as in `(a) Species tree` (`CompositionLayout::panel_title`, `PanelTitlePlacement`). A panel can go without a label (`PanelSlot::hide_label`, `Panel::without_label`); later panels keep counting from the last labeled one. A panel can also take its own label, such as `A1` (`PanelSlot::label`, `Panel::with_label`), and still takes its place in the count. Panel labels can be lowercase or uppercase Roman numerals (`PanelLabels::LowerRoman`, `PanelLabels::UpperRoman`), and `CompositionLayout::label_suffix` adds text such as `.` after every automatic label. `CompositionLayout::panel_label` gives the label a panel draws. Each page can have its own margin and background (`PageStyle`, `ComposedPage::style`, `RecipePage::style`), and `panel_boxes` takes each page's grid, style, and panels. `PanelBox::title_height_pt` gives the room above a panel for its title.
- Figures take any background color: `TypstOptions::background`, `CompositionLayout::background`, and `TreeFigureStyle::background` (none keeps the theme's). Text and lines switch to light or dark to read on it (`ChartTokens::with_background`, `Theme::for_background`). Code that builds these structs without `..Default::default()` must set the field.
- `TreeFigure` adds `drawn_items` and `check_size`, and `segul_core::core::tree::figure::MAX_FIGURE_ITEMS` sets the limit.
- `TreeFigureStyle` adds `display_scale` (default 1). Code that builds the style without `..TreeFigureStyle::default()` must set it.
- Tree figures draw a legend when `TreeFigureStyle::legend` is set: a `TreeLegend` with support symbols, branch colors, node bars, and notes such as a collapse cutoff, in a chosen corner, stacked or in one row, on a card, an outline, or nothing. Code that builds the style without `..TreeFigureStyle::default()` must set `legend`.
- Tree figures highlight and label clades. A `CladeMark` in `core::tree::recipe` names a clade by its tips and draws its branches in a color, a shaded box behind it, or a vertical bar with a label after its tip names. A box reaches the clade's farthest tip or past the tip names (`CladeBoxReach`), with corners rounded from square to fully round. `CladeMark::capture_label` draws one continuous bar over the tips of several clades, with its label at the top, center, or bottom (`CladeLabelAlign`). Add marks with `TreeScene::add_clade_marks`; `place_clade_marks` gives their rows and bar columns for viewers. Nested clades get bars side by side. Bars, and boxes past the names, sit just after the longest tip name of their own rows or of the whole tree (`CladeMarkAlign`, `align_to`), instead of after the widest name of the tree; nested and overlapping bars never cross. Figures sized to fit end at their content.
- Tree figures place the scale bar at the left, center, or right of the tree with `TreeFigureStyle::scale_bar_align`. It was always at the left.
- Tree figure legends line up names and keys in columns when stacked, and every row puts its name first, or last with `TreeLegend::names` set to `TreeLegendNames::Last`. Support symbols used to put their name last while other rows put it first.
- `segul_plot::typst` adds `png_size`, `check_png_size`, `check_png_page`, `MAX_PNG_PIXELS`, and `MAX_PNG_SIDE` to estimate a PNG's pixel size and check it before rendering.
- New `segul_core::core::tree::figure` draws trees as publication figures. Fill a `TreeScene` with what to draw, or build one from a `TreeView` with `TreeScene::from_view`, then write Typst source with `TreeFigure`, or compile it to PDF, SVG, or PNG with the new `typst` feature.
- New `typst` feature in `segul-core` compiles charts and tree figures with the embedded Typst compiler without the `plotters` renderer, and makes the chart presets and `plot::typst` available on their own.
- New `segul_plot::typst::compose` lays out charts and other Typst blocks over one or more pages. Each page is a grid; panels can span columns and rows, get `(a)`, `(b)`, ... labels that count across pages, and an optional caption. `Composition` writes Typst source or compiles to a multi-page PDF, or one SVG or PNG per page, and `panel_boxes` gives each panel's position on its page.
- New `segul_plot::typst::recipe` reads and writes figure recipes (`*.segul-figure.json`): versioned JSON with the page layout, every panel, and the source file, checksum, and settings each panel is drawn from, so a composed figure can be drawn again.
- `TreeFigure::size_pt` and `TreeFigure::to_panel_content` place tree figures in composed figures.
- New `segul_core::core::tree::recipe::TreeViewState` records how a `TreeView` is rooted, collapsed, ordered, and folded by tip names, and applies it to a fresh view of the same tree. `TreeView::is_midpoint_rooted` and `CollapseRule::part_index` are new, and `Ladder` can be serialized.
- New `segul_plot::typst::markup` module shares the Typst helpers (text boxes, lines, colors, escaped strings, page and text rules) that charts use, so other figures match them.
- Charts can set their own look: `Series` adds `color` (in place of the palette's) and `dashed`, and `PlotSpec` adds `y_min`, `y_max`, and `zones` (`YZone` bands behind scatter, line, and bar charts). `PlotSpec::series_colors`, `PlotSpec::line_colors`, and `PlotSpec::y_bounds` apply them. Both renderers draw them, and older JSON specs without the fields still load.
- Added `core::tree::density` (`density_layout`, `DensityOptions`, `DensityLayout`, `DensityTree`, `DensityAlign`, `DensityOrder`) to place the trees of one file on shared tip rows for density tree drawing, with burn-in, subsampling, topology ranks, a summary tree of the most common topology, and a tip order with fewer crossing lines (`DensityOrder::FewerCrossings`).
- `Tree::rename_tips` is now public, so programs can rename tips in a tree before writing it.
- Added `SupportSource` and `support_sources` (`core::tree::support`), `Tree::set_support_source`, `Tree::support_source`, `Tree::annotation_number`, `TreeView::set_support_source`, and `split_entries`, `is_support_key`, and `annotation_number` in `parser::tree`. Support read from annotations also accepts `label`, `bs`, `support`, and `ufboot` keys. `annotation_keys` splits slash-joined keys and leaves out the key that gives support.
- Extracted the generic color library and renderer-agnostic plotting engine (`color`, `spec`, and feature-gated `fonts`, `render`, `batch`, and `pdf`) into a new standalone `segul-plot` crate so external programs can reuse the plotting and color API without depending on `segul-core`. `segul-core` retains SEGUL-specific `color::residue` and summary plot presets and re-exports `segul-plot` modules for compatibility.
- `TreeSummaryStats` adds `support_histogram` and `top_topologies`, and `TreeDistanceMetricSummary` adds a per-metric `histogram`, using the new `ValueHistogram` type. The fields are optional in `report.json`, so older reports still load.
- Added `segul_core::core::tree::distance` (`TreeDistance`, `TreeDistanceOptions`, `TreeDistanceMetric`, `TreeDistanceMode`, `TreeMatrixDiagonal`, `compute_tree_distances`, `compute_tree_distances_with_compute`, `compute_target_distances`, `compute_two_set_distances`), `ComputeBackend::tree_split_distances` + `segul_gpu::kernels::tree_distance`, `segul_core::plot::tree` (`TreeDistancePlot`, `plot_tree_distance`), and `TaskKind::TreeDistance` / `TreeDistanceParams` / `TreeDistanceStats` under the `tree` feature, plus `stats::distance::MatrixTriangle`.
- Added `segul_core::core::tree::summary::TreeSubsample` and the `TreeDistanceOptions::subsample` field, recorded as `subsample` in `TreeDistanceParams` and `trees_thinned` in `TreeDistanceStats`.
- `TreeConversion::with_progress` and `TreeEstimation::with_progress` report progress per file and can cancel a run, like the other tasks.
- Added `segul_core::core::tree::compare` (`TreeComparison`, `TipAssociation`, `TipLink`, `CladeStatus`, `ConflictLink`, `Side`, `untangle`, `count_crossings`, `visible_y`) under the `tree` feature, for comparing two trees by clade and laying them out side by side. `TreeView::reorder_children` sets the child order of several nodes at once.
- Added `TreeComparison::link_status` with `LinkStatus` (shared or moved tips), and `links_under` and `matching_node` in `segul_core::core::tree::compare`, for highlighting a clade's links and rooting the other tree on the matching clade.
- Added `segul_core::core::tree::tanglegram` (`TanglegramFigure`, `TanglegramScene`, `TanglegramLink`, `TanglegramStyle`) under the `tree` feature, which draws two trees facing each other with colored lines between linked tips and renders PDF, PNG, or SVG with the `typst` feature. `TanglegramFigure::to_panel_content` places it as a panel of a composed figure.
- Added `segul_core::core::tree::rename` under the `tree` feature: `TreeRenaming` writes renamed trees from `TreeRenameParameters` (a name map or a `TipRename` rule), and `TipRenamer` applies a rule to one name. `TipRename` moved here from `tip_label`, which still re-exports it. Added `TaskKind::TreeRename` and `TreeRenameParams`; exhaustive matches on `TaskKind` or `TaskParameters` need the new variants.
- Added `segul_core::core::tree::tip_label` under the `tree` feature: `TipFormat` renames tip names for display (`TipRename`, matching sequence ID renaming), shows underscores as spaces, and splits names into italic and regular `TipSpan`s by an `ItalicRule`.
- Added `segul_core::core::tree::view` under the `tree` feature: `TreeView` lays out a tree in rows with foldable clades and returns only the branches in view (`segments`), plus `read_tree_at` and `count_trees` for multi-tree files. Values drawn over the tree come from the `TreeLayer` trait (`SupportLayer`, `BranchLengthLayer`, `AnnotationLayer`, `annotation_keys`), so new layers need no layout changes. `Tree::node_id` turns an index back into a `NodeId`.
- Added `reroot_on_branch` to `segul_core::core::tree::estimate`, and `TreeView::root_on`, `root_at_midpoint`, `restore_root`, and `is_rerooted`. `reroot_outgroup`, `reroot_midpoint`, and `reroot_on_branch` keep internal labels and annotations with their branches and return an error for networks.
- Added `TreeView::rotate`, which reverses the order of the clades below a node. `ladderize` drops rotations, even for the current order.
- `TreeView::y` gives a node's exact height in rows. `Segment::Branch` gains `y` and `Segment::Connector` gains `top_y` and `bottom_y`, so viewers that draw between rows can center clades exactly; `row`, `top`, and `bottom` are now those heights rounded. Code that matches these variants without `..` needs the new fields.
- Added `TreeScale::Height`, `TreeView::has_heights`, `age_at`, and `interval_x`, `LayerValue::Range` for two-number annotations such as HPD intervals, `LayerValue::format` for a set number of decimals, and `tip_values_vary`. `interval_x` gives no span for tips whose interval is `{0,0}`.
- `OverviewPlot` gains `y_label`, `y_lo`, `y_hi`, and `y_log` for y-axes, and `OverviewKind::aligns_with` tells whether a plot's range is the tree's positions. Tip depth density now spans the tree's positions, and node age density does too on the Height scale. Code that builds `OverviewPlot` needs the new fields.
- Added `segul_core::timescale` under the `tree` feature: `Chart` holds the ICS chart (bundled copy in `Chart::bundled`, JSON loading with `validate`, `cite`, `interval_at`), `resolve_chart` picks the newer of a cached and the bundled chart, `theme::ChartColors` colors intervals for each `TimescaleTheme`, and `band` maps tree ages to intervals (`AgeScale`, `RankSelection`, `bands`). The new `timescale-update` feature adds `ttl` (convert the ICS `chart.ttl`) and `update` (download the latest release). Added `color::Lab` and `color::delta_e`.
- Added `TreeView::ladderize`, `ladder`, and `interval_extent`, `segul_core::core::tree::overview` (lineages through time, tip depths, branch lengths, support, node ages, histograms, kernel densities, and ready-to-draw `overview_plot`), and `segul_core::core::tree::shape` (vertical, circular, and unrooted whole-tree layouts). Exhaustive matches on `TreeScale` or `LayerValue` need the new variants.
- Added `segul_core::core::tree::summary` (`TreeSummarization`, `summarize_trees`, `TreeSummaryOptions`, `TreeSummaryResult`, `SummaryMethod`, `BranchLengthStrategy`, `BurninSpec`, `ProgressReporter` support), chunked parallel tree readers (`count_trees_file`, `read_trees_chunked_par`), `Tree::taxon_id`, annotation-preserving tree rooting, and `TaskKind::TreeSummary` / `TreeSummaryParams` / `TreeSummaryStats` under the `tree` feature.
- Added `segul_core::core::tree::estimate` (`TreeEstimation`, `estimate_matrix`, `DistanceMatrix`, `TreeMethod`, `estimate_nj`, `estimate_bionj`, `estimate_upgma`, `estimate_parsimony`, `reroot_outgroup`, `reroot_midpoint`) and `TaskKind::TreeInfer` / `TreeInferParams` / `TreeInferStats` under the `tree` feature, widening `stats::distance` to `#[cfg(any(feature = "align", feature = "tree"))]`.
- Added `segul_core::report` (`RunReport`, `RunReportBuilder`, `ReportContext`, `ChecksumMode`, `verify_report`, `rerun_report`, `rerun_workflow`, `WorkflowRecipe`, `render_methods`, and `compat::parse_report_payload` for reading unified `report.json` (Schema v2 or later) and legacy flat `*-report.json`).
- `ComputeBackend` has new defaulted methods `gpu_dispatches`, `reset_gpu_dispatches`, and `used_device_info`. Tasks reset the count when they start and record `used_device_info` in the report. `segul_gpu::GpuContext` counts its GPU kernel calls and adds `is_integrated`.
- `ComputeBackend` has new defaulted methods `offloads_pairwise_counts` and `offloads_parsimony`. Distance and parsimony tasks check them before building GPU inputs.
- `segul_gpu::GpuContext::try_new` opens the GPU client on the first offloaded kernel unless `force_gpu` is set. If it then fails to open, kernels fall back to the CPU and `device_info` reports the CPU.
- `segul_gpu::GpuConfig` adds `integrated_pairwise_max_bytes` (default `DEFAULT_INTEGRATED_PAIRWISE_MAX_BYTES`, 128 MiB).
- `PlatformInfo` gains `os_version`, `kernel_version`, `target`, `cpu_model`, `cpu_cores`, `memory_bytes`, `gpu_accelerated`, `gpu_backend`, and `gpu_model`, and `RunReportBuilder::compute_device` records the compute device a task used. `SCHEMA_VERSION` is now 3.
- Updated `AlignReport::from_json`, `ContigReport::from_json`, `DistanceReport::from_json`, and `ReadReport::from_json` to deserialize both unified (Schema v2 or later) and legacy flat JSON reports, and sorted input file discovery in `helper::finder`.
- Added byte-slice helpers for alphabet validation, distance encoding, translation (`codon_table`, `translate_bytes`), and streaming FASTA reading (`for_each_record`).
- Added `SiteRange` in `helper::types` and extended `Partition` with `ranges: Vec<SiteRange>`, `model: Option<String>`, and helpers (`from_range`, `from_ranges`, `effective_ranges`, `has_stride`, `max_site`, `sorted_site_positions`, `contiguous_site_runs`).
- Added `PartitionTrack` and `PartitionBlock` in `core::align::view` to find and look up the partitions of an alignment, and `AlignmentView::range_stats` for gap and variable-site shares of any run of sites.
- Added fallible `PartitionParser::try_parse`, `PartWriter::try_write_partition`, `PartitionConverter::try_convert`, `AlignmentSplitting::try_split`, and `helper::partition::infer_partition_fmt`.
- `ReadMetrics` and `SampleReadReport` add error-rate quality, expected-error, complexity, homopolymer, relative-position, length × quality, and FASTQ header metadata fields (all `#[serde(default)]` for compatibility with older `read-report.json` files).
- New `stats::fastq::cohort` module (`PairedReadSummary`, `CohortSummary`, `CohortOutlier`, `pair_samples`, `summarize_cohort`) and `ReadReport::from_samples`, plus technology-aware `QcProfile`, `effective_profile`, `qc_checks_with_profile`, and `pair_qc_checks` in `stats::fastq::qc`.
- New `stats::fastq::qc` module with the read quality checks and their thresholds (`QcRule`, `QcCheck`, `qc_checks`, `overall_status`), shared by the terminal and SEGUI viewers.
- New `stats::contig_report::ContigReport`, which serializes with serde and reads with `from_path`. `ContigSummary` adds `length_distribution`, binned by `stats::contigs::LENGTH_BIN_EDGES`.
- `CommonStats` and `NStats` stay zero for empty input, and `CommonStats` gives an SD of 0 for one value.
- Added `segul_core::core::tree::support` under the `tree` feature: `SupportScheme` (bootstrap, UFboot, posterior, SH-aLRT with UFboot, and custom cutoffs) sorts node support into `SupportClass::Strong` and `Weak`, `SupportClassifier` reads a tree's support scale once, and `node_support` returns both values of labels such as `82.1/99`.
- Added `SupportParts` (named values of labels such as `82.1/0.97/99`, with guessed or given names), `is_support_label`, `SupportPartLayer`, and `support_layers` to `segul_core::core::tree`. `SupportClassifier` now reads its value by name, with each value on its own scale, and gains `with_parts`, `with_part`, `part`, `part_name`, and `parts`. It is `Clone` but no longer `Copy`. `TreeView::named_clades` skips support labels with several values, and `overview::support_values` reads UFboot or the first value from them.
- Added `Tree::support_parts` and `segul_core::core::tree::support::node_support_parts`, which keep a missing value such as `NA` in `82/NA/99` as `None` in its place. `SupportParts`, `SupportClassifier`, `SupportPartLayer`, collapsing, and the support overview read values by position, and `is_support_label` accepts labels with missing values. `node_support` and `Tree::support_values` still skip missing values.
- Added `segul_core::core::tree::collapse` under the `tree` feature: `CollapseRule` (cutoff and value), `collapse_tree`, and the `TreeCollapse` task with `TaskKind::TreeCollapse` and `TreeCollapseParams` reports. `TreeView` gains `set_collapse`, `is_collapsed`, `collapsed_count`, `collapse_rule`, `source_tree`, `source_id`, and `collapsed_id`; rerooting a collapsed view reroots the tree before collapsing. `SupportParts::default_part` gives UFboot or the first value, and the support overview reads the tree before collapsing.
- `RerunOptions` gains `input_overrides` and `aux_overrides` to replace a workflow step's input files. New `rerun_workflow_step` runs one step at a time, reading earlier steps' reports from the output folder, `rerun_recipe` runs an in-memory `WorkflowRecipe`, and `find_step_report`, `find_step_report_path`, and `workflow_output_dir` locate step outputs. `WorkflowRecipe` gains `input_steps`, `first_file_step`, `dependents`, and `validate`.
- Added `segul_core::report::batch`: `WorkflowSample`, `SampleLayout`, `discover_samples`, `collect_step_files`, `rerun_workflow_batch`, `rerun_recipe_batch`, `SampleOutcome`, `BatchResult`, and `write_batch_summary`.
- `AlignmentView::chunk_stats` and `ChunkStat` are renamed to `window_stats` and `WindowStat`. The old names remain as deprecated aliases.
- `WindowStat` adds `informative_fraction`, the share of parsimony-informative sites. New `AlignmentView::site_profile` splits the whole alignment into even runs of sites for overview graphs, and `AlignmentView::occupancy_grid` gives the share of cells with data per taxon bin and site bin for missing-data maps.

Breaking Changes:

- `segul align summary` CSV headers are renamed so every count sits next to its proportion: `ntax` → `taxa`, `chars_count` → `chars`, `site_count` → `sites`, `proportion_cons_sites` → `prop_conserved_sites`, `proportion_var_sites` → `prop_variable_sites`, `parsimony_informative_sites` → `informative_sites`, `proportion_pars_inf_sites` → `prop_informative_sites`, `proportion_missing_data` → `prop_missing_data`, `locus_counts` → `loci`, and `GC_content`/`gc_content`, `AT_content`/`at_content` → `prop_gc`, `prop_at`. DNA tables add `gc_count`, `at_count`, and `prop_nucleotides`; `nucleotides` is now always a count (it was a proportion in the taxon tables). Alignment plots read both the new and old names.
- `segul align summary --per-locus` writes the per-locus tables to `per_locus/` instead of the output folder.
- `AlignSummaryFiles` has a new `per_locus_dir` field, and `LocusReport` and `TaxonReport` have new fields, so struct literals need updating.
- `PartitionParser` now preserves strided codon ranges (`\3`) and subset names faithfully instead of stripping `\3` and collapsing `_Subset1`/`_Subset2`/`_Subset3` lines into a single unstrided range.
- `SummaryMode::Default` is renamed to `SummaryMode::Basic`, and `SummaryMode::default()` now returns `SummaryMode::Complete`. `SummaryMode::from_str` still accepts `"default"` as an alias for `Basic`.
- The per-sample read summary CSV is written as `read-summary.csv` instead of `default-read-summary.csv`.
- `ContigSummaryHandler::summarize` and `try_summarize` return `ContigSummaryFiles` instead of the summary path.
- `RerunOptions` has two new fields, so struct literals must set them or end with `..Default::default()`.
- `WindowStat` has a new `informative_fraction` field, so code that builds it as a struct literal must set it.
- `segul_gpu::GpuConfig` has a new `integrated_pairwise_max_bytes` field, so struct literals must set it or end with `..GpuConfig::default()`.
- `PlotSpec` has new `y_min`, `y_max`, and `zones` fields and `Series` has new `color` and `dashed` fields, so struct literals must set them. `PlotSpec::new` and the `Series` constructors set them already.
- `TreeScene` has new `clade_boxes`, `highlights`, and `clade_bars` fields `TreeLegend` a new `names` field, and `TreeFigureStyle` a new `scale_bar_align` field, so struct literals must set them or end with `..Default::default()`.
- `SeqMatrix` is now a contiguous byte-backed struct instead of `IndexMap<String, String>`, `FastaReader` returns `Vec<u8>` sequences, and `Sites` counts site patterns case-insensitively.

Migration:

- Update `segul-core` callers reading `SeqMatrix` or `FastaReader` to work with `&[u8]` / `Vec<u8>` and `SeqMatrix` methods (`get`, `iter`, `insert`) instead of `String` / `IndexMap`.
- Callers expecting `PartitionParser` to collapse codon subsets into a single whole-locus range should read each subset entry directly or combine ranges across subsets explicitly.
- Replace `SummaryMode::Default` with `SummaryMode::Basic` in Rust callers, and pass `--mode basic` on the CLI if you only want the single CSV without Complete mode outputs.
- Use `files.summary` for the CSV path and `files.report` for the JSON report.
- Add `..Default::default()` to `RerunOptions { ... }` literals.

## v0.25.0 - 2026-11-09

New Features:

- `segul view align`: an interactive terminal alignment viewer, laid out like the SEGUI viewer, for one or many alignments. It detects DNA or amino acids, offers light and colorblind-safe themes, and opens large FASTA files quickly.
- `segul view summary`: browse alignment, distance, and read summary reports in the terminal with sortable tables, bar charts, histograms, and heatmaps.
- Summary commands can write charts as PNG or SVG with `--plot`, with colorblind-safe palettes and WCAG 2.2 AA contrast.
- `segul align summary` and `segul align distance` also write JSON reports with every statistic of the run.
- `segul read summary` adds read length median, SD, and N50, Q20 and Q30 bases, and per-read mean quality. Complete mode adds per-position quality and N content, length, quality, and GC distributions, duplication, overrepresented sequences, and adapter content.
- The read quality offset is detected from the reads, and quality scores above 'J', such as PacBio HiFi, are supported.
- Gzip and BGZF FASTQ files are recognized from their content, regardless of extension. Malformed records stop the run with the file name and read number instead of being skipped.

Performance:

- `segul read summary` reads each file once and summarizes it on all cores. On a 2-million-read file, complete mode went from 8.5 s to 0.3 s for plain FASTQ and from 9.3 s to 0.9 s for gzip. Memory stays low with many files (214 MB for 25 files).

Library Changes:

- New `core::align::view::AlignmentView` reads alignments in tiles for interactive viewers.
- New `color` module, available without features: palettes, colormaps, residue colors, chart tokens, color vision deficiency simulation, and WCAG contrast helpers. `plot::color` re-exports it.
- New `plot` feature (default) builds charts from summary files with `PlotSpec` and writes them with `PlotRenderer`. `plot::batch::PlotWriter` and the `plot_*_summary` functions write all charts for a summary.
- New report types that serialize with serde: `stats::align_report::AlignReport`, `stats::distance_report::DistanceReport`, and `stats::fastq::report::ReadReport`, each with `from_path`.
- Summary functions return the files they wrote (`AlignSummaryFiles`, `ReadSummaryFiles`, `DistanceFiles`, or a path).
- New `stats::fastq::FastqAnalyzer`, `parser::summary_csv::SummaryCsv`, `ReadDistSummaryWriter`, and `ReadReportWriter`.
- New `helper::progress::ProgressReporter` reports progress and supports cancellation for read, contig, and MAF tasks via `with_progress`.
- `GenomicReadSummary::try_summarize` and `ContigSummaryHandler::try_summarize` return errors instead of panicking. Contig summary rows follow the input file order.
- The `read` feature uses `noodles` only for BGZF, adds `memchr` and `xxhash-rust`, and uses the `zlib-rs` backend for gzip.

Breaking Changes:

- Library: `FastqMappedRead` and `FastqSummary::summarize_map` are removed. Per-position statistics are in `SampleReadReport::positions`, and `ReadPosSummaryWriter::write` takes `&[SampleReadReport]`.
- Library: code that builds `AlignSummaryFiles`, `ReadSummaryFiles`, or `DistanceFiles` directly must set the new `report` (and `distributions`) fields.
- Library: `SeqReadFmt` no longer decides decompression. It is detected from the file content.

Bug Fixes:

- Fix a missing `-i` input file on Windows reporting "Empty folders!" instead of naming the file.

## v0.24.0 - 2026-10-21

Installation:

- Install the CLI on Linux and macOS with one command:

  ```bash
  curl -fsSL https://segul.app/install.sh | sh
  ```

  The script installs the right binary for your system to `~/.local/bin` without root access, and uses the static Linux build on systems with GLIBC older than 2.34. Options include `--dir`, `--version`, `--musl`, and `--uninstall`, passed after `sh -s --`.

Library Changes:

- The library code now lives in a new crate, [`segul-core`](https://crates.io/crates/segul-core). The `segul` crate is the command-line app.
- `segul-core` uses Cargo features to enable only what you need: `align`, `sequence`, `read`, `contig`, and `maf`. All features are on by default. For example:

  ```toml
  segul-core = { version = "0.24", default-features = false, features = ["read"] }
  ```

- Library code no longer depends on `clap` or `dialoguer`. `noodles` is only needed by the `read` feature.

Migration:

- Replace `segul::` with `segul_core::` in your imports.
- `segul` still re-exports `core`, `helper`, `parser`, `stats`, and `writer` from `segul-core`, so existing code keeps compiling. These re-exports will be removed in a future release.

Breaking Changes:

- MAF conversion is now `segul maf convert` (was `segul maf maf`), matching the documentation.
- `--bed <FILE>` replaces `--reference <FILE> --from-bed`. The BED file is optional.
- The MAF output format option is now `-F/--output-format`, like other commands (was `-t`). NEXUS output is supported. The default output directory is `Maf-Convert`.
- Sample names drop the assembly suffix of MAF sources (`hg18.chr7` becomes `hg18`), so each species is one sample across blocks. Use `--full-source-name` to keep full names.
- Blocks that match no BED region are no longer written by default. Use `--write-unmatched` to write them to `unmatched/` (was `missing-refs/`).
- `-d` finds `.maf` and `.maf.gz` files directly in the directory, without searching subdirectories, like other commands.
- Library: `MafReader` yields `anyhow::Result<MafParagraph>`, `MafConverter` uses a builder and returns a `MafConvertReport`, and `BedParser::parse` takes `&self` and returns `anyhow::Result`.

New Features:

- `segul maf summary`: per-file and per-species MAF statistics (blocks, alignment length, reference coverage, gaps) written to CSV.
- `segul maf convert` with a BED file assigns each block to every locus it overlaps on the same chromosome, clips it to the locus (`--no-clip` keeps whole blocks), and merges blocks of a locus across all input files, padding missing species with gaps. A `maf_convert.csv` report lists every locus.
- `segul maf convert` without a BED file writes one file per block, or one per reference chromosome with `--group-by chrom`.
- Block filters: `--min-block-len`, `--min-species`, `--min-score`, and `--species` or `--species-file` to keep only listed species.
- `--strand-aware` reverse complements loci on the minus strand of the BED file.
- `--ref-species` sets the reference species. It defaults to the first species of the first block.
- Gzipped MAF (`.maf.gz`) and BED (`.bed.gz`) files are read directly.
- `segul sequence transpose`: transpose locus alignments into per-sample sequence files. Each sample gets its own file with one sequence per locus, labeled by locus name, with gaps and missing data removed.
- `segul align distance`: compute pairwise genetic distances for each alignment. Supports uncorrected p-distance, Jukes-Cantor (JC69), Kimura 2-parameter (K2P), Tamura-Nei (TN93), and Poisson (amino acid) models, using pairwise deletion for gaps, missing data, and ambiguous characters. Writes a square distance matrix for each locus to `per_locus/` (use `--triangle lower` or `--triangle upper` to leave the other triangle empty, and `--diagonal zero`, `blank`, or `na` to set the diagonal) and a summary of each locus's distances (min, max, mean, median, SD) to the output directory.
- `segul align distance` group means: group samples into populations or species with `--group-delimiter` and `--group-fields` (e.g. `_` and 2 turn `Rattus_rattus_FMNH1` into `Rattus_rattus`), `--group-regex`, `--group-file` (a CSV/TSV with sample and group columns), or `--group-auto` to detect the delimiter and field count from sample IDs. Writes within- and between-group mean distances for each locus to `per_locus_group/`, and pooled over all sample pairs of all loci to `<prefix>_group_mean.csv`, with pair counts in `<prefix>_group_pairs.csv`. The group mean matrices hold the within-group mean on the diagonal by default. Use `--diagonal mean` or `max` for the mean or highest distance within each group, or `zero`, `blank`, or `na`.
- `segul align distance --long`: write the pairwise distances of all loci to one long table, `<prefix>_pairwise_long.csv` (locus, samples, groups, compared sites, distance), and with grouping, group statistics (pairs, mean, SD, min, max) per locus and pooled to `<prefix>_group_long.csv`.

Performance:

- NEXUS files are now read line by line instead of loading whole blocks into memory. Peak memory for a NEXUS file drops from about 3× to 1× the file size. Commands that only need sample IDs (such as `segul sequence id` and the indexing step of `segul align concat`) stop reading after the IDs and use only a few MB.
- Interleaved NEXUS and PHYLIP output is written directly from the alignment instead of copying it into chunks first. Peak memory drops from about 2.4× to 1× the alignment size.
- DNA and amino acid validation uses a lookup table instead of searching the alphabet for every character. Converting alignments is about 5× faster for all input formats (for example, 2.5 s to 0.45 s for a 400 MB NEXUS file).
- `segul contig summary` counts bases with a byte histogram and is 5–10× faster (2.1 s to 0.27 s for 400 MB of contigs).
- `segul align concat` parses alignments in parallel and appends them without extra copies. In our tests, concatenating 2,000 loci took 0.37 s instead of 1.2 s, and 60 large loci (1.1 GB) took 1.1 s and 1.2 GB of memory instead of 8.0 s and 2.7 GB.
- The FASTA and PHYLIP parsers reuse one line buffer and split sample IDs from sequences faster. Reading IDs from a PHYLIP file is about 4× faster.

Dependencies:

- Update dependencies, including `rand` and `time`, to resolve security advisories.
- Replace the unmaintained `tempdir` crate with `tempfile`, which removes the vulnerable `remove_dir_all` dependency.

Bug Fixes:

- Fix the taxon order of `segul align concat` output changing between runs. Taxa now appear in the order they are first found in the sorted input files. The same fix applies to other commands that collect IDs across files.
- Fix MAF conversion without a BED file failing when a reference has more than one block.
- Fix BED files with four columns failing to parse because of the line ending. BED lines with CRLF endings, blank lines, or too few columns are handled or reported with the line number.
- Fix MAF blocks of the same locus overwriting each other instead of being joined.
- Fix BED matching that used only the start position and ignored the chromosome.
- Fix consecutive MAF blocks merging when a file with CRLF line endings is read on Linux or macOS.
- Fix negative MAF block scores being ignored.

## v0.23.2 - 2026-01-30

- Add Windows ARM64 support.

## v0.23.1 - 2026-01-30

- Fix ARM support for Linux.

## v0.23.0 - 2026-01-30

New Features:

- [Convert alignments to unaligned sequences](https://www.segul.app/docs/cli-usage/align-unalign).
- [Add sequence to an existing sequence files/alignments](https://www.segul.app/docs/cli-usage/sequence-add).
- [Trim alignments](https://www.segul.app/docs/cli-usage/align-trim).
- New options for filtering alignments ([see details](https://www.segul.app/docs/cli-usage/align-filter)):
  - Minimum or maximum sequence length.
  - Minimum or maximum of parsimony informative sites
  - Minimum taxon counts
  - Based on user-defined list of sequence IDs.

Breaking Changes:

- Filtering argument changes for better consistency (see [docs](https://www.segul.app/docs/cli-usage/align-filter)).
- Remove `--ntax` option from [alignment filtering](https://www.segul.app/docs/cli-usage/align-filter) because by default SEGUL automatically and fastly counts the number of unique taxa across all input alignments.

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
- Clearer command help output (now use [clap](https://docs.rs/clap/latest/clap/) v3).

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
