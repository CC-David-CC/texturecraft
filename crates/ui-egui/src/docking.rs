//! The dock host: every side panel (assets, texture set list, layers, texture set settings,
//! properties, display/shader settings, history, log, the tool shelf) is a tab that can be docked,
//! tabbed, resized, floated and closed around the viewport. craft-ui's `DockArea` draws the frames,
//! tab strips, iconic columns and their flyouts, floating windows and drop previews and owns the
//! gestures; this module names the panels, builds the default arrangement, applies the dock's
//! changes and hosts the panel bodies, which live in each area's own module.
//!
//! The viewport is the central canvas: it stays docked, never takes tabs and is the only panel
//! that cannot close or float. The tool shelf sits in a dock column at the start edge, and the
//! panels of the icon rail (Export, Log, Display, Shader, History) in an iconic column at the end
//! edge, each opening in its flyout. The layout persists with `UiState` as a craft-behavior
//! `Workspace`; a layout that does not load or validate becomes the default.

use std::collections::BTreeSet;
use std::sync::Arc;

use craft::behavior::IconId;
use craft::behavior::dock::{Action, Column, DockEdge, DockPlacement, Group, Layout, Location, Node, PanelPlace, PanelState, Permissions, SplitSize, node_at};
use craft::behavior::flow::Axis;
use craft::ui::contract::{Bind, BodyCx, Gap, Pad, PadEdges, PastEnd, PlainData, ShowContainer as _, SizeLimits, Tracked};
use craft::ui::docking::{DockConfig, DockGrid, DockHeights, DockPanels, GroupAt, HidePanels, PanelKey, PanelSpec, PanelSpecs};
use craft::ui::layout_components::Stack;
use craft::ui::patterns::dock::DockArea;
use craft::ui::primitives::IconSpec;
use egui::{Rect, Ui, Vec2, vec2};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::TextureCraftApp;
use crate::i18n::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Panel {
    Viewport,
    Assets,
    /// A second Assets panel with its own search, type and folder (the Assets panel's folder button)
    AssetsSecond,
    // Saved layouts name the bake panels by their earlier names
    #[serde(rename = "BakeMaps")]
    MeshMapSettings,
    #[serde(rename = "BakeSettings")]
    CommonSettings,
    MeshMapBakers,
    TextureSetList,
    Layers,
    TextureSetSettings,
    Properties,
    Display,
    Shader,
    History,
    Log,
    BakingLog,
    Export,
    /// The path tracer's settings (Window ▸ Views ▸ Renderer Settings, Rendering mode only)
    Renderer,
    /// The tool shelf: the tool buttons in a dock column of their own, shown or hidden by Window ▸ Toolbars ▸ Tools
    Tools,
}

/// Window ▸ Views items and the panels they show or hide.
pub const VIEWS: [(&str, Panel); 15] = [
    ("ui.view.assets", Panel::Assets),
    ("ui.view.bakingLog", Panel::BakingLog),
    ("ui.view.bakeMaps", Panel::MeshMapSettings),
    ("ui.view.bakeSettings", Panel::CommonSettings),
    ("ui.view.display", Panel::Display),
    ("ui.view.export", Panel::Export),
    ("ui.view.history", Panel::History),
    ("ui.view.layers", Panel::Layers),
    ("ui.view.log", Panel::Log),
    ("ui.view.meshMapBakers", Panel::MeshMapBakers),
    ("ui.view.properties", Panel::Properties),
    ("ui.view.renderer", Panel::Renderer),
    ("ui.view.shader", Panel::Shader),
    ("ui.view.textureSetList", Panel::TextureSetList),
    ("ui.view.textureSetSettings", Panel::TextureSetSettings),
];

/// The panel a Window ▸ Views item toggles.
pub fn view_panel(id: &str) -> Option<Panel> {
    VIEWS.iter().find(|(v, _)| *v == id).map(|(_, p)| *p)
}

/// The panels of the iconic end column, top to bottom: the icon rail's order. Texture Set Settings, also on the
/// rail's icon list, stays tabbed beside Layers.
const RAIL_PANELS: [Panel; 5] = [Panel::Export, Panel::Log, Panel::Display, Panel::Shader, Panel::History];

impl Panel {
    /// Whether Window ▸ Views offers the panel in `mode`, as measured on the reference app: Baking
    /// has its own panels and lacks Assets, Export, Layers, Properties, Renderer Settings, Shader
    /// Settings and Texture Set Settings; Rendering keeps only Display Settings, Log, Renderer
    /// Settings, Shader Settings and the texture set list.
    pub(crate) fn available_in(self, mode: crate::state::Mode) -> bool {
        use crate::state::Mode;
        match self {
            Self::MeshMapSettings | Self::CommonSettings | Self::MeshMapBakers | Self::BakingLog => mode == Mode::Baking,
            Self::Assets | Self::AssetsSecond | Self::Layers | Self::Properties | Self::TextureSetSettings | Self::Export => mode == Mode::Painting,
            Self::History => mode != Mode::Rendering,
            Self::Shader => mode != Mode::Baking,
            Self::Renderer => mode == Mode::Rendering,
            Self::Viewport | Self::TextureSetList | Self::Display | Self::Log | Self::Tools => true,
        }
    }

