//! Parameter pages: the controls a plug-in shows on the canvas, six at a time.
//!
//! The layout lives in the node as document fields, unchanged since the first
//! preset format: `paramPages`, `pageCount` and `currentPage`, plus the older
//! `paramGrid`, which is read as page one and replaced on the first edit. A
//! page without a saved grid is automatic and fills itself from the plug-in's
//! controls, curated and common ones first. A saved grid may be empty.
//!
//! `mapping` derives from the same fields which parameters MIDI may control,
//! so both must resolve pages alike. A test compares them.

use crate::{
    app::{Dialog, State},
    graph::{Kind, Node},
    mapping::Target,
    parameters::{Parameters, Phase},
};
use rune::TextEdit;
use serde_json::{json, Value};
use std::collections::HashSet;

pub const SLOTS: usize = 6;
pub const MAX_PAGES: usize = 5;

/// Parameter IDs by slot.
pub type Grid = [Option<u32>; SLOTS];

const NOT_LOADED: &str = "Start audio to load this plug-in's controls first.";

/// What the dialog is looking at. The layout itself is only in the node.
#[derive(Default)]
pub struct Pages {
    /// The plug-in being edited, which outlives a change of selection.
    pub node: String,
    pub slot: usize,
    pub search: TextEdit,
    /// Page of the list of controls to choose from.
    pub list: usize,
    /// The slot under a dragged control.
    pub over: Option<usize>,
}

/// The fields as saved.
#[derive(Clone, Debug, Default, PartialEq)]
struct Saved {
    /// `None` is an automatic page. Never ends in `None`.
    grids: Vec<Option<Grid>>,
    /// The fewest pages to show.
    count: Option<usize>,
    current: usize,
}

impl Saved {
    fn read(node: &Node) -> Self {
        let grid = |value: &Value, zero_is_empty: bool| -> Option<Grid> {
            let slots = value.as_array().filter(|slots| !slots.is_empty())?;
            let mut grid = Grid::default();
            for (to, from) in grid.iter_mut().zip(slots) {
                let id = from.as_u64().and_then(|id| u32::try_from(id).ok());
                *to = id.filter(|id| *id != 0 || !zero_is_empty);
            }
            Some(grid)
        };
        let number = |key| node.metadata(key).and_then(Value::as_u64);
        let pages = node.metadata("paramPages").and_then(Value::as_array);
        let mut saved = Self {
            grids: match pages.filter(|pages| !pages.is_empty()) {
                Some(pages) => pages
                    .iter()
                    .take(MAX_PAGES)
                    .map(|p| grid(p, false))
                    .collect(),
                // In this older field 0 meant an empty slot.
                None => vec![node.metadata("paramGrid").and_then(|g| grid(g, true))],
            },
            count: number("pageCount")
                .filter(|count| *count > 0)
                .map(|count| count.min(MAX_PAGES as u64) as usize),
            current: number("currentPage")
                .map_or(0, |page| page.min(MAX_PAGES as u64 - 1) as usize),
        };
        saved.trim();
        saved
    }

    fn trim(&mut self) {
        while self.grids.last().is_some_and(Option::is_none) {
            self.grids.pop();
        }
    }

    fn set(&mut self, page: usize, grid: Option<Grid>) {
        if self.grids.len() <= page {
            self.grids.resize(page + 1, None);
        }
        self.grids[page] = grid;
        self.trim();
    }

    fn write(mut self, node: &mut Node) {
        self.trim();
        let grids = self.grids.iter().map(|grid| match grid {
            Some(grid) => json!(grid.map(|slot| slot.map_or(-1, i64::from))),
            None => Value::Null,
        });
        let grids: Vec<Value> = grids.collect();
        node.set_metadata("paramPages", (!grids.is_empty()).then(|| grids.into()));
        node.set_metadata("paramGrid", None);
        node.set_metadata("pageCount", self.count.map(Value::from));
        node.set_metadata("currentPage", Some(self.current.into()));
    }

    /// Parameters named by a saved grid. The engine follows these, besides the
    /// ones it curates itself.
    fn named(&self) -> HashSet<u32> {
        self.grids
            .iter()
            .flatten()
            .flatten()
            .flatten()
            .copied()
            .collect()
    }
}

/// The pages as they appear, with automatic ones filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// At least one page, at most [`MAX_PAGES`].
    pub grids: Vec<Grid>,
    /// Whether each page has a saved grid.
    pub custom: Vec<bool>,
    pub page: usize,
    /// The plug-in's controls are known. Until then automatic pages are empty
    /// and there may be more pages.
    pub ready: bool,
    /// Saved pages past the last one shown.
    pub hidden: usize,
    /// The last page was added by hand and can be removed.
    pub removable: bool,
    /// Something differs from the automatic layout.
    pub customized: bool,
    /// Pages the plug-in has enough controls for.
    filled: usize,
}

