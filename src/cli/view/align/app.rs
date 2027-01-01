//! Viewer state and key bindings.
//!
//! Key bindings follow VS Code. Drawing lives in `ui`; this module only
//! changes state, so it can be tested without a terminal.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use segul_core::report::ReportContext;

use crate::cli::view::count;
use crate::core::align::view::{
    AlignmentTotals, AlignmentView, CodonFrame, PartitionTrack, StopSummary, WindowStat,
};
use crate::helper::types::{DataType, GeneticCodes, InputFmt};

use super::edit::with_report_note;
use super::palette::{ColorMode, Translation};
use super::trim::{TrimPanel, TrimSettings};

mod keys;

/// Cell widths, in terminal columns per site.
pub(super) const ZOOM_LEVELS: [usize; 3] = [1, 2, 3];
const DEFAULT_ZOOM: usize = 1;
const JUMP_SITES: usize = 10;
const MIN_NAME_WIDTH: u16 = 6;
const MAX_NAME_WIDTH: u16 = 60;
pub(super) const DEFAULT_NAME_WIDTH: u16 = 16;

/// Popups and prompts over the alignment.
#[derive(Debug, PartialEq)]
pub(super) enum Overlay {
    None,
    /// Go-to prompt, with the partition suggestion picked by ↑ or ↓.
    GoTo {
        input: String,
        index: Option<usize>,
    },
    Find(String),
    Files {
        query: String,
        index: usize,
    },
    Help,
    /// New name for the taxon under the cursor.
    Rename(String),
    /// Path to save the edited alignment to.
    SaveAs(String),
    /// A yes or no question.
    Confirm(Prompt),
    /// Trimming criteria, with the sites they remove shown in the grid.
    Trim(Box<TrimPanel>),
}

/// Questions asked before saving over the file or losing edits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Prompt {
    Save,
    Quit,
    /// Open another file.
    Open(usize),
}

/// Whether keys only look around or also edit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Mode {
    View,
    Edit,
}

/// What the overview strip above the alignment shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum OverviewMode {
    /// Residue colors of a few sampled taxa.
    Residues,
    /// Share of taxa with data at each site.
    Occupancy,
    /// Share of variable and parsimony-informative sites.
    Variable,
    /// Mean Shannon entropy of the sites.
    Entropy,
    /// Share of G and C among the bases.
    Gc,
    /// Share of residues that are ambiguity codes.
    Ambiguous,
    /// Data and gaps of every taxon.
    Missing,
    /// Stop codons along the alignment.
    Stops,
}

impl OverviewMode {
    pub(super) fn next(self) -> Self {
        match self {
            OverviewMode::Residues => OverviewMode::Occupancy,
            OverviewMode::Occupancy => OverviewMode::Variable,
            OverviewMode::Variable => OverviewMode::Entropy,
            OverviewMode::Entropy => OverviewMode::Gc,
            OverviewMode::Gc => OverviewMode::Ambiguous,
            OverviewMode::Ambiguous => OverviewMode::Missing,
            OverviewMode::Missing => OverviewMode::Stops,
            OverviewMode::Stops => OverviewMode::Residues,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            OverviewMode::Residues => "Residues",
            OverviewMode::Occupancy => "Site occupancy",
            OverviewMode::Variable => "Variable sites",
            OverviewMode::Entropy => "Shannon entropy",
            OverviewMode::Gc => "GC content",
            OverviewMode::Ambiguous => "Ambiguous residues",
            OverviewMode::Missing => "Missing data",
            OverviewMode::Stops => "Stop codons",
        }
    }

    pub(super) fn needs_dna(self) -> bool {
        matches!(self, OverviewMode::Gc | OverviewMode::Stops)
    }

    /// Whether the graph counts every site, so totals come at no cost.
    pub(super) fn is_site_graph(self) -> bool {
        matches!(
            self,
            OverviewMode::Occupancy
                | OverviewMode::Variable
                | OverviewMode::Entropy
                | OverviewMode::Gc
                | OverviewMode::Ambiguous
        )
    }
}

/// What the sidebar lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum SidebarTab {
    Windows,
    Partitions,
}

/// Screen areas from the last draw, used to place mouse clicks.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Areas {
    pub(super) names: Rect,
    pub(super) grid: Rect,
    pub(super) overview: Rect,
    pub(super) divider: Rect,
    pub(super) track: Rect,
    /// Inside of the sidebar border.
    pub(super) sidebar: Rect,
}

/// Lines per sidebar entry: label, statistics, and bar.
pub(super) const SIDEBAR_LINES: usize = 3;