    pub const ALL: [Panel; 18] = [
        Panel::Viewport,
        Panel::Assets,
        Panel::AssetsSecond,
        Panel::MeshMapSettings,
        Panel::CommonSettings,
        Panel::MeshMapBakers,
        Panel::TextureSetList,
        Panel::Layers,
        Panel::TextureSetSettings,
        Panel::Properties,
        Panel::Display,
        Panel::Shader,
        Panel::History,
        Panel::Log,
        Panel::BakingLog,
        Panel::Export,
        Panel::Renderer,
        Panel::Tools,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Panel::Viewport => "Viewport",
            Panel::Assets => "Assets",
            // The second panel shows every type at first, so it's named for that, as the reference names it
            Panel::AssetsSecond => "All",
            Panel::MeshMapSettings => "Mesh Map Settings",
            Panel::CommonSettings => "Common Settings",
            Panel::MeshMapBakers => "Mesh Map Bakers",
            Panel::TextureSetList => "Texture Sets",
            Panel::Layers => "Layers",
            Panel::TextureSetSettings => "Texture Set Settings",
            Panel::Properties => "Properties",
            Panel::Display => "Display Settings",
            Panel::Shader => "Shader Settings",
            Panel::History => "History",
            Panel::Log => "Log",
            Panel::BakingLog => "Baking Log",
            Panel::Export => "Export",
            Panel::Renderer => "Renderer Settings",
            Panel::Tools => "Tools",
        }
    }

    /// Where the panel floats when it has never been laid out, cascaded.
    fn float_rect(self) -> Option<Rect> {
        let slot = match self {
            Panel::Display => 0.0,
            Panel::Shader => 1.0,
            Panel::History => 2.0,
            Panel::Log => 3.0,
            Panel::Export => 4.0,
            Panel::Renderer => 5.0,
            Panel::BakingLog => 6.0,
            _ => return None,
        };
        Some(Rect::from_min_size(egui::pos2(960.0, 90.0 + 50.0 * slot), vec2(300.0, 380.0)))
    }

    /// The panel's icon in an iconic column: a name of the framework's catalog or of TextureCraft's own set
    /// (`app_icons`). Static, so it is set in the panel's spec rather than refreshed each pass.
    fn icon(self) -> Option<&'static str> {
        match self {
            Panel::Export => Some(crate::app_icons::EXPORT),
            Panel::Log => Some(crate::app_icons::LOG),
            Panel::Display => Some("monitor"),
            Panel::Shader => Some("adjustments"),
            Panel::History => Some(crate::app_icons::HISTORY),
            Panel::TextureSetSettings => Some("layers"),
            _ => None,
        }
    }
}

/// The saved panel arrangement: craft-behavior's workspace over TextureCraft's panels.
pub type Workspace = craft::behavior::dock::Workspace<Panel>;

/// The viewport never moves, floats, closes or takes tabs; panels dock beside it. The tool shelf is a toolbar: it
/// takes a column of its own, never collapses to an icon, and cannot close, since it hides only through
/// Window ▸ Toolbars ▸ Tools; it still moves and floats by dragging.
pub fn permissions(panel: &Panel) -> Permissions {
    match panel {
        Panel::Viewport => Permissions::PROTECTED.accepts_splits(true),
        Panel::Tools => Permissions::ALL.collapses(false).shares_column(false).closable(false),
        _ => Permissions::default(),
    }
}

fn tabs(panels: &[Panel]) -> Node<Panel> {
    Node::tabs(panels.to_vec(), 0)
}

fn split(axis: Axis, size: SplitSize, first: Node<Panel>, second: Node<Panel>) -> Node<Panel> {
    Node::split(axis, size, first, second)
}

/// The share of a split beside a dock. A dock sizes itself to its columns, so the renderer reads no share there; the
/// split still needs a valid one.
const DOCK_SPLIT: SplitSize = SplitSize::Ratio(0.5);

/// The start edge's dock: the tool shelf in a column of its own, one tool button wide. The column is stepped, so the
/// shelf's grid sizes it; without steps it would take a whole panel column's width.
fn tool_dock() -> Node<Panel> {
    Node::dock(DockEdge::Start, vec![Column::new(vec![Group::new(vec![Panel::Tools], 0)]).with_steps(1)])
}

/// The end edge's dock: `panels` in one iconic column, a group each, in order; `None` when there are none, since a
/// column needs a group.
fn rail_dock(panels: &[Panel]) -> Option<Node<Panel>> {
    if panels.is_empty() {
        return None;
    }

    let groups = panels.iter().map(|panel| Group::new(vec![*panel], 0)).collect();
    Some(Node::dock(DockEdge::End, vec![Column::new(groups).with_iconic(true)]))
}

/// `root` with the `end` dock beside it, nested as a new dock nests (`Target::NewDock`): the dock is the second child
/// of a horizontal split. Inside a start dock's split, so the start dock stays the outer first child.
fn with_end_dock(root: Node<Panel>, end: Node<Panel>) -> Node<Panel> {
    match root {
        Node::Split { axis: Axis::X, size, first, second, .. } if matches!(&*first, Node::Dock { side: DockEdge::Start, .. }) => {
            split(Axis::X, size, *first, split(Axis::X, DOCK_SPLIT, *second, end))
        }
        root => split(Axis::X, DOCK_SPLIT, root, end),
    }
}

/// `root` with the `start` dock beside it as the first child of a horizontal split, as a new dock nests.
fn with_start_dock(root: Node<Panel>, start: Node<Panel>) -> Node<Panel> {
    split(Axis::X, DOCK_SPLIT, start, root)
}

/// The edge of the dock `panel` sits in; `None` for a panel of the split tree, a floating one or a closed one.
fn dock_edge(layout: &Layout<Panel>, panel: &Panel) -> Option<DockEdge> {
    let Some(PanelPlace::Dock { path, .. }) = layout.place(panel) else { return None };
    match layout.root.as_ref().and_then(|root| node_at(root, &path)) {
        Some(Node::Dock { side, .. }) => Some(*side),
        _ => None,
    }
}