impl View {
    pub fn new(node: &Node, params: &Parameters) -> Self {
        let saved = Saved::read(node);
        let ready = params.phase(&node.id) == Phase::Ready;
        let ranked = if ready {
            params.featured(&node.id)
        } else {
            &[]
        };
        let filled = ranked.len().div_ceil(SLOTS);
        let floor = saved.count.unwrap_or(1);
        let total = if ready {
            floor.max(filled)
        } else {
            // Nothing saved may seem lost while the plug-in is not loaded.
            floor.max(saved.grids.len()).max(saved.current + 1)
        }
        .clamp(1, MAX_PAGES);
        let grid = |page: usize| {
            saved.grids.get(page).copied().flatten().unwrap_or_else(|| {
                let mut grid = Grid::default();
                for (slot, id) in grid.iter_mut().zip(ranked.iter().skip(page * SLOTS)) {
                    *slot = Some(*id);
                }
                grid
            })
        };
        Self {
            grids: (0..total).map(grid).collect(),
            custom: (0..total)
                .map(|page| saved.grids.get(page).is_some_and(Option::is_some))
                .collect(),
            page: saved.current.min(total - 1),
            ready,
            hidden: saved.grids.len().saturating_sub(total),
            removable: ready && total > filled.max(1),
            customized: !saved.grids.is_empty() || saved.count.is_some(),
            filled,
        }
    }

    pub fn grid(&self) -> &Grid {
        &self.grids[self.page]
    }

    /// Every place that shows `param`. Presets may assign it more than once.
    pub fn places(&self, param: u32) -> impl Iterator<Item = (usize, usize)> + '_ {
        let slots = self.grids.iter().enumerate();
        slots.flat_map(move |(page, grid)| {
            let slots = grid.iter().enumerate();
            slots
                .filter(move |(_, id)| **id == Some(param))
                .map(move |(slot, _)| (page, slot))
        })
    }

    /// The current page was changed and can fill itself again.
    pub fn resettable(&self) -> bool {
        self.custom[self.page] && (!self.ready || self.page < self.filled)
    }

    /// Whether the slots of the current page may be changed. The contents of
    /// an automatic page are unknown until the plug-in has loaded.
    pub fn editable(&self) -> bool {
        self.ready || self.custom[self.page]
    }

    fn edited(&self, edit: impl FnOnce(&mut Grid)) -> Result<Option<Grid>, String> {
        if !self.editable() {
            return Err(NOT_LOADED.into());
        }
        let mut grid = *self.grid();
        edit(&mut grid);
        Ok(Some(grid))
    }
}

/// The parameters on the node's current page, in slot order and without
/// repeats, for drawing its controls. Leaves out parameters the plug-in no
/// longer has. Before the plug-in has loaded it returns the saved IDs.
pub fn visible(node: &Node, params: &Parameters) -> Vec<u32> {
    let view = View::new(node, params);
    let mut ids = Vec::with_capacity(SLOTS);
    for id in view.grid().iter().flatten().copied() {
        if !ids.contains(&id) && (!view.ready || params.param(&node.id, id).is_some()) {
            ids.push(id);
        }
    }
    ids
}

/// Controls that can go into a slot of the current page: those on no page
/// first, then those on other pages. Each comes with the page it is on.
pub fn choices(
    view: &View,
    node: &str,
    params: &Parameters,
    search: &str,
) -> Vec<(u32, Option<usize>)> {
    let search = search.trim().to_lowercase();
    let found = params.featured(node).iter().filter_map(|id| {
        let param = params.param(node, *id)?;
        let is_match = search.is_empty()
            || param.name.to_lowercase().contains(&search)
            || param.group.to_lowercase().contains(&search);
        if !is_match || view.places(*id).any(|(page, _)| page == view.page) {
            return None;
        }
        let page = view.places(*id).next().map(|(page, _)| page);
        Some((*id, page))
    });
    let mut found: Vec<_> = found.collect();
    found.sort_by_key(|(_, page)| page.is_some());
    found
}

fn plugin<'a>(s: &'a State, id: &str) -> Option<&'a Node> {
    s.editor.graph.node(id).filter(|n| n.kind == Kind::Plugin)
}

/// What a control is called in messages.
pub fn name(params: &Parameters, node: &str, id: u32) -> String {
    match params.param(node, id) {
        Some(param) => param.name.clone(),
        None => format!("Parameter {id}"),
    }
}

impl State {
    /// Opens the page editor for the selected plug-in.
    pub fn open_pages(&mut self) {
        let selected = self.editor.current().filter(|n| n.kind == Kind::Plugin);
        let Some(node) = selected else {
            return self.fail("Select a plug-in to edit its parameter pages.");
        };
        let view = View::new(node, &self.params);
        let pages = Pages {
            node: node.id.clone(),
            slot: view.grid().iter().position(Option::is_none).unwrap_or(0),
            ..Pages::default()
        };
        self.warm_pages();
        self.open(Dialog::Pages);
        self.pages = pages;
        self.error = false;
    }

