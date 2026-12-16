//! Panels, menus, and forms of the tree viewer.

use ratatui::layout::Rect;
use segul_core::core::tree::tip_label::TipRename;

use super::super::symbols::{SYMBOL_MENU, SymbolMenuItem};
use super::super::timescale::{MENU, MenuItem};

/// Popups and prompts over the tree.
#[derive(Debug, PartialEq)]
pub(in crate::cli::view::tree) enum Overlay {
    None,
    Find(String),
    Files {
        query: String,
        index: usize,
    },
    Help,
    /// Find and replace in tip names.
    Replace(ReplaceForm),
    /// Regex for italic text in tip names.
    ItalicPattern(String),
    /// Timescale settings and citation, with the chosen entry.
    Timescale(usize),
    /// Scale bar and axis settings, with the chosen entry.
    ScaleBar(usize),
    /// Custom unit for the scale bar or, with `is_axis`, the axis.
    UnitText {
        is_axis: bool,
        input: String,
    },
    /// Node support symbol and legend settings, with the chosen entry.
    Symbols(usize),
    /// Custom support cutoffs, typed as `WEAK,STRONG`.
    CutoffText(String),
    /// Cutoff to collapse weak branches below.
    CollapseText(String),
    /// A value typed for a menu entry.
    Text {
        field: TextField,
        input: String,
    },
}

/// Menu entries set by typing a value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::cli::view::tree) enum TextField {
    /// Age of the youngest tip in Ma.
    TipAge,
    /// Names of the values in support labels, comma separated.
    ValueNames,
    /// Scale bar length in tree units.
    BarLength,
}

impl TextField {
    /// Prompt shown before the typed text.
    pub(in crate::cli::view::tree) fn prompt(&self) -> &'static str {
        match self {
            Self::TipAge => " Youngest tip age (Ma): ",
            Self::ValueNames => " Value names (comma separated): ",
            Self::BarLength => " Scale bar length: ",
        }
    }

    /// What an empty entry does.
    pub(in crate::cli::view::tree) fn empty_note(&self) -> &'static str {
        match self {
            Self::TipAge => "empty for 0",
            Self::ValueNames => "empty for guessed names",
            Self::BarLength => "empty for auto",
        }
    }

    // The menu the prompt was opened from, at its entry.
    pub(super) fn menu(&self) -> Overlay {
        let at = |found: Option<usize>| found.unwrap_or(0);
        match self {
            Self::TipAge => {
                Overlay::Timescale(at(MENU.iter().position(|i| *i == MenuItem::TipAge)))
            }
            Self::ValueNames => Overlay::Symbols(at(SYMBOL_MENU
                .iter()
                .position(|i| *i == SymbolMenuItem::ValueNames))),
            Self::BarLength => Overlay::ScaleBar(at(SCALE_MENU
                .iter()
                .position(|i| *i == ScaleMenuItem::Length))),
        }
    }
}

/// Find and replace prompt for tip names, applied as it is typed.
#[derive(Debug, PartialEq)]
pub(in crate::cli::view::tree) struct ReplaceForm {
    pub(in crate::cli::view::tree) find: String,
    pub(in crate::cli::view::tree) replace: String,
    /// Typing goes to the replace field instead of the find field.
    pub(in crate::cli::view::tree) is_replace_field: bool,
    pub(in crate::cli::view::tree) is_regex: bool,
    /// Regex replaces all matches, not only the first.
    pub(in crate::cli::view::tree) is_all: bool,
    // Rename to go back to on Esc.
    pub(super) previous: TipRename,
}

impl ReplaceForm {
    pub(super) fn from_rename(rename: &TipRename) -> Self {
        let (find, replace, is_regex, is_all) = match rename {
            TipRename::None => (String::new(), String::new(), false, true),
            TipRename::Remove(find) => (find.clone(), String::new(), false, true),
            TipRename::Replace(find, to) => (find.clone(), to.clone(), false, true),
            TipRename::RemoveRegex(find, all) => (find.clone(), String::new(), true, *all),
            TipRename::ReplaceRegex(find, to, all) => (find.clone(), to.clone(), true, *all),
        };
        Self {
            find,
            replace,
            is_replace_field: false,
            is_regex,
            is_all,
            previous: rename.clone(),
        }
    }

    /// The rename the fields describe; an empty find clears it.
    pub(in crate::cli::view::tree) fn rename(&self) -> TipRename {
        let find = self.find.clone();
        let to = self.replace.clone();
        match (self.find.is_empty(), self.is_regex, to.is_empty()) {
            (true, _, _) => TipRename::None,
            (_, true, true) => TipRename::RemoveRegex(find, self.is_all),
            (_, true, false) => TipRename::ReplaceRegex(find, to, self.is_all),
            (_, false, true) => TipRename::Remove(find),
            (_, false, false) => TipRename::Replace(find, to),
        }
    }
}

/// Where the scale bar shows its length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::cli::view::tree) enum ScaleBarLabel {
    Right,
    Above,
    Below,
}

/// Where the scale bar sits across the view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::cli::view::tree) enum ScaleBarAlign {
    Left,
    Center,
    Right,
}

/// Entries in the scale bar menu, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::cli::view::tree) enum ScaleMenuItem {
    Show,
    Values,
    Unit,
    CustomUnit,
    AxisUnit,
    CustomAxisUnit,
    Length,
    Decimals,
    Label,
    Place,
    Align,
    Ends,
}

pub(in crate::cli::view::tree) const SCALE_MENU: [ScaleMenuItem; 12] = [
    ScaleMenuItem::Show,
    ScaleMenuItem::Values,
    ScaleMenuItem::Unit,
    ScaleMenuItem::CustomUnit,
    ScaleMenuItem::AxisUnit,
    ScaleMenuItem::CustomAxisUnit,
    ScaleMenuItem::Length,
    ScaleMenuItem::Decimals,
    ScaleMenuItem::Label,
    ScaleMenuItem::Place,
    ScaleMenuItem::Align,
    ScaleMenuItem::Ends,
];

/// What the sidebar lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::cli::view::tree) enum SidebarTab {
    Trees,
    Clades,
}

/// Screen areas from the last draw, used to place mouse clicks.
#[derive(Debug, Default, Clone)]
pub(in crate::cli::view::tree) struct Areas {
    pub(in crate::cli::view::tree) canvas: Rect,
    pub(in crate::cli::view::tree) overview: Rect,
    /// Inside of the sidebar border.
    pub(in crate::cli::view::tree) sidebar: Rect,
    /// Layer bar entries and the slot each toggles.
    pub(in crate::cli::view::tree) layers: Vec<(Rect, usize)>,
    /// The canvas is drawn mirrored, with the root on the right.
    pub(in crate::cli::view::tree) mirrored: bool,
    /// Canvas of the other tree when two are side by side.
    pub(in crate::cli::view::tree) other: Rect,
}