/// The default: the tool shelf, assets (4 tile columns at 1920 px) left of the viewport, then texture sets, layers
/// (tabbed with texture set settings) and properties, then the iconic column of the rail panels
pub fn default_workspace() -> Workspace {
    use Panel::*;

    // The Assets split keeps four tiles visible at the reference window width
    const ASSETS_SPLIT_RATIO: f32 = 0.16;
    const VIEWPORT_SPLIT_RATIO: f32 = 0.80;

    // Three texture set rows show at the default window height
    const TEXTURE_SET_SPLIT_RATIO: f32 = 0.2;

    // Leave room for three layer rows and the fill's channel controls
    const LAYERS_SPLIT_RATIO: f32 = 0.34;

    let column = split(
        Axis::Y,
        SplitSize::Ratio(TEXTURE_SET_SPLIT_RATIO),
        tabs(&[TextureSetList]),
        split(Axis::Y, SplitSize::Ratio(LAYERS_SPLIT_RATIO), tabs(&[Layers, TextureSetSettings]), tabs(&[Properties])),
    );
    let canvas = split(
        Axis::X,
        SplitSize::Ratio(ASSETS_SPLIT_RATIO),
        tabs(&[Assets]),
        split(Axis::X, SplitSize::Ratio(VIEWPORT_SPLIT_RATIO), tabs(&[Viewport]), column),
    );
    let mut root = with_start_dock(canvas, tool_dock());
    if let Some(rail) = rail_dock(&RAIL_PANELS) {
        root = with_end_dock(root, rail);
    }

    let mut hidden: Vec<(Panel, Location<Panel>)> =
        Panel::ALL.into_iter().filter(|panel| !RAIL_PANELS.contains(panel)).filter_map(|panel| Some((panel, floating_location(panel.float_rect()?)))).collect();
    for (panel, anchor) in [(MeshMapSettings, TextureSetList), (CommonSettings, TextureSetList), (MeshMapBakers, TextureSetList), (AssetsSecond, Assets)] {
        hidden.push((panel, Location::new(Some(anchor), DockPlacement::tab(None))));
    }

    Workspace::from_parts(Layout::new(Some(root), Vec::new()), hidden, Vec::new())
}

/// Where a closed panel reopens as its own floating window at `rect`
fn floating_location(rect: Rect) -> Location<Panel> {
    let mut location = Location::new(None, DockPlacement::tab(None));
    location.floating = Some(rect);
    location
}

/// craft-ui's checks plus the viewport's: a saved or hand-edited file cannot hide, float, group
/// or collapse it.
pub fn validate(workspace: &Workspace) -> Result<(), String> {
    workspace.validate().map_err(|error| error.to_string())?;
    let layout = workspace.layout();
    if layout.floating.iter().any(|window| window.contains(&Panel::Viewport)) {
        return Err("The viewport cannot float".into());
    }

    if workspace.hidden().iter().any(|(panel, _)| *panel == Panel::Viewport) {
        return Err("The viewport cannot be hidden".into());
    }

    let mut found = false;
    let mut nodes: Vec<&Node<Panel>> = layout.root.iter().collect();
    while let Some(node) = nodes.pop() {
        match node {
            Node::Split { first, second, .. } => {
                nodes.push(first);
                nodes.push(second);
            }
            Node::Tabs { panels, .. } if panels.contains(&Panel::Viewport) => {
                if panels.len() != 1 {
                    return Err("The viewport cannot share a tab group".into());
                }

                found = true;
            }
            Node::Stack { entries, .. } if entries.iter().any(|entry| entry.panel == Panel::Viewport) => {
                return Err("The viewport cannot be collapsed".into());
            }
            Node::Dock { columns, .. } if columns.iter().flat_map(|column| &column.groups).any(|group| group.panels.contains(&Panel::Viewport)) => {
                return Err("The viewport cannot be in a dock".into());
            }
            _ => {}
        }
    }
    if found { Ok(()) } else { Err("The panel layout must contain the viewport".into()) }
}

/// A layout saved before the dock had its tool and icon columns, given them. A layout of either mode without a start
/// dock gets the tool column when the shelf is nowhere in it. A painting layout (it holds no bake panel) without an
/// end dock gets the iconic column, holding only the rail panels that are closed in it: a rail panel the user docked
/// or floated stays where it is. A layout that has both docks comes back unchanged.
fn with_missing_columns(workspace: Workspace) -> Workspace {
    let layout = workspace.layout();
    let baking = [Panel::MeshMapBakers, Panel::CommonSettings].iter().any(|panel| layout.contains(panel));
    let start = (layout.dock_path(DockEdge::Start).is_none() && !layout.contains(&Panel::Tools)).then(tool_dock);
    let closed_rail: Vec<Panel> = if baking || layout.dock_path(DockEdge::End).is_some() {
        Vec::new()
    } else {
        RAIL_PANELS.into_iter().filter(|panel| !layout.contains(panel)).collect()
    };
    let end = rail_dock(&closed_rail);
    if start.is_none() && end.is_none() {
        return workspace;
    }

    let mut moved = closed_rail;
    if start.is_some() {
        moved.push(Panel::Tools);
    }

    let mut layout = layout.clone();
    let Some(mut root) = layout.root.take() else { return workspace };
    if let Some(start) = start {
        root = with_start_dock(root, start);
    }
    if let Some(end) = end {
        root = with_end_dock(root, end);
    }
    layout.root = Some(root);

    let mut hidden = workspace.hidden().to_vec();
    hidden.retain(|(panel, _)| !moved.contains(panel));
    Workspace::from_parts(layout, hidden, workspace.floated().to_vec())
}

// ---------------------------------------------------------------------------------------------
// The live dock

/// Width of the bake layout's texture set and mesh map bakers column in points: the reference's scaled to our larger font
const BAKERS_COLUMN_WIDTH: f32 = 232.0;
/// Width of the bake layout's common and mesh map settings column, in points: both tab names fit beside the ×
const SETTINGS_COLUMN_WIDTH: f32 = 380.0;
/// Height of the log under the bake layout's columns, in points
const BAKING_LOG_HEIGHT: f32 = 160.0;
/// Share of the first bake column the texture set list takes above the mesh map bakers
const TEXTURE_SET_LIST_SHARE: f32 = 0.4;

/// The dock layout (part of `UiState`; serialized as a craft-behavior `Workspace`).
#[derive(Clone, Debug)]
pub struct Dock {
    workspace: Workspace,
    /// A panel to bring in front of the other floating windows on the next frame.
    raise: Option<Panel>,
    /// A saved layout could not be read, so this is the painting default in its place
    replaced_unreadable: bool,
}

impl Default for Dock {
    fn default() -> Self {
        Dock { workspace: default_workspace(), raise: None, replaced_unreadable: false }
    }
}

impl PartialEq for Dock {
    fn eq(&self, other: &Self) -> bool {
        self.workspace == other.workspace
    }
}