    /// The plug-in in the page editor.
    pub fn paged_node(&self) -> Option<&Node> {
        plugin(self, &self.pages.node)
    }

    /// Turns the selected plug-in's pages, or those in the page editor while
    /// it is open. Stops at either end.
    pub fn change_plugin_page(&mut self, delta: isize) {
        let node = if self.dialog == Dialog::Pages {
            self.paged_node()
        } else {
            self.editor.current().filter(|n| n.kind == Kind::Plugin)
        };
        let Some(node) = node else {
            return self.notice("Select a plug-in to change its parameter page.");
        };
        let (id, view) = (node.id.clone(), View::new(node, &self.params));
        self.turn_to(&id, view.page.saturating_add_signed(delta));
    }

    pub fn show_page(&mut self, page: usize) {
        let id = self.pages.node.clone();
        self.turn_to(&id, page);
    }

    /// Turning a page is saved but, as in earlier versions, is not an edit to
    /// undo: flicking through pages would push real edits out of the history.
    pub(crate) fn turn_to(&mut self, id: &str, page: usize) {
        let Some(node) = plugin(self, id) else {
            return;
        };
        let view = View::new(node, &self.params);
        let page = page.min(view.grids.len() - 1);
        if page != view.page {
            if let Some(node) = self.editor.graph.node_mut(id) {
                node.set_metadata("currentPage", Some(page.into()));
            }
            self.editor.dirty = true;
            // A save already under way must not put the old page back.
            self.editor.revision += 1;
            self.pages.slot = 0;
            self.pages.list = 0;
            // The inspector lists the controls of the current page first.
            self.param_page = 0;
            self.warm_pages();
            self.refresh_visible_params();
        }
        let names = view.grids[page].iter().flatten();
        let names: Vec<_> = names.map(|p| name(&self.params, id, *p)).collect();
        let names = if names.is_empty() {
            "no controls".into()
        } else {
            names.join(", ")
        };
        self.notice(format!(
            "Page {} of {}: {names}.",
            page + 1,
            view.grids.len()
        ));
    }

    /// Asks for the text and options of the controls on every plug-in's
    /// current page. Call it when a plug-in's parameters arrive.
    pub fn warm_pages(&mut self) {
        for node in &self.editor.graph.nodes {
            if node.kind == Kind::Plugin {
                self.params.warm(&node.id, &visible(node, &self.params));
            }
        }
    }

    /// Commits one undoable change to the layout and says what it did.
    fn edit_pages(
        &mut self,
        edit: impl FnOnce(&mut Saved, &View) -> Result<String, String>,
    ) -> bool {
        let Some(node) = self.paged_node() else {
            self.fail("This plug-in is no longer in the patch.");
            return false;
        };
        let id = node.id.clone();
        let view = View::new(node, &self.params);
        let mut saved = Saved::read(node);
        saved.current = view.page;
        let mut message = match edit(&mut saved, &view) {
            Ok(message) => message,
            Err(error) => {
                self.fail(error);
                return false;
            }
        };
        let unmapped = self.unpaged_mappings();
        let mut graph = self.editor.graph.clone();
        if let Some(node) = graph.node_mut(&id) {
            saved.write(node);
        }
        self.editor.commit(graph, false);
        self.warm_pages();
        self.refresh_visible_params();
        self.pages.over = None;
        let mut newly = self.unpaged_mappings();
        newly.retain(|name| !unmapped.contains(name));
        if !newly.is_empty() {
            message = format!(
                "{message} The MIDI mapping of {} needs it on a page.",
                newly.join(" and ")
            );
        }
        self.notice(message);
        true
    }

    /// Puts a control into a slot of the current page. If it is on a page
    /// already, the two slots trade places, so nothing is assigned twice.
    pub fn assign_slot(&mut self, slot: usize, param: u32) {
        let (node, slot) = (self.pages.node.clone(), slot.min(SLOTS - 1));
        let label = name(&self.params, &node, param);
        if self.params.phase(&node) != Phase::Ready {
            return self.fail(NOT_LOADED);
        }
        if self.params.param(&node, param).is_none() {
            return self.fail(format!("The plug-in no longer has “{label}”."));
        }
        let replaced = self
            .paged_node()
            .and_then(|n| View::new(n, &self.params).grid()[slot]);
        if replaced == Some(param) {
            return;
        }
        let other = replaced.map(|id| name(&self.params, &node, id));
        let done = self.edit_pages(|saved, view| {
            let here = view.places(param).find(|(page, _)| *page == view.page);
            let from = here.or_else(|| view.places(param).next());
            let mut grid = *view.grid();
            grid[slot] = Some(param);
            let mut message = format!("{label} is in slot {}.", slot + 1);
            match (from, &other) {
                (Some((page, old)), _) if page == view.page => grid[old] = replaced,
                (Some((page, old)), _) => {
                    let mut far = view.grids[page];
                    far[old] = replaced;
                    saved.set(page, Some(far));
                    message = match &other {
                        Some(other) => format!("{message} {other} moved to page {}.", page + 1),
                        None => format!("{message} Moved from page {}.", page + 1),
                    };
                }
                (None, Some(other)) => message = format!("{message} Replaced {other}."),
                (None, None) => {}
            }
            saved.set(view.page, Some(grid));
            Ok(message)
        });
        if done {
            self.pages.slot = slot;
            // Filling an empty slot moves on to the next one.
            if other.is_none() {
                let grid = self
                    .paged_node()
                    .map(|n| *View::new(n, &self.params).grid());
                let next = grid.and_then(|grid| {
                    (1..SLOTS)
                        .map(|n| (slot + n) % SLOTS)
                        .find(|n| grid[*n].is_none())
                });
                self.pages.slot = next.unwrap_or(slot);
            }
        }
    }