pub(super) struct App<'a> {
    pub(super) files: &'a [PathBuf],
    pub(super) file_index: usize,
    input_fmt: &'a InputFmt,
    datatype: &'a DataType,
    pub(super) view: AlignmentView,
    /// Partitions of a concatenated alignment, when found, on the sites
    /// left after edits.
    pub(super) partitions: Option<PartitionTrack>,
    // Partitions as read for the file, before edits.
    pub(super) source_partitions: Option<PartitionTrack>,
    pub(super) mode: Mode,
    /// Site where a range marked for deletion starts.
    pub(super) site_mark: Option<usize>,
    /// How reports of saved files are written.
    pub(super) report_context: ReportContext,
    /// Last choices in the trim panel.
    pub(super) trim_settings: TrimSettings,
    pub(super) row: usize,
    pub(super) site: usize,
    pub(super) top_row: usize,
    pub(super) left_site: usize,
    pub(super) zoom: usize,
    pub(super) color: ColorMode,
    pub(super) translation: Translation,
    /// Reading frame, 0 to 2, counted from each partition when there are any.
    pub(super) frame: usize,
    pub(super) genetic_code: GeneticCodes,
    /// NCBI table number of the genetic code, for the toolbar.
    pub(super) table: String,
    // Stop codons of the current frame, counted on first use.
    pub(super) stops: Option<StopSummary>,
    pub(super) overview: OverviewMode,
    /// Site profile of the last overview width, kept between draws.
    pub(super) profile: Option<(usize, Vec<WindowStat>)>,
    /// Statistics of the whole alignment, kept between draws.
    pub(super) totals: Option<AlignmentTotals>,
    /// Stop profile of the last overview width, frame, and genetic code.
    pub(super) stop_profile: Option<(usize, usize, GeneticCodes, Vec<usize>)>,
    pub(super) letters: bool,
    pub(super) window_size: usize,
    pub(super) selected: BTreeSet<usize>,
    anchor: Option<usize>,
    pub(super) show_sidebar: bool,
    pub(super) sidebar_tab: SidebarTab,
    pub(super) name_width: u16,
    pub(super) overlay: Overlay,
    /// Last search, kept for F3 after the prompt closes.
    pub(super) find_query: String,
    /// A short note shown in the status bar until the next key.
    pub(super) message: Option<String>,
    // Waiting for the second key of a Ctrl+K chord.
    is_chord: bool,
    resizing: bool,
    /// FASTA text to send to the terminal clipboard.
    pub(super) clipboard: Option<String>,
    pub(super) should_quit: bool,
    /// Rows and columns of the grid in the last draw.
    pub(super) grid_rows: usize,
    pub(super) grid_cols: usize,
    pub(super) areas: Areas,
}