impl Serialize for Dock {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.workspace.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Dock {
    /// Never fails: a layout that cannot be read or fails the viewport's rules is the default.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Dock::from_value(Value::deserialize(d)?))
    }
}

impl Dock {
    /// The dock for a saved layout; the default, marked as a replacement, when it is not a valid workspace
    pub fn from_value(value: Value) -> Dock {
        let unreadable = Dock { replaced_unreadable: true, ..Dock::default() };
        let default = default_workspace();
        let loaded = serde_json::from_value::<Workspace>(value).ok();
        let Some(mut workspace) = loaded.filter(|w| validate(w).is_ok()) else { return unreadable };

        workspace.reconcile(|_| true, permissions, &default);
        let workspace = with_missing_columns(workspace);
        if validate(&workspace).is_err() {
            return unreadable;
        }

        Dock { workspace, raise: None, replaced_unreadable: false }
    }

    /// Whether a saved layout could not be read and this dock is the painting default instead
    pub(crate) fn replaced_unreadable(&self) -> bool {
        self.replaced_unreadable
    }

    /// The tool shelf, texture sets over the bakers, the two settings tabs, the Baking Log under both, then the
    /// viewport. Baking shows no icon rail, so the rail panels open floating there.
    pub(crate) fn for_baking() -> Self {
        let painting = default_workspace();
        let mut hidden = painting.hidden().to_vec();
        for panel in [Panel::Assets, Panel::AssetsSecond, Panel::Layers, Panel::TextureSetSettings, Panel::Properties] {
            if let Ok(location) = painting.layout().location(&panel) {
                hidden.push((panel, location));
            }
        }
        hidden.extend(RAIL_PANELS.into_iter().filter_map(|panel| Some((panel, floating_location(panel.float_rect()?)))));

        let bake_panels = [Panel::MeshMapSettings, Panel::CommonSettings, Panel::MeshMapBakers, Panel::BakingLog];
        hidden.retain(|(panel, _)| !bake_panels.contains(panel));

        let list_column = split(Axis::Y, SplitSize::Ratio(TEXTURE_SET_LIST_SHARE), tabs(&[Panel::TextureSetList]), tabs(&[Panel::MeshMapBakers]));
        let settings_column = tabs(&[Panel::CommonSettings, Panel::MeshMapSettings]);
        let columns = split(Axis::X, SplitSize::FixedFirst(BAKERS_COLUMN_WIDTH), list_column, settings_column);
        let columns_over_log = split(Axis::Y, SplitSize::FixedSecond(BAKING_LOG_HEIGHT), columns, tabs(&[Panel::BakingLog]));
        let columns_width = BAKERS_COLUMN_WIDTH + SETTINGS_COLUMN_WIDTH;
        let canvas = split(Axis::X, SplitSize::FixedFirst(columns_width), columns_over_log, tabs(&[Panel::Viewport]));
        // The baking shelf holds the paint tool while the bake paint brush is on, so the tool column stays
        let root = with_start_dock(canvas, tool_dock());
        let workspace = Workspace::from_parts(Layout::new(Some(root), Vec::new()), hidden, painting.floated().to_vec());

        Dock { workspace, raise: None, replaced_unreadable: false }
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn is_open(&self, p: Panel) -> bool {
        self.workspace.layout().contains(&p)
    }

    /// Open and the front tab of its group.
    pub fn is_visible(&self, p: Panel) -> bool {
        self.workspace.layout().panel_state(&p) == PanelState::Front
    }

    /// Hide a visible panel, otherwise bring it up.
    pub fn toggle(&mut self, p: Panel) {
        if self.is_visible(p) { self.close(p) } else { self.focus(p) }
    }

    pub fn close(&mut self, p: Panel) {
        if let Err(error) = self.workspace.set_visible(p, false, None, false, permissions) {
            log::warn!("panel {p:?} was not closed: {error}");
        }
    }

    /// Open `p` (where it was when closed, else where it lives by default) and bring it to the
    /// front.
    pub fn focus(&mut self, p: Panel) {
        let mut next = self.workspace.clone();
        match next.set_visible(p, true, None, false, permissions) {
            Ok(()) if validate(&next).is_ok() => {
                self.workspace = next;
                self.raise = Some(p);
            }
            Ok(()) => log::warn!("panel {p:?} was not opened: it would break the viewport's rules"),
            Err(error) => log::warn!("panel {p:?} was not opened: {error}"),
        }
    }

    /// One change from the dock area's gestures. A change that is rejected leaves the layout as
    /// it was.
    fn apply(&mut self, action: Action<Panel>) {
        let mut next = self.workspace.clone();
        match next.apply(action, false, permissions) {
            Ok(_) if validate(&next).is_ok() => self.workspace = next,
            Ok(_) => log::warn!("a panel move would break the viewport's rules"),
            Err(error) => log::warn!("a panel move was not applied: {error}"),
        }
    }
}

/// Shows or hides `panel`: a panel of an iconic column opens or closes in its flyout and the layout stays as it is;
/// any other panel toggles in the dock ([`Dock::toggle`]).
pub(crate) fn toggle_panel(app: &mut TextureCraftApp, panel: Panel) {
    if app.ui.dock.workspace().layout().opens_in_flyout(&panel) {
        app.ui.flyout = if app.ui.flyout == Some(panel) { None } else { Some(panel) };
    } else {
        app.ui.dock.toggle(panel);
    }
}

/// Shows `panel`: in its flyout when it sits in an iconic column, else opened and brought to the front in the dock
/// ([`Dock::focus`]).
pub(crate) fn open_panel(app: &mut TextureCraftApp, panel: Panel) {
    if app.ui.dock.workspace().layout().opens_in_flyout(&panel) {
        app.ui.flyout = Some(panel);
    } else {
        app.ui.dock.focus(panel);
    }
}

/// `ui.dock.apply` for the automation interface: the dock action applied as the dock area applies one, kept only
/// when the result also passes the viewport's rules. `None` for any other method. TextureCraft has no panel lock.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn dock_method(app: &mut TextureCraftApp, method: &str, params: &Value) -> Option<Result<Value, String>> {
    let mut next = app.ui.dock.workspace.clone();
    let reply = craft::automation::dock::dock_method(&mut next, &*app.docks.specs, false, method, params)?;
    if reply.is_ok() {
        if let Err(error) = validate(&next) {
            return Some(Err(error));
        }

        app.ui.dock.workspace = next;
    }
    Some(reply)
}