    pub fn clear_slot(&mut self, slot: usize) {
        let grid = self
            .paged_node()
            .map(|n| *View::new(n, &self.params).grid());
        let Some(param) = grid.and_then(|grid| *grid.get(slot)?) else {
            return;
        };
        let label = name(&self.params, &self.pages.node, param);
        self.pages.slot = slot;
        self.edit_pages(|saved, view| {
            saved.set(view.page, view.edited(|grid| grid[slot] = None)?);
            Ok(format!("Removed {label} from slot {}.", slot + 1))
        });
    }

    /// Swaps two slots of the current page and selects the second.
    pub fn move_slot(&mut self, from: usize, to: usize) {
        if from >= SLOTS || to >= SLOTS || from == to {
            return;
        }
        let done = self.edit_pages(|saved, view| {
            saved.set(view.page, view.edited(|grid| grid.swap(from, to))?);
            Ok(format!("Moved to slot {}.", to + 1))
        });
        if done {
            self.pages.slot = to;
        }
    }

    pub fn add_page(&mut self) {
        let done = self.edit_pages(|saved, view| {
            let total = view.grids.len();
            if !view.ready {
                return Err(NOT_LOADED.into());
            }
            let all = total + view.hidden;
            if all >= MAX_PAGES {
                let hidden = match view.hidden {
                    0 => "",
                    _ => " Some of them are hidden here. Show them to remove one.",
                };
                return Err(format!(
                    "A plug-in can have up to {MAX_PAGES} pages.{hidden}"
                ));
            }
            // Saved pages that are hidden stay behind the new one.
            if view.hidden > 0 {
                saved.grids.insert(total, Some(Grid::default()));
            } else {
                saved.set(total, Some(Grid::default()));
            }
            saved.count = Some(total + 1);
            saved.current = total;
            Ok(format!("Added page {}. Choose its controls.", total + 1))
        });
        if done {
            self.pages.slot = 0;
            self.pages.list = 0;
        }
    }

    /// Removes the last page, if it was added by hand.
    pub fn remove_page(&mut self) {
        let done = self.edit_pages(|saved, view| {
            let last = view.grids.len() - 1;
            if !view.removable {
                return Err(
                    "This page fills itself from the plug-in and cannot be removed.".into(),
                );
            }
            // Those that are hidden behind it move up.
            if last < saved.grids.len() {
                saved.grids.remove(last);
                saved.trim();
            }
            saved.count = Some(last);
            saved.current = view.page.min(last - 1);
            Ok(format!("Removed page {}.", last + 1))
        });
        if done {
            self.pages.slot = 0;
        }
    }

    /// Lets the current page fill itself again.
    pub fn reset_page(&mut self) {
        self.edit_pages(|saved, view| {
            saved.set(view.page, None);
            Ok(format!("Page {} fills itself again.", view.page + 1))
        });
    }

    pub fn reset_pages(&mut self) {
        let done = self.edit_pages(|saved, _| {
            *saved = Saved::default();
            Ok("All pages fill themselves again. Undo brings your layout back.".into())
        });
        if done {
            self.pages.slot = 0;
            self.pages.list = 0;
        }
    }

    /// Shows saved pages the plug-in no longer has enough controls for.
    pub fn show_hidden_pages(&mut self) {
        self.edit_pages(|saved, _| {
            saved.count = Some(saved.grids.len());
            Ok(format!("Showing all {} pages.", saved.grids.len()))
        });
    }

    /// Parameters of the edited plug-in that have a MIDI mapping.
    pub fn mapped_params(&self) -> HashSet<u32> {
        let rows = self.mapping_rows().into_iter();
        let targets = rows.filter_map(|row| match row.binding?.target {
            Target::Param { node, id } if node == self.pages.node => Some(id),
            _ => None,
        });
        targets.collect()
    }

    /// Names of mapped controls that are on no page, which MIDI control
    /// reports as a problem.
    pub fn unpaged_mappings(&self) -> Vec<String> {
        let Some(node) = self.paged_node() else {
            return Vec::new();
        };
        let view = View::new(node, &self.params);
        if !view.ready {
            return Vec::new();
        }
        let mut lost: Vec<_> = self.mapped_params().into_iter().collect();
        lost.retain(|id| {
            self.params.param(&node.id, *id).is_some() && view.places(*id).next().is_none()
        });
        lost.sort_unstable();
        lost.into_iter()
            .map(|id| name(&self.params, &node.id, id))
            .collect()
    }