impl<'a> App<'a> {
    pub(super) fn new(
        files: &'a [PathBuf],
        input_fmt: &'a InputFmt,
        datatype: &'a DataType,
        view: AlignmentView,
        window_size: usize,
        table: &str,
        frame: usize,
    ) -> Self {
        let (partitions, message) = detect_partitions(&files[0], &view);
        Self {
            files,
            file_index: 0,
            input_fmt,
            datatype,
            view,
            sidebar_tab: if partitions.is_some() {
                SidebarTab::Partitions
            } else {
                SidebarTab::Windows
            },
            source_partitions: partitions.clone(),
            partitions,
            mode: Mode::View,
            site_mark: None,
            report_context: ReportContext::default(),
            trim_settings: TrimSettings::default(),
            row: 0,
            site: 0,
            top_row: 0,
            left_site: 0,
            zoom: DEFAULT_ZOOM,
            color: ColorMode::Base,
            translation: Translation::Off,
            frame: frame % 3,
            genetic_code: table.parse().unwrap_or(GeneticCodes::StandardCode),
            table: table.to_string(),
            stops: None,
            overview: OverviewMode::Residues,
            profile: None,
            totals: None,
            stop_profile: None,
            letters: true,
            window_size,
            selected: BTreeSet::new(),
            anchor: None,
            show_sidebar: false,
            name_width: DEFAULT_NAME_WIDTH,
            overlay: Overlay::None,
            find_query: String::new(),
            message,
            is_chord: false,
            resizing: false,
            clipboard: None,
            should_quit: false,
            grid_rows: 1,
            grid_cols: 1,
            areas: Areas::default(),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.files[self.file_index]
    }

    /// Sites that fit across the grid.
    pub(super) fn grid_sites(&self) -> usize {
        (self.grid_cols / self.zoom).max(1)
    }

    pub(super) fn window_count(&self) -> usize {
        self.view.length().div_ceil(self.window_size).max(1)
    }

    pub(super) fn window(&self) -> usize {
        self.site / self.window_size
    }

    /// Sites the cursor and view may reach.
    pub(super) fn site_range(&self) -> (usize, usize) {
        (0, self.view.length().max(1))
    }

    /// Partition blocks suggested for go-to `input`: those whose name holds
    /// the text before any `:`. Exact and prefix matches come first.
    pub(super) fn goto_matches(&self, input: &str) -> Vec<usize> {
        let Some(track) = &self.partitions else {
            return Vec::new();
        };
        let name = input.split(':').next().unwrap_or("").trim().to_lowercase();
        if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) {
            return Vec::new();
        }
        let mut matches: Vec<(u8, usize)> = track
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let block = b.name.to_lowercase();
                let rank = if block == name {
                    0
                } else if block.starts_with(&name) {
                    1
                } else if block.contains(&name) {
                    2
                } else {
                    return None;
                };
                Some((rank, i))
            })
            .collect();
        matches.sort_unstable();
        matches.into_iter().map(|(_, i)| i).collect()
    }

    /// Partition block under the cursor.
    pub(super) fn block(&self) -> Option<usize> {
        self.partitions.as_ref()?.block_at(self.site)
    }

    /// Entries the sidebar lists: partition blocks or windows.
    pub(super) fn sidebar_count(&self) -> usize {
        match (&self.partitions, self.sidebar_tab) {
            (Some(track), SidebarTab::Partitions) => track.len(),
            _ => self.window_count(),
        }
    }

    /// First sidebar entry shown when `shown` fit, keeping the current one
    /// near the top.
    pub(super) fn sidebar_first(&self, shown: usize) -> usize {
        let current = match (&self.partitions, self.sidebar_tab) {
            (Some(track), SidebarTab::Partitions) => self
                .block()
                .or_else(|| track.prev_block(self.site))
                .unwrap_or(0),
            _ => self.window(),
        };
        current
            .saturating_sub(shown / 3)
            .min(self.sidebar_count().saturating_sub(shown))
    }

    /// Statistics of `bins` even runs of sites, for the overview graphs.
    pub(super) fn site_profile(&mut self, bins: usize) -> &[WindowStat] {
        if self.profile.as_ref().is_none_or(|(b, _)| *b != bins) {
            self.profile = Some((bins, self.view.site_profile(bins)));
        }
        self.profile.as_ref().map_or(&[], |(_, p)| p)
    }

    /// Statistics of the whole alignment, for the site graphs.
    pub(super) fn totals(&mut self) -> &AlignmentTotals {
        self.totals.get_or_insert_with(|| self.view.totals())
    }

    /// Stop codons in `bins` even runs of sites, cached until frame, code,
    /// width, or alignment changes.
    pub(super) fn stop_profile(&mut self, bins: usize) -> &[usize] {
        let key = (bins, self.frame, self.genetic_code);
        let matches = self
            .stop_profile
            .as_ref()
            .is_some_and(|(b, f, g, _)| (*b, *f, *g) == key);
        if !matches {
            let frame = self.codon_frame();
            let profile = self.view.stop_profile(&frame, bins);
            self.stop_profile = Some((bins, self.frame, self.genetic_code, profile));
        }
        self.stop_profile.as_ref().map_or(&[], |(_, _, _, p)| p)
    }

    /// How codons lie over the sites: the frame, counted from each
    /// partition when there are any, and the genetic code.
    pub(super) fn codon_frame(&self) -> CodonFrame {
        let length = self.view.length();
        let mut anchors = Vec::new();
        if let Some(track) = &self.partitions {
            for b in &track.blocks {
                anchors.push(b.start);
                if b.end < length {
                    anchors.push(b.end);
                }
            }
        }
        CodonFrame::new(self.genetic_code, self.frame, &anchors)
    }

    /// Stop codons in the current frame, counted on first use.
    pub(super) fn stop_summary(&mut self) -> &StopSummary {
        let frame = self.codon_frame();
        self.stops
            .get_or_insert_with(|| self.view.stop_summary(&frame))
    }

    /// Files whose names contain the picker query, as indices into `files`.
    pub(super) fn matching_files(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        self.files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.to_string_lossy().to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect()
    }

    /// Rows whose names contain the search text.
    pub(super) fn find_matches(&self, query: &str) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        let query = query.to_lowercase();
        self.view
            .names()
            .iter()
            .enumerate()
            .filter(|(_, n)| n.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect()
    }

    /// Goes to `123` (a site), a partition, `partition:12` (a site within
    /// it), a taxon, or `taxon:123`. Partitions win over taxa of the same
    /// name; text matching only part of a partition name goes to the first
    /// such partition when no taxon matches.
    pub(super) fn go_to(&mut self, input: &str) -> Result<(), String> {
        if input.is_empty() {
            return Err(String::from("Enter a site, partition, or taxon."));
        }
        let (name, local) = match input.rsplit_once(':') {
            Some((name, site)) => (name.trim(), Some(site.trim())),
            None => (input, None),
        };
        if let Some(block) = self.partitions.as_ref().and_then(|t| t.find(name)) {
            return match local {
                Some(site) => self.go_to_partition_site(block, site),
                None => {
                    self.jump_to_block(block);
                    Ok(())
                }
            };
        }
        let length = self.view.length();
        let site_error = || format!("Enter a site from 1 to {}.", length);
        let (name, site) = match input.rsplit_once(':') {
            Some((name, site)) => (Some(name.trim()), Some(site.trim())),
            None if input.chars().all(|c| c.is_ascii_digit()) => (None, Some(input)),
            None => (Some(input), None),
        };
        let row = match name.filter(|n| !n.is_empty()) {
            Some(name) => match self.find_matches(name).first() {
                Some(&row) => row,
                None => {
                    if local.is_none()
                        && let Some(&block) = self.goto_matches(name).first()
                    {
                        self.jump_to_block(block);
                        return Ok(());
                    }
                    return Err(format!("No taxon or partition matches \"{}\".", name));
                }
            },
            None => self.row,
        };
        let site = match site {
            Some(site) => match site.parse::<usize>() {
                Ok(s) if (1..=length).contains(&s) => s - 1,
                _ => return Err(site_error()),
            },
            None => self.site,
        };
        self.jump_to(row, site);
        self.center_on_cursor();
        Ok(())
    }

    fn find_next(&mut self, forward: bool) {
        let matches = self.find_matches(&self.find_query);
        if matches.is_empty() {
            self.message = Some(if self.find_query.is_empty() {
                String::from("Press Ctrl+F to find a taxon.")
            } else {
                format!("No taxon matches \"{}\".", self.find_query)
            });
            return;
        }
        let next = if forward {
            matches.iter().find(|&&r| r > self.row).or(matches.first())
        } else {
            matches
                .iter()
                .rev()
                .find(|&&r| r < self.row)
                .or(matches.last())
        };
        if let Some(&row) = next {
            self.set_cursor(row, self.site);
        }
    }

    pub(super) fn move_row(&mut self, delta: isize) {
        let row = offset(self.row, delta, self.view.rows().saturating_sub(1));
        self.set_cursor(row, self.site);
    }

    // Goes to one-based `site` counted from the start of partition `block`.
    fn go_to_partition_site(&mut self, block: usize, site: &str) -> Result<(), String> {
        let Some(track) = &self.partitions else {
            return Ok(());
        };
        let block = &track.blocks[block];
        let sites = block.end - block.start;
        match site.parse::<usize>() {
            Ok(s) if (1..=sites).contains(&s) => {
                let target = block.start + s - 1;
                self.jump_to(self.row, target);
                self.center_on_cursor();
                Ok(())
            }
            _ => Err(format!(
                "Enter a site from 1 to {} in {}.",
                sites, block.name
            )),
        }
    }

    pub(super) fn move_site(&mut self, delta: isize) {
        let (start, end) = self.site_range();
        let site = offset(self.site, delta, end - 1).max(start);
        self.set_cursor(self.row, site);
    }

    /// Moves the cursor anywhere.
    fn jump_to(&mut self, row: usize, site: usize) {
        self.set_cursor(row, site);
    }

    /// Moves the cursor within the reachable sites and scrolls it into view.
    pub(super) fn set_cursor(&mut self, row: usize, site: usize) {
        let (start, end) = self.site_range();
        self.row = row.min(self.view.rows().saturating_sub(1));
        self.site = site.clamp(start, end.saturating_sub(1).max(start));
        self.anchor = None;
        self.scroll_to_cursor();
    }

    fn scroll_to_cursor(&mut self) {
        let rows = self.grid_rows.max(1);
        if self.row < self.top_row {
            self.top_row = self.row;
        } else if self.row >= self.top_row + rows {
            self.top_row = self.row + 1 - rows;
        }
        let sites = self.grid_sites();
        if self.site < self.left_site {
            self.left_site = self.site;
        } else if self.site >= self.left_site + sites {
            self.left_site = self.site + 1 - sites;
        }
        self.clamp_scroll();
    }

    fn center_on_cursor(&mut self) {
        self.top_row = self.row.saturating_sub(self.grid_rows / 2);
        self.left_site = self.site.saturating_sub(self.grid_sites() / 2);
        self.clamp_scroll();
    }

    /// Keeps the view inside the alignment.
    pub(super) fn clamp_scroll(&mut self) {
        let max_top = self.view.rows().saturating_sub(self.grid_rows.max(1));
        self.top_row = self.top_row.min(max_top);
        let (start, end) = self.site_range();
        let max_left = end.saturating_sub(self.grid_sites()).max(start);
        self.left_site = self.left_site.clamp(start, max_left);
    }

    fn scroll_rows(&mut self, delta: isize) {
        self.top_row = offset(self.top_row, delta, usize::MAX);
        self.clamp_scroll();
    }

    fn scroll_sites(&mut self, delta: isize) {
        self.left_site = offset(self.left_site, delta, usize::MAX);
        self.clamp_scroll();
    }

    fn row_end(&self) -> usize {
        let (start, end) = self.site_range();
        let len = self.view.row_len(self.row).max(1);
        (len - 1).clamp(start, end - 1)
    }

    pub(super) fn zoom_by(&mut self, step: isize) {
        let index = ZOOM_LEVELS
            .iter()
            .position(|&z| z == self.zoom)
            .unwrap_or(0);
        let index = offset(index, step, ZOOM_LEVELS.len() - 1);
        self.set_zoom(ZOOM_LEVELS[index]);
    }

    // Changes the cell width, keeping the center site in place.
    fn set_zoom(&mut self, zoom: usize) {
        let center = self.left_site + self.grid_sites() / 2;
        self.zoom = zoom;
        self.left_site = center.saturating_sub(self.grid_sites() / 2);
        self.clamp_scroll();
    }

    /// Moves to the start of the previous or next window.
    pub(super) fn step_window(&mut self, step: isize) {
        let window = offset(self.window(), step, self.window_count() - 1);
        let site = window * self.window_size;
        self.jump_to(self.row, site);
        self.left_site = site;
        self.clamp_scroll();
    }

    /// Moves to the start of the previous or next partition.
    fn step_partition(&mut self, step: isize) {
        let Some(track) = &self.partitions else {
            self.message = Some(String::from("No partitions found"));
            return;
        };
        let target = if step < 0 {
            track.prev_block(self.site)
        } else {
            track.next_block(self.site)
        };
        match target {
            Some(block) => self.jump_to_block(block),
            None if step < 0 => self.message = Some(String::from("At the first partition")),
            None => self.message = Some(String::from("At the last partition")),
        }
    }

    /// Moves the cursor to the first site of partition block `index`.
    pub(super) fn jump_to_block(&mut self, index: usize) {
        let Some(start) = self
            .partitions
            .as_ref()
            .and_then(|t| t.blocks.get(index))
            .map(|b| b.start)
        else {
            return;
        };
        self.jump_to(self.row, start);
        self.left_site = start;
        self.clamp_scroll();
    }

    fn cycle_overview(&mut self) {
        self.overview = self.overview.next();
        if self.overview.needs_dna() && !self.view.is_dna() {
            self.overview = self.overview.next();
        }
        self.message = Some(format!("Overview: {}", self.overview.label()));
    }

    fn cycle_translation(&mut self) {
        if !self.view.is_dna() {
            self.message = Some(String::from("Translation needs DNA"));
            return;
        }
        self.translation = self.translation.next();
        self.message = Some(match self.translation {
            Translation::Off => String::from("Translation off"),
            _ => self.frame_note(),
        });
    }

    fn cycle_frame(&mut self) {
        if !self.view.is_dna() {
            self.message = Some(String::from("Translation needs DNA"));
            return;
        }
        self.frame = (self.frame + 1) % 3;
        self.stops = None;
        self.stop_profile = None;
        self.message = Some(self.frame_note());
    }

    // Mode, frame, and stop counts, with the stops of every frame.
    fn frame_note(&mut self) -> String {
        let label = self.translation.label();
        let frame = self.frame;
        let summary = self.stop_summary();
        let others: Vec<String> = summary
            .per_frame
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{}: {}", i + 1, count(*n)))
            .collect();
        format!(
            "{label} · frame {} · {} stops (by frame {})",
            frame + 1,
            count(summary.total),
            others.join(", ")
        )
    }

    // Moves the cursor to the next or previous stop codon.
    fn step_stop(&mut self, forward: bool) {
        if !self.view.is_dna() {
            self.message = Some(String::from("Translation needs DNA"));
            return;
        }
        let frame = self.codon_frame();
        match self.view.next_stop(&frame, self.row, self.site, forward) {
            Some((row, site)) => {
                self.jump_to(row, site);
                self.center_on_cursor();
            }
            None => {
                self.message = Some(String::from(if forward {
                    "No stop codon after the cursor"
                } else {
                    "No stop codon before the cursor"
                }))
            }
        }
    }

    fn toggle_sidebar_tab(&mut self) {
        if self.partitions.is_none() {
            self.message = Some(String::from("No partitions found"));
            return;
        }
        self.sidebar_tab = match self.sidebar_tab {
            SidebarTab::Windows => SidebarTab::Partitions,
            SidebarTab::Partitions => SidebarTab::Windows,
        };
        self.show_sidebar = true;
    }

    fn resize_names(&mut self, delta: i16) {
        self.name_width = self
            .name_width
            .saturating_add_signed(delta)
            .clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
    }

    fn toggle_row(&mut self, row: usize) {
        if !self.selected.remove(&row) {
            self.selected.insert(row);
        }
    }

    // Shift+Up/Down: select from the anchor row to the cursor.
    fn extend_selection(&mut self, delta: isize) {
        let anchor = self.anchor.unwrap_or(self.row);
        self.selected.insert(self.row);
        self.move_row(delta);
        self.anchor = Some(anchor);
        let (from, to) = (anchor.min(self.row), anchor.max(self.row));
        self.selected.extend(from..=to);
    }

    // Rows to copy, save, or edit: the selection, or the cursor row.
    pub(super) fn chosen_rows(&self) -> Vec<usize> {
        if self.selected.is_empty() {
            vec![self.row]
        } else {
            self.selected.iter().copied().collect()
        }
    }

    fn copy_selection(&mut self) {
        let rows = self.chosen_rows();
        self.clipboard = Some(self.view.fasta(&rows));
        self.message = Some(format!("Copied {} sequence(s) as FASTA", rows.len()));
    }

    fn save_selection(&mut self) {
        let rows = self.chosen_rows();
        let stem = self
            .path()
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("alignment"));
        let output = PathBuf::from(format!("{}-selected.fas", stem));
        if output.exists() {
            self.message = Some(format!("{} already exists", output.display()));
            return;
        }
        let saved = self
            .view
            .save_rows_with_report(&rows, &output, &self.report_context);
        self.message = Some(match saved {
            Ok(saved) => with_report_note(
                format!("Saved {} sequence(s) to {}", rows.len(), output.display()),
                &saved,
            ),
            Err(e) => e.to_string(),
        });
    }

    fn step_file(&mut self, step: isize) {
        if self.files.len() < 2 {
            self.message = Some(String::from("Only one file is open"));
            return;
        }
        let count = self.files.len() as isize;
        let index = (self.file_index as isize + step).rem_euclid(count) as usize;
        self.open_file(index);
    }

    /// Opens another input file, keeping the view settings, after asking
    /// about unsaved edits.
    pub(super) fn open_file(&mut self, index: usize) {
        if index == self.file_index {
            return;
        }
        self.ask(Prompt::Open(index));
    }

    pub(super) fn load_file(&mut self, index: usize) {
        match AlignmentView::open(&self.files[index], self.input_fmt, self.datatype) {
            Ok(view) => {
                let (partitions, message) = detect_partitions(&self.files[index], &view);
                if partitions.is_some() {
                    self.sidebar_tab = SidebarTab::Partitions;
                } else {
                    self.sidebar_tab = SidebarTab::Windows;
                }
                self.source_partitions = partitions.clone();
                self.partitions = partitions;
                self.site_mark = None;
                self.message = message;
                if !view.is_dna() {
                    self.translation = Translation::Off;
                    if self.overview.needs_dna() {
                        self.overview = OverviewMode::Residues;
                    }
                }
                self.view = view;
                self.profile = None;
                self.totals = None;
                self.stop_profile = None;
                self.stops = None;
                self.file_index = index;
                self.selected.clear();
                self.anchor = None;
                self.row = 0;
                self.site = 0;
                self.top_row = 0;
                self.left_site = 0;
            }
            Err(e) => self.message = Some(e.to_string()),
        }
    }
}