/// The dock's part of `ui.inspect`: the workspace as JSON.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn dock_inspect(app: &TextureCraftApp) -> Value {
    craft::automation::dock::inspect(app.ui.dock.workspace())
}

/// What the dock area keeps between passes: the workspace it shows, the panels' specs and the panels the toolbar
/// switches leave shown
#[derive(Default)]
pub(crate) struct LiveDock {
    shown: Option<Arc<Workspace>>,
    specs: Tracked<DockSpecs>,
    /// The panels that stay while Window ▸ Toolbars ▸ Docks or Tools is off (`HidePanels::Except`); written only when
    /// it differs, since the dock keys its pruned layout by the revision
    kept: Tracked<BTreeSet<PanelKey>>,
}

impl LiveDock {
    /// The `Arc` the dock shows for `workspace`: the last one while the arrangement is the same, so an idle pass reads no spec
    fn shown(&mut self, workspace: &Workspace) -> Arc<Workspace> {
        if let Some(shown) = self.shown.as_ref().filter(|shown| ***shown == *workspace) {
            return Arc::clone(shown);
        }

        let shown = Arc::new(workspace.clone());
        self.shown = Some(Arc::clone(&shown));
        shown
    }
}

/// Every panel of `layout` that the toolbar switches leave shown: the panels docked at the end edge hide while `docks`
/// is off, those docked at the start edge while `tools` is off. A panel's edge is where it sits now, so a rail panel
/// the user floated or docked between the edges stays.
fn kept_panels(layout: &Layout<Panel>, docks: bool, tools: bool) -> BTreeSet<PanelKey> {
    layout
        .panels()
        .into_iter()
        .filter(|panel| match dock_edge(layout, panel) {
            Some(DockEdge::End) => docks,
            Some(DockEdge::Start) => tools,
            _ => true,
        })
        .map(PanelKey::of)
        .collect()
}

/// What the dock reads of the panels: their tab names, in [`Panel::ALL`] order.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
struct DockSpecs {
    labels: Vec<String>,
}

impl PanelSpecs<Panel> for DockSpecs {
    fn spec(&self, panel: &Panel) -> PanelSpec {
        let label = Panel::ALL.iter().position(|p| p == panel).and_then(|index| self.labels.get(index)).cloned().unwrap_or_default();
        // Every panel body is TextureCraft's own egui code: the dock runs it with the window's style.
        let mut spec = PanelSpec::new(label).limits(SizeLimits::at_least(min_size(*panel))).float_size(FLOATING_SIZE.max(min_size(*panel))).host_body();
        if let Some(icon) = panel.icon() {
            spec = spec.icon(IconSpec::svg(IconId::new(icon)));
        }
        match panel {
            Panel::Viewport => spec.canvas(),
            // One column of tool buttons at first; a drag widens it up to one column per slot
            Panel::Tools => spec.grid(DockGrid::rail(crate::toolbar::shelf_cells())),
            // The lists fill their flyout, so it opens at one height whatever they hold; docked they give way
            Panel::History | Panel::Log => spec.heights(DockHeights::new(LIST_PANEL_HEIGHT).compact(PANEL_MIN_SIZE.y)),
            // The section tabs (and the view mode, the shader header) stay pinned above the body the group scrolls
            Panel::Display | Panel::Shader => spec.strip(),
            _ => spec,
        }
    }

    fn permissions(&self, panel: &Panel) -> Permissions {
        permissions(panel)
    }
}

/// The tab name of `panel` in the interface language.
fn label(app: &TextureCraftApp, panel: Panel) -> String {
    match panel {
        Panel::Properties => crate::properties_panel::properties_title(app),
        p => tr(p.name()).to_string(),
    }
}