    /// The live route has other pages. Until it is applied again the engine neither
    /// follows a control that was put on one nor lets MIDI move it, and MIDI still
    /// moves one that was taken off. What the engine curated itself does not wait.
    pub fn pages_await_route(&self) -> bool {
        let (true, Some(node), Some(live)) =
            (self.running(), self.paged_node(), &self.session.committed)
        else {
            return false;
        };
        let live = live
            .node(&node.id)
            .map(|n| Saved::read(n).named())
            .unwrap_or_default();
        let named = Saved::read(node).named();
        let waits = |id: &&u32| {
            let param = self.params.param(&node.id, **id);
            param.is_some_and(|param| !param.curated)
        };
        if named.difference(&live).any(|id| waits(&id)) {
            return true;
        }
        let mut gone = live.difference(&named).filter(waits).peekable();
        gone.peek().is_some() && {
            let mapped = self.mapped_params();
            gone.any(|id| mapped.contains(id))
        }
    }
}

/// A plug-in with made-up controls, for tests and scenes without an engine.
#[cfg(any(feature = "inspection", test))]
pub(crate) mod fixture {
    use super::*;

    /// Kind 13 as the engine sends it. Every third control is curated.
    fn catalog(node: &str, count: u32) -> String {
        let param = |id: u32| {
            json!({ "id": id, "title": format!("Control {id}"), "shortTitle": "", "units": "",
                "stepCount": 0, "defaultValueNormalized": 0.5, "currentValueNormalized": 0.5,
                "currentValuePlain": "", "flags": 1, "widgetType": "Knob", "taper": "Linear",
                "isCurated": id.is_multiple_of(3), "isHydrated": true, "unitId": 0, "unitName": "" })
        };
        let params: Vec<Value> = (0..count).map(param).collect();
        json!({ "schema_version": 2, "node_id": node, "plugin_generation": "5",
            "catalog_revision": 1, "params": params })
        .to_string()
    }

    fn load(s: &mut State, node: &str, count: u32) {
        load_catalog(s, node, catalog(node, count));
    }
    #[cfg(feature = "inspection")]
    pub(crate) fn compressor(s: &mut State, node: &str) {
        let mut data: Value = serde_json::from_str(&catalog(node, 12)).unwrap();
        for (p, (title, short, value, plain)) in
            data["params"].as_array_mut().unwrap().iter_mut().zip([
                ("Threshold", "Thresh", 0.34, "−18 dB"),
                ("Ratio", "Ratio", 0.21, "3:1"),
                ("Attack", "Attack", 0.18, "8 ms"),
                ("Release", "Release", 0.61, "150 ms"),
                ("Output gain", "Gain", 0.66, "+3 dB"),
                ("Wet mix", "Mix", 0.91, "91%"),
                ("Soft knee", "Knee", 0.50, "6 dB"),
                ("Lookahead", "Look", 0.0, "0 ms"),
                ("Sidechain filter", "SC freq", 0.38, "80 Hz"),
                ("Stereo link", "Link", 1.0, "100%"),
                ("Detector", "Detect", 0.28, "RMS"),
                ("Hold", "Hold", 0.12, "5 ms"),
            ])
        {
            p["title"] = json!(title);
            p["shortTitle"] = json!(short);
            p["currentValueNormalized"] = json!(value);
            p["currentValuePlain"] = json!(plain);
            // The engine does this to up to 30 controls, unless the name speaks against it.
            p["isCurated"] = json!(true);
        }
        load_catalog(s, node, data.to_string());
    }
    /// Opens the page editor on the included Voice, with its noise reduction `on` or not.
    #[cfg(all(test, feature = "inspection"))]
    pub(crate) fn voice(s: &mut State, on: bool) {
        use crate::library::voice;
        open(s, 0);
        let id = s.pages.node.clone();
        s.editor.graph.node_mut(&id).unwrap().path = voice::fixture().path;
        s.sync_graph();
        let mut data: Value = serde_json::from_str(&catalog(&id, 10)).unwrap();
        for (param, title, value, plain) in [
            (
                voice::NOISE_REDUCTION,
                "AI noise reduction",
                f64::from(u8::from(on)),
                "",
            ),
            (voice::NOISE_AMOUNT, "AI amount", 0.75, "75%"),
        ] {
            let p = &mut data["params"][param as usize];
            p["title"] = json!(title);
            p["currentValueNormalized"] = json!(value);
            p["currentValuePlain"] = json!(plain);
        }
        load_catalog(s, &id, data.to_string());
    }
    /// Opens the page editor on a plug-in with `count` controls, of which `id` has the
    /// name `title`.
    #[cfg(all(test, feature = "inspection"))]
    pub(crate) fn named(s: &mut State, count: u32, id: u32, title: &str) {
        open(s, 0);
        let node = s.pages.node.clone();
        let mut data: Value = serde_json::from_str(&catalog(&node, count)).unwrap();
        data["params"][id as usize]["title"] = json!(title);
        load_catalog(s, &node, data.to_string());
    }
    fn load_catalog(s: &mut State, node: &str, catalog_json: String) {
        s.params.graph_applied();
        let request = s.params.take_commands().remove(0);
        let request: Value = serde_json::from_str(&request.payload).unwrap();
        let started = json!({ "schema_version": 2, "node_id": node, "plugin_generation": "5",
            "catalog_revision": 1, "status": "discovering", "phase": "catalog",
            "request_token": request["request_token"] });
        s.params.ingest(23, &started.to_string());
        s.params.ingest(13, &catalog_json);
    }