// Partitions of `path`, or a note when its partition file cannot be read.
fn detect_partitions(
    path: &Path,
    view: &AlignmentView,
) -> (Option<PartitionTrack>, Option<String>) {
    match PartitionTrack::detect(path, view.length()) {
        Ok(track) => (track, None),
        Err(e) => (None, Some(format!("Failed reading partitions: {e}"))),
    }
}

fn is_ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

// `value + delta`, kept within 0 and `max`.
fn offset(value: usize, delta: isize, max: usize) -> usize {
    value.saturating_add_signed(delta).min(max)
}

#[cfg(test)]
mod test {
    use super::*;

    const FILE: &str = "tests/files/simple.fas";

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn app<'a>(files: &'a [PathBuf]) -> App<'a> {
        let view = AlignmentView::open(&files[0], &InputFmt::Auto, &DataType::Ignore)
            .expect("Failed opening fixture");
        let mut app = App::new(files, &InputFmt::Auto, &DataType::Ignore, view, 2, "1", 0);
        app.grid_rows = 2;
        app.grid_cols = 3;
        app
    }

    #[test]
    fn test_cursor_moves_and_clamps() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::Left));
        app.handle_key(key(KeyCode::Up));
        assert_eq!((app.row, app.site), (0, 0));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.row, 1);
        app.handle_key(key(KeyCode::End));
        assert_eq!(app.site, 5);
        // The view scrolls to keep the cursor visible.
        assert_eq!(app.left_site, 3);
        app.handle_key(with(KeyCode::Home, KeyModifiers::CONTROL));
        assert_eq!((app.row, app.site, app.left_site), (0, 0, 0));
        app.handle_key(with(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(app.site, 5);
    }

    #[test]
    fn test_translation_keys() {
        let files = [PathBuf::from("tests/files/codons.fas")];
        let mut app = app(&files);
        let ctrl_k = with(KeyCode::Char('k'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_k);
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.translation, Translation::Amino);
        let note = app.message.clone().unwrap_or_default();
        assert!(note.contains("frame 1 · 1 stops (by frame 1: 1, 2: 3, 3: 0)"));
        app.handle_key(key(KeyCode::Char(')')));
        assert_eq!((app.row, app.site), (1, 3));
        app.handle_key(key(KeyCode::Char(')')));
        assert_eq!((app.row, app.site), (1, 3));
        assert!(app.message.is_some());
        app.handle_key(ctrl_k);
        app.handle_key(key(KeyCode::Char('r')));
        assert_eq!(app.frame, 1);
        assert_eq!(app.stop_summary().total, 3);
        app.handle_key(key(KeyCode::Char('(')));
        assert_eq!((app.row, app.site), (0, 1));
    }

    #[test]
    fn test_mac_keys() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        // Option+→ as an Alt arrow and as Esc+f.
        app.handle_key(with(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.site, 5);
        app.handle_key(with(KeyCode::Char('b'), KeyModifiers::ALT));
        assert_eq!(app.site, 0);
        app.handle_key(with(KeyCode::Down, KeyModifiers::ALT));
        assert_eq!(app.row, 1);
        app.handle_key(key(KeyCode::Char('>')));
        assert_eq!(app.name_width, DEFAULT_NAME_WIDTH + 2);
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.overlay, Overlay::Help);
    }

    #[test]
    fn test_go_to() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        assert!(app.go_to("4").is_ok());
        assert_eq!(app.site, 3);
        assert!(app.go_to("cdef:2").is_ok());
        assert_eq!((app.row, app.site), (1, 1));
        assert!(app.go_to("abcd").is_ok());
        assert_eq!(app.row, 0);
        assert!(app.go_to("0").is_err());
        assert!(app.go_to("7").is_err());
        assert!(app.go_to("zzz:1").is_err());
    }

    #[test]
    fn test_go_to_prompt() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.handle_key(with(KeyCode::Char('g'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('9')));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.message.as_deref(), Some("Enter a site from 1 to 6."));
    }

    #[test]
    fn test_find_wraps() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.handle_key(with(KeyCode::Char('f'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('d')));
        // Both names contain "d"; typing keeps the current match.
        assert_eq!(app.row, 0);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.row, 1);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.row, 0);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(with(KeyCode::F(3), KeyModifiers::SHIFT));
        assert_eq!(app.row, 1);
    }

    #[test]
    fn test_zoom_keeps_center() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.grid_cols = 2;
        app.left_site = 3;
        // Two sites wide at zoom 1: center site 4.
        app.handle_key(key(KeyCode::Char('+')));
        assert_eq!(app.zoom, 2);
        assert_eq!(app.left_site, 4);
        app.handle_key(with(KeyCode::Char('0'), KeyModifiers::CONTROL));
        assert_eq!(app.zoom, DEFAULT_ZOOM);
    }

    #[test]
    fn test_windows() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        assert_eq!(app.window_count(), 3);
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!((app.window(), app.site), (1, 2));
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.site, 4);
        app.handle_key(key(KeyCode::Char('[')));
        app.handle_key(key(KeyCode::Char('[')));
        assert_eq!(app.site, 0);
    }

    #[test]
    fn test_selection() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.handle_key(with(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(app.selected, BTreeSet::from([0, 1]));
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.selected, BTreeSet::from([0]));
        app.handle_key(with(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(app.clipboard.as_deref(), Some(">ABCD\nAGTATG\n"));
    }

    #[test]
    fn test_switch_files() {
        let files = [
            PathBuf::from(FILE),
            PathBuf::from("tests/files/simple_aa.fas"),
        ];
        let mut app = app(&files);
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.file_index, 1);
        assert!(!app.view.is_dna());
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.file_index, 0);
    }

    #[test]
    fn test_partitions() {
        let files = [PathBuf::from("tests/files/view/concat_charset.nex")];
        let mut app = app(&files);
        assert_eq!(app.sidebar_tab, SidebarTab::Partitions);
        assert_eq!(app.block(), Some(0));
        app.handle_key(key(KeyCode::Char('}')));
        assert_eq!((app.site, app.block()), (5, Some(1)));
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Char('{')));
        assert_eq!(app.site, 5);
        app.handle_key(key(KeyCode::Char('{')));
        assert_eq!(app.site, 0);
        app.handle_key(key(KeyCode::Char('{')));
        assert_eq!(app.message.as_deref(), Some("At the first partition"));
        assert!(app.go_to("locus3").is_ok());
        assert_eq!(app.site, 10);
        assert!(app.go_to("LOCUS2:3").is_ok());
        assert_eq!(app.site, 7);
        assert_eq!(
            app.go_to("locus2:9").unwrap_err(),
            "Enter a site from 1 to 5 in locus2."
        );
        // Part of a name goes to the first match when no taxon matches.
        assert!(app.go_to("cus3").is_ok());
        assert_eq!(app.site, 10);
        // A taxon still wins over a partial partition match.
        assert!(app.go_to("abce").is_ok());
        assert_eq!(app.row, 1);
        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.sidebar_tab, SidebarTab::Windows);
        assert!(app.show_sidebar);
    }

    #[test]
    fn test_go_to_suggestions() {
        let files = [PathBuf::from("tests/files/view/concat_charset.nex")];
        let mut app = app(&files);
        assert_eq!(app.goto_matches("locus2"), vec![1]);
        assert_eq!(app.goto_matches("2"), Vec::<usize>::new());
        assert_eq!(app.goto_matches("cus"), vec![0, 1, 2]);
        assert!(app.goto_matches("12").is_empty());
        app.handle_key(with(KeyCode::Char('g'), KeyModifiers::CONTROL));
        for c in "loc".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.block(), Some(1));
        // Tab fills the name, then a site within the partition.
        app.handle_key(with(KeyCode::Char('g'), KeyModifiers::CONTROL));
        for c in "us3".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Char(':')));
        app.handle_key(key(KeyCode::Char('2')));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.site, 11);
    }

    #[test]
    fn test_no_partitions() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        assert!(app.partitions.is_none());
        app.handle_key(key(KeyCode::Char('}')));
        assert_eq!(app.message.as_deref(), Some("No partitions found"));
    }

    #[test]
    fn test_overview_modes() {
        let files = [
            PathBuf::from(FILE),
            PathBuf::from("tests/files/simple_aa.fas"),
        ];
        let mut app = app(&files);
        assert_eq!(app.overview, OverviewMode::Residues);
        app.handle_key(key(KeyCode::F(5)));
        assert_eq!(app.overview, OverviewMode::Occupancy);
        assert_eq!(app.message.as_deref(), Some("Overview: Site occupancy"));
        app.handle_key(with(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('o')));
        assert_eq!(app.overview, OverviewMode::Variable);
        assert_eq!(app.site_profile(3).len(), 3);
        // The mode carries over to the next file; its profile does not.
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.overview, OverviewMode::Variable);
        assert!(app.profile.is_none());
        // Amino acids have no GC content or stop codons.
        for mode in [
            OverviewMode::Entropy,
            OverviewMode::Ambiguous,
            OverviewMode::Missing,
            OverviewMode::Residues,
        ] {
            app.handle_key(key(KeyCode::F(5)));
            assert_eq!(app.overview, mode);
        }
    }

    #[test]
    fn test_stops_overview_resets_on_aa_file_and_caches() {
        let files = [
            PathBuf::from("tests/files/codons.fas"),
            PathBuf::from("tests/files/simple_aa.fas"),
        ];
        let mut app = app(&files);
        app.overview = OverviewMode::Gc;
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.overview, OverviewMode::Residues);
        app.handle_key(with(KeyCode::PageUp, KeyModifiers::CONTROL));
        app.overview = OverviewMode::Stops;
        assert_eq!(app.stop_profile(4).iter().sum::<usize>(), 1);
        assert!(app.stop_profile.is_some());
        app.handle_key(with(KeyCode::PageDown, KeyModifiers::CONTROL));
        assert_eq!(app.overview, OverviewMode::Residues);
        assert!(app.stop_profile.is_none());
    }

    #[test]
    fn test_quit() {
        let files = [PathBuf::from(FILE)];
        let mut app = app(&files);
        app.handle_key(key(KeyCode::F(1)));
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.should_quit);
        app.handle_key(with(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(app.should_quit);
    }
}