/// Reads the tab names, moving the specs' revision only when one changed.
fn refresh_specs(app: &mut TextureCraftApp) {
    let labels: Vec<String> = Panel::ALL.iter().map(|panel| label(app, *panel)).collect();
    if app.docks.specs.labels != labels {
        app.docks.specs.labels = labels;
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing

/// Draw the dock (viewport and panels) into `ui`. While the shell hides its chrome (`chrome_hidden`) the dock shows the
/// viewport alone: it stays the same view in the same dock, so it keeps its focus and state across Hide UI.
pub fn show(app: &mut TextureCraftApp, ui: &mut Ui, chrome_hidden: bool) {
    // Rendering keeps disabled panels visible because it shares the painting dock
    let dock_mode = if app.ui.mode == crate::state::Mode::Rendering { crate::state::Mode::Painting } else { app.ui.mode };
    for panel in Panel::ALL {
        let kept = panel.available_in(dock_mode) || (panel == Panel::Renderer && app.ui.mode == crate::state::Mode::Rendering);
        if !kept && app.ui.dock.is_open(panel) {
            app.ui.dock.close(panel);
        }
    }

    let context = ui.ctx().clone();
    refresh_specs(app);
    let shown = app.docks.shown(&app.ui.dock.workspace);

    // The set reads only the layout, the two switches and the chrome state, so a second pass of the frame computes the
    // same set
    let hiding = chrome_hidden || !(app.ui.toolbar_docks && app.ui.toolbar_tools);
    if hiding {
        let kept = if chrome_hidden {
            BTreeSet::from([PanelKey::of(&Panel::Viewport)])
        } else {
            kept_panels(shown.layout(), app.ui.toolbar_docks, app.ui.toolbar_tools)
        };
        if *app.docks.kept != kept {
            app.docks.kept.edit(|set| *set = kept);
        }
    }

    // Move the specs, the kept set and the open flyout out so the dock can borrow the app to draw panels
    let specs = std::mem::take(&mut app.docks.specs);
    let kept = std::mem::take(&mut app.docks.kept);
    let mut flyout = app.ui.flyout.take();
    // One request per pass: the raise is taken here, so a second pass raises nothing
    let raise = app.ui.dock.raise.take();

    // Keep drag targets on the dock so a floating title bar only moves its window. A pointer that opens a flyout keeps
    // the key focus where it was; the keyboard opening one moves it in
    let config = DockConfig::default().new_dock_zones(false).title_bar_docks(false).tab_close_buttons(true).flyout_pointer_keeps_focus(true);
    let output = {
        let mut panels = Panels { app: &mut *app, jumped: Jumped::default() };
        let mut area = DockArea::new("Panels", Bind::given(Arc::clone(&shown)), &specs, &mut panels, config).flyout(Bind::bound(&mut flyout)).auto_collapse();
        if hiding {
            area = area.hide(HidePanels::Except(&kept));
        }
        if let Some(panel) = raise {
            area = area.raise(panel);
        }
        area.show(ui)
    };

    app.docks.specs = specs;
    app.docks.kept = kept;
    // A panel body that opened a flyout during the pass (a command run from it) wrote `app.ui.flyout`; that request wins
    if app.ui.flyout.is_none() {
        app.ui.flyout = flyout;
    }

    if let Some(error) = &output.error {
        log::warn!("docking: {:?}", error.error);
    }

    // A layout changed by a panel takes priority over gestures from the old layout
    if app.ui.dock.workspace != *shown {
        craft::ui::runtime::drag::cancel(&context, craft::behavior::CancelReason::HostChanged);
        return;
    }

    for action in output.actions.into_iter().chain(output.requested) {
        app.ui.dock.apply(action);
    }
    // A panel dragged out of its flyout (floated or docked elsewhere) has left the iconic column: its flyout is gone
    if app.ui.flyout.as_ref().is_some_and(|panel| !app.ui.dock.workspace().layout().opens_in_flyout(panel)) {
        app.ui.flyout = None;
    }
}

/// The panels' contents for the dock area
struct Panels<'a> {
    app: &'a mut TextureCraftApp,
    jumped: Jumped,
}

/// The section a jump tab in a panel's strip asked for in this pass: the dock runs the strip before the body, which
/// reveals it
#[derive(Default)]
pub(crate) struct Jumped {
    display: Option<crate::display_settings::Part>,
    shader: Option<&'static str>,
}

/// How a panel's body stands off its edges: the framework panel padding on every edge, or above and below only for a panel
/// of full-width list rows. `None` for a panel with full-width content that sets its own margins.
fn body_inset(panel: Panel) -> Option<PadEdges> {
    match panel {
        Panel::Properties | Panel::Tools => None,
        Panel::History | Panel::Log => Some(PadEdges::Block),
        _ => Some(PadEdges::All),
    }
}

/// Height History and Log open at in a flyout, and ask for docked while their column has room
const LIST_PANEL_HEIGHT: f32 = 400.0;

/// Narrowest Properties panel and so its dock column: the 300 point design width plus the solid scroll bar; narrower, the 3D projection settings' X, Y, Z fields (the widest row) overlap
pub const PROPERTIES_MIN_WIDTH: f32 = 310.0;

/// Least size of a docked or floating panel other than the 3D view and Properties
const PANEL_MIN_SIZE: Vec2 = vec2(120.0, 60.0);

/// Least size of the 3D view
const VIEWPORT_MIN_SIZE: Vec2 = vec2(200.0, 150.0);

/// Size a panel opens at when it floats
const FLOATING_SIZE: Vec2 = vec2(300.0, 380.0);

/// Least size of `panel`, docked or floating; a dock column or split stops shrinking at its panels' largest
fn min_size(panel: Panel) -> Vec2 {
    match panel {
        Panel::Viewport => VIEWPORT_MIN_SIZE,
        Panel::Properties => vec2(PROPERTIES_MIN_WIDTH, PANEL_MIN_SIZE.y),
        _ => PANEL_MIN_SIZE,
    }
}

/// The body of every panel except the viewport, in a dock tab, a floating window or a flyout; `jumped` is the section
/// its strip's jump tab asked for in this pass
pub(crate) fn panel_body(app: &mut TextureCraftApp, ui: &mut Ui, panel: Panel, jumped: &Jumped) {
    // No project open: the library, the log and the shelf (greyed) work, the other panels about a project stay empty
    let works_empty = matches!(
        panel,
        Panel::Assets | Panel::AssetsSecond | Panel::Log | Panel::Layers | Panel::TextureSetList | Panel::Properties | Panel::Export | Panel::Tools
    );
    if !app.session.project_open && !works_empty {
        return;
    }

    // Let panels with full-width content set their own side margins; the shelf's grid measures its own padding
    let Some(edges) = body_inset(panel) else {
        panel_content(app, ui, panel, jumped);
        return;
    };

    // The dock group scrolls Display and Shader Settings, so their body takes the width and the height of its content
    let stack = Stack::new().gap(Gap::None).pad(Pad::Regular).pad_edges(edges);
    let stack = if matches!(panel, Panel::Display | Panel::Shader) { stack.fill_width() } else { stack.fill() };
    stack.show(ui, |ui, _| panel_content(app, ui, panel, jumped));
}

/// The content of `panel`'s body, inside its inset
fn panel_content(app: &mut TextureCraftApp, ui: &mut Ui, panel: Panel, jumped: &Jumped) {
    match panel {
        Panel::MeshMapSettings => crate::bake_mode::mesh_map_settings_panel(app, ui),
        Panel::Assets => crate::shelf::body(app, ui, crate::shelf::ShelfPanel::First),
        Panel::AssetsSecond => crate::shelf::body(app, ui, crate::shelf::ShelfPanel::Second),
        Panel::CommonSettings => crate::bake_mode::common_settings_panel(app, ui),
        Panel::MeshMapBakers => crate::bake_mode::mesh_map_bakers_panel(app, ui),
        Panel::TextureSetList => {
            let mode = if app.ui.mode == crate::state::Mode::Baking {
                crate::texture_set_list::SetListMode::Baking
            } else {
                crate::texture_set_list::SetListMode::Painting
            };
            crate::texture_set_list::show(app, ui, mode);
        }
        Panel::Layers => crate::layers_panel::show(app, ui),
        Panel::TextureSetSettings => crate::texture_set_settings::show(app, ui),
        Panel::Properties => crate::properties_panel::properties(app, ui, PastEnd::Always),
        Panel::Tools => crate::toolbar::tool_shelf(app, ui),

        // The dock group scrolls these two, under their pinned strip
        Panel::Display => crate::display_settings::body(app, ui, jumped.display.as_ref()),
        Panel::Shader => crate::shader_settings::body(app, ui, jumped.shader.as_ref()),
        // Each of these panels owns its scroll area
        Panel::History => crate::history_panel::body(app, ui),
        Panel::Log => crate::log_panel::body(app, ui),
        Panel::BakingLog => crate::baking_log::body(app, ui),
        Panel::Export => crate::export_panel::body(app, ui),
        Panel::Renderer => crate::render_mode::settings_body(app, ui),
        Panel::Viewport => {}
    }
}

impl DockPanels<Panel> for Panels<'_> {
    fn body(&mut self, panel: &Panel, ui: &mut Ui, _: &mut BodyCx<'_>) {
        // The viewport is its group's `group_view`
        if *panel != Panel::Viewport {
            panel_body(self.app, ui, *panel, &self.jumped);
        }
    }

    /// The pinned strip of Display and Shader Settings, inset as their bodies are
    fn strip(&mut self, panel: &Panel, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        // No project open: the body stays empty, and so does its strip
        if !self.app.session.project_open {
            return;
        }
        let Self { app, jumped } = self;
        Stack::new().gap(Gap::None).pad(Pad::Regular).fill_width().show(ui, |ui, _| match panel {
            Panel::Display => jumped.display = crate::display_settings::strip(app, ui, cx),
            Panel::Shader => jumped.shader = crate::shader_settings::strip(app, ui, cx),
            _ => {}
        });
    }

    /// The viewport, edge to edge in its group.
    fn group_view(&mut self, panels: &[Panel], _: usize, ui: &mut Ui, at: GroupAt, cx: &mut BodyCx<'_>) -> Option<f32> {
        let GroupAt::Show(rect) = at else { return None };
        if !panels.contains(&Panel::Viewport) {
            return None;
        }

        let chrome_hidden = cx.shell().is_some_and(|shell| shell.chrome_hidden());
        crate::viewport::central(self.app, ui, chrome_hidden);
        Some(rect.height())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panels_of(w: &Workspace) -> Vec<Panel> {
        w.layout().panels().into_iter().copied().collect()
    }

    /// `node` without its docks: a split beside a dock becomes its other child
    fn without_docks(node: Node<Panel>) -> Option<Node<Panel>> {
        match node {
            Node::Dock { .. } => None,
            Node::Split { axis, size, first, second, .. } => match (without_docks(*first), without_docks(*second)) {
                (Some(first), Some(second)) => Some(split(axis, size, first, second)),
                (first, second) => first.or(second),
            },
            node => Some(node),
        }
    }

    /// `workspace` as a build before the tool and icon columns saved it: no docks, no tool shelf, and the rail panels
    /// closed at their floating places
    fn saved_before_the_columns(workspace: &Workspace) -> Workspace {
        let mut layout = workspace.layout().clone();
        layout.root = layout.root.take().and_then(without_docks);
        let mut hidden: Vec<(Panel, Location<Panel>)> =
            workspace.hidden().iter().filter(|(panel, _)| !RAIL_PANELS.contains(panel) && *panel != Panel::Tools).cloned().collect();
        hidden.extend(RAIL_PANELS.into_iter().filter_map(|panel| Some((panel, floating_location(panel.float_rect()?)))));
        Workspace::from_parts(layout, hidden, workspace.floated().to_vec())
    }

    #[test]
    fn default_workspace_has_every_panel_and_is_valid() {
        let workspace = default_workspace();
        let layout = workspace.layout();

        assert!(validate(&workspace).is_ok());

        for panel in Panel::ALL {
            let shown = layout.panels().into_iter().filter(|shown| **shown == panel).count();
            let hidden = workspace.hidden().iter().filter(|(hidden, _)| *hidden == panel).count();
            assert_eq!(shown + hidden, 1, "{panel:?} is shown or hidden exactly once");
        }

        for panel in RAIL_PANELS {
            assert_eq!(dock_edge(layout, &panel), Some(DockEdge::End), "{panel:?} sits in the end column");
            assert!(layout.opens_in_flyout(&panel), "{panel:?} opens in its flyout");
        }
        assert_eq!(dock_edge(layout, &Panel::Tools), Some(DockEdge::Start), "the shelf sits in the start column");
        assert!(!layout.opens_in_flyout(&Panel::Tools), "the shelf's column is not iconic");
    }

    #[test]
    fn a_saved_split_keeps_its_own_share() {
        let default = default_workspace();
        let mut layout = default.layout().clone();
        let Some(Node::Split { second: between, .. }) = layout.root.as_mut() else { panic!("tools | rest") };
        let Node::Split { first: canvas, .. } = between.as_mut() else { panic!("canvas | rail") };
        let Node::Split { second: right, .. } = canvas.as_mut() else { panic!("assets | rest") };
        let Node::Split { second: column, .. } = right.as_mut() else { panic!("viewport | right column") };
        let Node::Split { second: below_sets, .. } = column.as_mut() else { panic!("texture sets | rest") };
        let Node::Split { size, .. } = below_sets.as_mut() else { panic!("layers | properties") };
        *size = SplitSize::Ratio(0.57);
        let workspace = Workspace::from_parts(layout, default.hidden().to_vec(), default.floated().to_vec());
        let back = Dock::from_value(serde_json::to_value(&workspace).unwrap());

        assert_eq!(back.workspace(), &workspace, "a layout saved with the old split opens unchanged");
    }

    #[test]
    fn the_bake_dock_round_trips_with_the_baking_log_under_both_settings_columns() {
        let dock = Dock::for_baking();
        assert!(validate(dock.workspace()).is_ok());
        assert_eq!(
            panels_of(dock.workspace()),
            [Panel::Tools, Panel::TextureSetList, Panel::MeshMapBakers, Panel::CommonSettings, Panel::MeshMapSettings, Panel::BakingLog, Panel::Viewport]
        );
        assert!(dock.is_visible(Panel::CommonSettings) && !dock.is_visible(Panel::MeshMapSettings));

        let back: Dock = serde_json::from_str(&serde_json::to_string(&dock).unwrap()).unwrap();

        assert_eq!(back, dock);
    }

    #[test]
    fn unreadable_layouts_become_the_default() {
        for text in [
            // A layout in another shape.
            r#"{"main":{"tabs":{"tabs":["Viewport"]}},"windows":[]}"#,
            // Not a layout.
            r#"[1,2]"#,
            r#""dock""#,
            // A shared workspace with a panel this build does not know.
            r#"{"version":2,"layout":{"root":{"Tabs":{"panels":["Bogus"],"active":0}},"floating":[]}}"#,
            // A shared workspace from a newer format.
            r#"{"version":99,"layout":{"root":{"Tabs":{"panels":["Viewport"],"active":0}},"floating":[]}}"#,
            // A viewport that floats.
            r#"{"version":2,"layout":{"root":{"Tabs":{"panels":["Assets"],"active":0}},"floating":[{"panels":["Viewport"],"active":0,"rect":[0,0,200,200]}]}}"#,
        ] {
            let dock: Dock = serde_json::from_str(text).unwrap();
            assert_eq!(dock, Dock::default(), "{text}");
        }
    }

    #[test]
    fn a_layout_saved_before_the_export_panel_still_loads() {
        let mut saved = serde_json::to_value(saved_before_the_columns(&default_workspace())).unwrap();
        let hidden = saved["hidden"].as_array_mut().unwrap();
        hidden.retain(|entry| entry[0] != "Export");
        assert!(!saved.to_string().contains("\"Export\""));

        let dock = Dock::from_value(saved);
        assert!(!dock.replaced_unreadable(), "the saved layout is kept");
        assert!(dock.workspace().layout().opens_in_flyout(&Panel::Export), "Export joins it, in the icon column");
    }

    #[test]
    fn a_layout_saved_before_the_icon_and_tool_columns_gets_them() {
        // The user had floated the log; the other rail panels were closed
        let mut painting = Dock { workspace: saved_before_the_columns(&default_workspace()), raise: None, replaced_unreadable: false };
        painting.focus(Panel::Log);
        assert!(painting.workspace().layout().floating.iter().any(|window| window.contains(&Panel::Log)));
        let saved = serde_json::to_value(painting.workspace()).unwrap();
        assert!(!saved.to_string().contains("\"Tools\""), "the old layout has no shelf");

        let dock = Dock::from_value(saved);
        let layout = dock.workspace().layout();
        assert!(!dock.replaced_unreadable(), "the saved layout is kept");
        for panel in [Panel::Export, Panel::Display, Panel::Shader, Panel::History] {
            assert_eq!(dock_edge(layout, &panel), Some(DockEdge::End), "the closed {panel:?} moves to the end column");
            assert!(layout.opens_in_flyout(&panel), "{panel:?} opens in its flyout");
        }
        assert!(layout.floating.iter().any(|window| window.contains(&Panel::Log)), "the floated log stays where it was");
        assert_eq!(dock_edge(layout, &Panel::Tools), Some(DockEdge::Start), "the shelf gets the start column");
        assert!(dock.is_visible(Panel::Layers), "the saved panels stay");

        let baking = saved_before_the_columns(Dock::for_baking().workspace());
        let dock = Dock::from_value(serde_json::to_value(&baking).unwrap());
        let layout = dock.workspace().layout();
        assert!(!dock.replaced_unreadable(), "the saved bake layout is kept");
        assert_eq!(dock_edge(layout, &Panel::Tools), Some(DockEdge::Start), "the bake layout gets the start column");
        assert!(layout.dock_path(DockEdge::End).is_none(), "the bake layout gets no icon column");
        assert!(dock.is_visible(Panel::MeshMapBakers), "the bake panels stay");
    }

    #[test]
    fn the_viewport_stays_put() {
        let mut dock = Dock::default();
        dock.close(Panel::Viewport);
        assert!(dock.is_open(Panel::Viewport));
        let before = dock.clone();
        dock.apply(Action::float(Panel::Viewport, Rect::from_min_size(egui::Pos2::ZERO, vec2(300.0, 300.0))));
        dock.apply(Action::move_beside(Panel::Layers, Panel::Viewport, DockPlacement::tab(None)));
        assert_eq!(dock, before);
    }

    #[test]
    fn closed_panels_come_back_where_they_were() {
        let mut dock = Dock::default();
        let before = dock.clone();
        for p in [Panel::Properties, Panel::Layers, Panel::Assets] {
            dock.close(p);
            assert!(!dock.is_open(p));
            // The places persist with the layout.
            dock = serde_json::from_str(&serde_json::to_string(&dock).unwrap()).unwrap();
            dock.focus(p);
            assert!(dock.is_visible(p), "{p:?}");
            assert_eq!(dock, before, "{p:?} came back elsewhere");
        }
    }

    #[test]
    fn closed_panels_without_a_place_open_floating() {
        let mut dock = Dock::default();
        dock.focus(Panel::Renderer);
        assert!(dock.is_visible(Panel::Renderer));
        assert_eq!(dock.workspace().layout().floating.len(), 1);
        assert!(dock.workspace().layout().floating[0].contains(&Panel::Renderer));
        // Hiding and showing the views one by one.
        dock.toggle(Panel::Renderer);
        assert!(!dock.is_open(Panel::Renderer));
        dock.toggle(Panel::TextureSetSettings);
        assert!(dock.is_visible(Panel::TextureSetSettings) && !dock.is_visible(Panel::Layers));
    }
}