    /// Opens the page editor on a new plug-in with `count` controls. With none
    /// the plug-in has not loaded yet.
    pub fn open(s: &mut State, count: u32) {
        open_with(s, count, json!({}));
    }

    /// The same with document fields a preset would have.
    pub fn open_with(s: &mut State, count: u32, fields: Value) {
        s.ready = true;
        let mut graph = s.editor.graph.clone();
        let id = graph.insert_plugin("C:/Fx/Amp.vst3", "Amp", None).unwrap();
        let node = graph.node_mut(&id).unwrap();
        for (key, value) in fields.as_object().unwrap() {
            node.set_metadata(key, Some(value.clone()));
        }
        s.editor.load(graph);
        s.sync_graph();
        if count > 0 {
            load(s, &id, count);
        }
        s.editor.select(&id, false);
        s.open_pages();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping;

    fn state(count: u32, fields: Value) -> (State, String) {
        let mut s = State::default();
        fixture::open_with(&mut s, count, fields);
        let id = s.pages.node.clone();
        (s, id)
    }

    fn view(s: &State) -> View {
        View::new(s.paged_node().unwrap(), &s.params)
    }

    fn field(s: &State, key: &str) -> Value {
        s.paged_node()
            .unwrap()
            .metadata(key)
            .cloned()
            .unwrap_or_default()
    }

    fn ids<const N: usize>(ids: [i64; N]) -> Vec<Option<u32>> {
        ids.iter().map(|id| u32::try_from(*id).ok()).collect()
    }

    #[test]
    fn automatic_pages_put_curated_controls_first() {
        let (s, id) = state(10, json!({}));
        let view = view(&s);
        assert_eq!(view.grids.len(), 2);
        assert_eq!(view.grids[0].to_vec(), ids([0, 3, 6, 9, 1, 2]));
        assert_eq!(view.grids[1].to_vec(), ids([4, 5, 7, 8, -1, -1]));
        assert!(!view.customized && !view.removable && !view.resettable());
        assert_eq!(
            visible(s.editor.graph.node(&id).unwrap(), &s.params),
            [0, 3, 6, 9, 1, 2]
        );
        assert!(!s.editor.dirty && !s.editor.can_undo());
        // Never more than five pages, however many controls there are.
        assert_eq!(self::view(&state(400, json!({})).0).grids.len(), MAX_PAGES);
    }

    #[test]
    fn saved_layouts_of_every_format_are_read() {
        // The single page of the first presets, where 0 was an empty slot.
        let (mut s, _) = state(10, json!({ "paramGrid": [4, 0, 2] }));
        assert_eq!(view(&s).grid().to_vec(), ids([4, -1, 2, -1, -1, -1]));
        s.clear_slot(0);
        assert_eq!(field(&s, "paramGrid"), Value::Null);
        assert_eq!(field(&s, "paramPages"), json!([[-1, -1, 2, -1, -1, -1]]));

        // An empty grid stays empty, `null` is automatic, repeats are kept.
        let pages = json!([null, [-1, -1, -1, -1, -1, -1], [0, 0, 7, 99, -1, -1]]);
        let (mut s, id) = state(
            10,
            json!({ "paramPages": pages, "pageCount": 3, "currentPage": 2 }),
        );
        let shown = view(&s);
        assert_eq!(
            (shown.page, shown.custom.as_slice()),
            (2, &[false, true, true][..])
        );
        assert!(shown.grids[1].iter().all(Option::is_none));
        assert_eq!(
            shown.places(0).collect::<Vec<_>>(),
            [(0, 0), (2, 0), (2, 1)]
        );
        // Drawn once, and not at all if the plug-in no longer has it.
        assert_eq!(
            visible(s.editor.graph.node(&id).unwrap(), &s.params),
            [0, 7]
        );
        s.move_slot(2, 5);
        assert_eq!(field(&s, "paramPages")[2], json!([0, 0, -1, 99, -1, 7]));
        assert_eq!(field(&s, "paramPages")[0], Value::Null);
    }

    #[test]
    fn choosing_a_control_never_assigns_it_twice() {
        let (mut s, _) = state(10, json!({}));
        s.show_page(1);
        assert_eq!(s.pages.slot, 0);
        s.assign_slot(4, 0);
        // It left page one, which is now saved, and the next gap is selected.
        assert_eq!(view(&s).grids[0].to_vec(), ids([-1, 3, 6, 9, 1, 2]));
        assert_eq!(view(&s).grids[1].to_vec(), ids([4, 5, 7, 8, 0, -1]));
        assert_eq!(s.pages.slot, 5);
        // An occupied slot trades places, on another page or on the same one.
        s.assign_slot(0, 3);
        assert_eq!(view(&s).grids[0].to_vec(), ids([-1, 4, 6, 9, 1, 2]));
        s.assign_slot(0, 5);
        assert_eq!(view(&s).grids[1].to_vec(), ids([5, 3, 7, 8, 0, -1]));
        assert_eq!(s.message, "Control 5 is in slot 1.");
        // Something on no page replaces the old control.
        s.clear_slot(2);
        s.assign_slot(0, 7);
        assert_eq!(view(&s).grids[1].to_vec(), ids([7, 3, -1, 8, 0, -1]));
        assert_eq!(s.message, "Control 7 is in slot 1. Replaced Control 5.");
        let open = choices(&view(&s), &s.pages.node, &s.params, "");
        assert_eq!(open[0], (5, None));
        assert!(open.iter().skip(1).all(|(_, page)| *page == Some(0)));
        assert_eq!(
            choices(&view(&s), &s.pages.node, &s.params, " ROL 5 ").len(),
            1
        );
    }

    #[test]
    fn every_edit_is_one_undo_and_turning_a_page_is_none() {
        let (mut s, _) = state(20, json!({}));
        let before = s.editor.graph.clone();
        s.change_plugin_page(1);
        assert!(s.editor.dirty && !s.editor.can_undo());
        assert_eq!(field(&s, "currentPage"), 1);
        s.change_plugin_page(-9);
        assert_eq!(view(&s).page, 0);
        s.change_plugin_page(99);
        assert_eq!(view(&s).page, 3);
        s.show_page(0);
        s.clear_slot(1);
        assert!(s.editor.can_undo());
        assert!(!s.editor.history(false), "pages must not restart the route");
        assert_eq!(s.paged_node().unwrap().metadata("paramPages"), None);
        assert_eq!(before.nodes.len(), s.editor.graph.nodes.len());
        assert!(!s.editor.history(true));
        assert_eq!(view(&s).grid()[1], None);
    }

    #[test]
    fn pages_are_added_removed_and_reset() {
        let (mut s, _) = state(8, json!({}));
        s.add_page();
        assert_eq!((view(&s).grids.len(), view(&s).page), (3, 2));
        assert_eq!(field(&s, "pageCount"), 3);
        assert_eq!(
            field(&s, "paramPages"),
            json!([null, null, [-1, -1, -1, -1, -1, -1]])
        );
        assert!(view(&s).removable && !view(&s).resettable());
        s.add_page();
        s.add_page();
        s.add_page();
        assert!(s.error && view(&s).grids.len() == MAX_PAGES);
        s.remove_page();
        s.remove_page();
        s.remove_page();
        assert_eq!((view(&s).grids.len(), view(&s).page), (2, 1));
        // The rest is filled by the plug-in.
        s.remove_page();
        assert!(s.error);
        s.clear_slot(0);
        assert!(view(&s).resettable());
        s.reset_page();
        assert!(!view(&s).custom[1]);
        s.clear_slot(0);
        s.reset_pages();
        assert!(!view(&s).customized);
        for key in ["paramPages", "paramGrid", "pageCount"] {
            assert_eq!(field(&s, key), Value::Null);
        }
    }

    #[test]
    fn an_unloaded_plugin_keeps_its_saved_pages() {
        let pages = json!([null, null, [7, 8, -1, -1, -1, -1]]);
        let (mut s, id) = state(0, json!({ "paramPages": pages, "currentPage": 2 }));
        assert_eq!((view(&s).grids.len(), view(&s).page), (3, 2));
        assert_eq!(
            visible(s.editor.graph.node(&id).unwrap(), &s.params),
            [7, 8]
        );
        s.move_slot(0, 1);
        assert_eq!(
            field(&s, "paramPages"),
            json!([null, null, [8, 7, -1, -1, -1, -1]])
        );
        // What would be lost here is unknown, so nothing may change.
        let before = s.editor.graph.clone();
        s.show_page(0);
        for edit in [
            |s: &mut State| s.move_slot(0, 1),
            |s: &mut State| s.assign_slot(0, 7),
            State::add_page,
        ] {
            s.error = false;
            edit(&mut s);
            assert!(s.error);
        }
        assert_eq!(
            s.paged_node().unwrap().metadata("paramPages"),
            before.node(&id).unwrap().metadata("paramPages")
        );
    }

    #[test]
    fn pages_hidden_by_a_smaller_plugin_can_be_shown() {
        let pages = json!([null, null, [1, 2, -1, -1, -1, -1]]);
        let (mut s, _) = state(4, json!({ "paramPages": pages }));
        assert_eq!((view(&s).grids.len(), view(&s).hidden), (1, 2));
        s.show_hidden_pages();
        assert_eq!((view(&s).grids.len(), view(&s).hidden), (3, 0));
    }

    #[test]
    fn a_new_page_leaves_the_hidden_ones_as_they_are() {
        let pages = json!([null, null, [1, 2, -1, -1, -1, -1]]);
        let (mut s, _) = state(4, json!({ "paramPages": pages }));
        s.add_page();
        let shown = view(&s);
        assert_eq!((shown.grids.len(), shown.page, shown.hidden), (2, 1, 2));
        assert_eq!(*shown.grid(), Grid::default());
        assert_eq!(field(&s, "paramPages")[3], pages[2]);
        s.remove_page();
        assert_eq!(field(&s, "paramPages"), pages);
        assert_eq!((view(&s).grids.len(), view(&s).hidden), (1, 2));
        // Together there are no more than five.
        s.add_page();
        s.add_page();
        let full = field(&s, "paramPages");
        assert_eq!(full.as_array().unwrap().len(), MAX_PAGES);
        s.error = false;
        s.add_page();
        assert!(s.error && s.message.contains("hidden"), "{}", s.message);
        assert_eq!(field(&s, "paramPages"), full);
    }

    #[test]
    fn midi_targets_are_the_controls_on_the_pages() {
        let grid = json!([5, 5, 99, -1, -1, -1]);
        for (count, fields, saved) in [
            (45, json!({}), None),
            (4, json!({ "paramGrid": [0, 2] }), Some(2)),
            (
                20,
                json!({ "paramPages": [null, grid], "pageCount": 5 }),
                Some(5),
            ),
            (4, json!({ "paramPages": [null, null, grid] }), None),
            (
                20,
                json!({ "paramPages": [[], grid, null], "pageCount": 0 }),
                Some(5),
            ),
        ] {
            let (mut s, id) = state(count, fields);
            s.on_midi(0, "");
            let targets = mapping::targets(&s.editor.graph, &s.midi.params).into_iter();
            let targets: HashSet<u32> = targets
                .filter_map(|option| match option.target {
                    Target::Param { id, .. } => Some(id),
                    Target::Action { .. } => None,
                })
                .collect();
            let shown = view(&s).grids.into_iter().flatten().flatten();
            // An automatic page also holds controls that the engine has not curated.
            // It takes these only from a page that is saved.
            let known = |id: &u32| id.is_multiple_of(3) || saved == Some(*id);
            let shown: HashSet<u32> = shown
                .filter(|p| s.params.param(&id, *p).is_some() && known(p))
                .collect();
            assert!(!shown.is_empty() && saved.is_none_or(|id| shown.contains(&id)));
            assert_eq!(shown, targets);
        }
    }

    #[test]
    fn the_route_is_only_awaited_for_controls_the_engine_does_not_follow() {
        let (mut s, _) = state(40, json!({}));
        s.session.running = true;
        s.session.committed = Some(s.editor.graph.clone());
        // Both pages hold curated controls only, which the engine follows.
        s.assign_slot(0, 18);
        assert!(!s.pages_await_route());
        s.assign_slot(0, 38);
        assert!(s.pages_await_route());
        s.session.committed = Some(s.editor.graph.clone());
        assert!(!s.pages_await_route());
        // Nothing depends on one that was taken off, unless MIDI moves it.
        s.clear_slot(0);
        assert!(!s.pages_await_route());
        for (param, waits) in [(3, false), (38, true)] {
            let mut document = s.editor.graph.to_json();
            document["midi_control_bindings"] = json!([{
                "id": "1", "enabled": true,
                "source": { "device_identifier": "a", "protocol": "midi1", "device_name": "Keys" },
                "match": { "channel": 1, "message": { "kind": "cc", "number": 21 } },
                "transform": { "mode": "absolute", "pickup": true, "invert": false,
                    "min": 0.0, "max": 1.0, "sensitivity": 1.0 },
                "target": { "type": "node_param", "node_id": s.pages.node, "param_id": param },
            }]);
            let graph = crate::graph::Graph::from_json(&document).unwrap();
            s.editor.load(graph);
            assert_eq!(s.mapped_params(), HashSet::from([param]));
            assert_eq!(s.pages_await_route(), waits, "{param}");
        }
        s.session.committed = Some(s.editor.graph.clone());
        assert!(!s.pages_await_route());
    }

    #[test]
    fn only_a_plugin_has_pages() {
        let mut s = State::default();
        s.open_pages();
        assert!(s.error && s.dialog == Dialog::None);
        s.change_plugin_page(1);
        assert!(!s.editor.dirty);
    }
}
