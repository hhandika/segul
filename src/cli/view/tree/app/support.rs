//! Support values and weak branches in the tree viewer.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use segul_core::core::tree::support::{SupportScheme, SupportSource, support_sources};
use segul_core::core::tree::view::LayerValue;

use super::super::layers::Layers;
use super::super::symbols::{SYMBOL_MENU, SymbolMenuItem, support_source_label};
use super::{App, Overlay, TextField, on_off};

impl<'a> App<'a> {
    pub(super) fn handle_symbols_key(&mut self, key: KeyEvent) {
        let Overlay::Symbols(index) = self.overlay else {
            return;
        };
        let item = SYMBOL_MENU[index];
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(6) => self.overlay = Overlay::None,
            KeyCode::Up => self.overlay = Overlay::Symbols(index.saturating_sub(1)),
            KeyCode::Down => {
                self.overlay = Overlay::Symbols((index + 1).min(SYMBOL_MENU.len() - 1))
            }
            KeyCode::Enter if item == SymbolMenuItem::CollapseBelow => {
                let cutoff = LayerValue::Number(self.symbols.collapse_cutoff()).format(None);
                self.overlay = Overlay::CollapseText(cutoff);
            }
            KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Right => {
                self.apply_symbol_item(item, true)
            }
            KeyCode::Left => self.apply_symbol_item(item, false),
            _ => (),
        }
    }

    /// Changes a node symbol or legend setting; `forward` is false for ←
    /// in the menu, which steps back.
    pub(in crate::cli::view::tree) fn apply_symbol_item(
        &mut self,
        item: SymbolMenuItem,
        forward: bool,
    ) {
        if item == SymbolMenuItem::Source {
            self.cycle_support_source(forward);
            return;
        }
        // Support values are read before weak branches are collapsed.
        let tree = self.view.source_tree();
        let symbols = &mut self.symbols;
        match item {
            SymbolMenuItem::Show => {
                symbols.show = !symbols.show;
                self.message = Some(on_off("Node symbols", symbols.show));
            }
            SymbolMenuItem::Scheme => {
                symbols.cycle_scheme(forward, tree);
                self.message = Some(format!("Node symbols: {}", symbols.scheme().label()));
            }
            SymbolMenuItem::Value => {
                symbols.cycle_part(forward, tree);
                self.message = Some(format!("Node symbols on {}", symbols.part_name()));
            }
            SymbolMenuItem::ValueNames => {
                self.overlay = Overlay::Text {
                    field: TextField::ValueNames,
                    input: symbols.part_names().join(", "),
                }
            }
            SymbolMenuItem::Weak | SymbolMenuItem::Strong => {
                symbols.step_cutoff(item == SymbolMenuItem::Strong, forward, tree);
                self.message = Some(format!("Node symbols: {}", symbols.scheme()));
            }
            SymbolMenuItem::Custom => {
                let (weak, strong) = symbols.cutoffs();
                let text = SupportScheme::Custom { weak, strong };
                self.overlay = Overlay::CutoffText(text.to_string());
            }
            // Handled above, before the tree is borrowed.
            SymbolMenuItem::Source => {}
            SymbolMenuItem::Shape => symbols.cycle_shape(),
            SymbolMenuItem::Legend => {
                symbols.show_legend = !symbols.show_legend;
                self.message = Some(on_off("Legend", symbols.show_legend));
            }
            SymbolMenuItem::Corner => symbols.cycle_corner(),
            SymbolMenuItem::Collapse => symbols.collapse = !symbols.collapse,
            SymbolMenuItem::CollapseBelow => symbols.step_collapse(forward),
        }
        self.apply_collapse();
        let is_collapse = matches!(
            item,
            SymbolMenuItem::Collapse | SymbolMenuItem::CollapseBelow
        );
        let wants_support = self.symbols.show && item != SymbolMenuItem::Legend
            || self.symbols.collapse && is_collapse;
        if wants_support && !self.symbols.has_support() {
            self.message = Some(String::from("No support values in this tree"));
        }
    }

    /// Reads support from the next source the tree has: Auto, node labels,
    /// then each annotation key with numbers, such as IQ-TREE `label`.
    pub(in crate::cli::view::tree) fn cycle_support_source(&mut self, forward: bool) {
        let mut sources = vec![SupportSource::Auto];
        sources.extend(support_sources(self.view.source_tree()));
        let count = sources.len();
        let at = sources
            .iter()
            .position(|s| *s == self.support_source)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        };
        self.set_support_source(sources.swap_remove(next));
        if self.message.is_none() {
            let label = support_source_label(&self.support_source);
            self.message = Some(format!("Support from: {label}"));
        }
    }

    /// Reads support from `source`, redrawing node symbols and values and
    /// redoing a collapse by support.
    pub(in crate::cli::view::tree) fn set_support_source(&mut self, source: SupportSource) {
        let cursor = self.view.source_id(self.cursor);
        self.support_source = source.clone();
        self.message = None;
        if let Err(e) = self.view.set_support_source(source) {
            self.symbols.collapse = false;
            self.message = Some(format!("{e:#}"));
        }
        self.symbols.refresh(self.view.source_tree());
        self.layers = Layers::for_tree(
            self.view.tree(),
            Some(&self.layers),
            self.symbols.support_names(),
        );
        self.clades = self.view.named_clades();
        self.tree_generation += 1;
        self.layout_version += 1;
        self.go_to_node(self.view.collapsed_id(cursor));
    }

    /// Collapses or restores weak branches to match the collapse settings,
    /// keeping the selection.
    pub(in crate::cli::view::tree) fn apply_collapse(&mut self) {
        let rule = self.symbols.collapse_rule();
        if self.symbols.collapse && !self.symbols.has_support() {
            self.message = Some(String::from("No support values to collapse"));
            return;
        }
        if rule.as_ref() == self.view.collapse_rule() {
            return;
        }
        let source = self.view.source_id(self.cursor);
        match self.view.set_collapse(rule.clone()) {
            Ok(count) => {
                self.clades = self.view.named_clades();
                // Collapsing rebuilds the tree, which drops rotations.
                self.tree_generation += 1;
                self.is_rotated = false;
                self.layout_version += 1;
                self.go_to_node(self.view.collapsed_id(source));
                self.message = Some(match rule {
                    Some(_) => format!(
                        "Collapsed {count} branches below {}",
                        self.symbols.collapse_label()
                    ),
                    None => String::from("Collapsed branches restored"),
                });
            }
            Err(e) => {
                self.symbols.collapse = false;
                self.message = Some(format!("{e:#}"));
            }
        }
    }

    pub(super) fn handle_collapse_text_key(&mut self, key: KeyEvent) {
        let Overlay::CollapseText(input) = &mut self.overlay else {
            return;
        };
        let item = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::CollapseBelow)
            .unwrap_or(0);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::Symbols(item),
            KeyCode::Enter => {
                let text = input.clone();
                match self.symbols.set_collapse_text(&text) {
                    Ok(()) => {
                        self.overlay = Overlay::Symbols(item);
                        self.apply_collapse();
                    }
                    Err(e) => self.message = Some(format!("{e:#}")),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    pub(super) fn handle_cutoff_text_key(&mut self, key: KeyEvent) {
        let Overlay::CutoffText(input) = &mut self.overlay else {
            return;
        };
        let item = SYMBOL_MENU
            .iter()
            .position(|i| *i == SymbolMenuItem::Custom)
            .unwrap_or(0);
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::Symbols(item),
            KeyCode::Enter => {
                let text = input.clone();
                match self.symbols.set_text(&text, self.view.source_tree()) {
                    Ok(()) => {
                        self.message = Some(format!("Node symbols: {}", self.symbols.scheme()));
                        self.overlay = Overlay::Symbols(item);
                        self.apply_collapse();
                    }
                    Err(e) => self.message = Some(format!("{e:#}")),
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => (),
        }
    }

    /// Names the values in support labels such as `82.1/99`; empty names
    /// keep the guessed ones.
    pub(in crate::cli::view::tree) fn set_support_names(&mut self, names: Vec<String>) {
        self.symbols
            .set_support_names(names, self.view.source_tree());
        self.layers = Layers::for_tree(
            self.view.tree(),
            Some(&self.layers),
            self.symbols.support_names(),
        );
    }
}
