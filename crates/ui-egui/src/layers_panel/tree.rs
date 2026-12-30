//! The Layers panel's model: a plain copy of the active texture set's layers, the selection and the
//! panel's view state, which the framework panel reads through `LayerTree`. The rules that number
//! a layer's effect rows and map its colour tag live here, beside the data they read.

use std::collections::BTreeMap;

use craft::behavior::IconId;
use craft::keymap::Mods;
use craft::layers::ui::tree::{
    LayerInfo, LayerKind as RowKind, LayerPart, LayerProperties, LayerRowKey, LayerSelection, LayerTree, MaskInfo, SubRow, SubRowGroup, SubRows,
};
use craft::theme::LabelColor;
use craft::ui::contract::{Entry, PlainData, ReorderMove};
use texturecraft_engine::core::project::MAX_DEPTH;
use texturecraft_engine::core::{Channel, Effect, Layer, LayerId, LayerKind, Project};
use texturecraft_engine::{Session, StackTarget, ViewMode};

use crate::i18n::{tr, trf};

/// The row key of a layer: the engine's id, made plain data for the framework's tracked model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, PlainData)]
pub(crate) struct LayerKey(#[plain_data(assume = "a u64 newtype with no interior mutability")] pub(crate) LayerId);

/// The label colours of the eight colour tags, tag 0 first: the eye cell's fill and the Label
/// Color menu's choices.
pub(crate) static TAG_LABELS: [LabelColor; 8] = [
    LabelColor::Red,
    LabelColor::Orange,
    LabelColor::Yellow,
    LabelColor::Green,
    LabelColor::Seafoam,
    LabelColor::Blue,
    LabelColor::Violet,
    LabelColor::Magenta,
];

/// The label colour of colour tag `tag`; `None` for no tag or one past the eight.
pub(crate) fn label_of(tag: Option<u8>) -> Option<LabelColor> {
    tag.and_then(|tag| TAG_LABELS.get(usize::from(tag)).copied())
}

/// The colour tag of label colour `color`; `None` for a colour no tag shows.
pub(crate) fn tag_of(color: LabelColor) -> Option<usize> {
    TAG_LABELS.iter().position(|label| *label == color)
}

/// The open effect stack after a click on the thumbnail whose stack is `stack` (`None`: it has no
/// effects): the open one closes, another opens.
pub(crate) fn toggle_stack(open: Option<(u64, bool)>, stack: Option<(u64, bool)>) -> Option<(u64, bool)> {
    stack.filter(|stack| Some(*stack) != open)
}

/// The open effect stack (`(layer, true)` for a layer's mask effects) for the session's selection:
/// it opens to the selected effect's stack, closes when the selection moves elsewhere, and closes
/// when its layer is gone.
pub(crate) fn follow_selection(session: &Session, open: Option<(u64, bool)>) -> Option<(u64, bool)> {
    let open = open.filter(|(layer, _)| session.doc.project.layers.contains_key(&LayerId(*layer)));
    let selected = session.selected_layer().map(|layer| (layer.0, !super::content_target(session)));

    // A removed layer's effect stays the target until something else is picked: it opens nothing
    let effect_selected = match session.target {
        StackTarget::Effect(effect) => session.doc.project.effect(effect).is_some_and(|(owner, _)| Some(owner) == session.selected_layer()),
        _ => false,
    };
    if effect_selected {
        selected
    } else if open != selected {
        None
    } else {
        open
    }
}

/// One effect row: what the row shows and the effect it stands for.
#[derive(Clone, Debug, PartialEq, PlainData)]
pub(crate) struct EffectRow {
    /// The effect's id.
    pub(crate) id: u64,
    name: String,
    visible: bool,
}

impl EffectRow {
    fn of(effect: &Effect) -> EffectRow {
        EffectRow { id: effect.id.0, name: effect.name.clone(), visible: effect.visible }
    }

    fn sub_row(&self, icon: &'static str) -> SubRow {
        let mut row = SubRow::new(self.name.clone());
        row.on = self.visible;
        row.icon = Some(IconId::new(icon));
        row.picture = true;
        row.renamable = true;
        row.removable = true;
        row
    }
}

/// One layer of the model.
#[derive(Clone, Debug, PartialEq, PlainData)]
struct LayerRow {
    parent: Option<LayerKey>,
    /// Top first; empty past the deepest folder level a project holds.
    children: Vec<LayerKey>,
    /// `Some(collapsed)` for a folder.
    folder: Option<bool>,
    info: LayerInfo,
    /// The content effects, top first.
    effects: Vec<EffectRow>,
    /// The effects of the mask the layer draws with (its source's for an instance without its own), top first.
    mask_effects: Vec<EffectRow>,
}

/// A plain copy of what the Layers panel shows, built from the session each pass and written into
/// the panel's tracked model only when it differs.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
pub(crate) struct LayersModel {
    /// The active set's top-level layers, top first.
    top: Vec<LayerKey>,
    rows: BTreeMap<LayerKey, LayerRow>,
    selection: LayerSelection<LayerKey>,
    stack: Option<(u64, bool)>,
    /// The channel the panel shows: its rows' pictures and blend cells follow it.
    #[plain_data(assume = "Channel is a fieldless enum")]
    channel: Option<Channel>,
}

impl LayersModel {
    /// The model of `session`'s active texture set, with the open effect stack `stack` and the
    /// panel's channel.
    pub(crate) fn of(session: &Session, stack: Option<(u64, bool)>, channel: Channel) -> LayersModel {
        let project = &session.doc.project;
        let mut model = LayersModel { stack, channel: Some(channel), ..LayersModel::default() };
        if let Some(set) = project.texture_sets.get(session.ts()) {
            model.top = set.stack.iter().rev().map(|id| LayerKey(*id)).collect();
            for id in set.stack.iter().rev() {
                model.add(session, *id, None, 0, false);
            }
        }
        model.selection = selection(session);
        model
    }

    fn add(&mut self, session: &Session, id: LayerId, parent: Option<LayerKey>, depth: usize, hidden_above: bool) {
        let project = &session.doc.project;
        let Some(layer) = project.layers.get(&id) else { return };
        let hidden = hidden_above || !layer.visible;
        let (folder, children) = match &layer.kind {
            LayerKind::Group { children, collapsed, .. } => {
                let shown = if depth < MAX_DEPTH { children.iter().rev().map(|child| LayerKey(*child)).collect() } else { Vec::new() };
                (Some(*collapsed), shown)
            }
            _ => (None, Vec::new()),
        };
        let effects = effect_rows(project, id, SubRowGroup::Effects).map(EffectRow::of).collect::<Vec<_>>();
        let mask_effects = effect_rows(project, id, SubRowGroup::MaskEffects).map(EffectRow::of).collect::<Vec<_>>();
        let info = layer_info(session, layer, hidden, &effects, &mask_effects);
        self.rows.insert(LayerKey(id), LayerRow { parent, children: children.clone(), folder, info, effects, mask_effects });
        for child in children {
            self.add(session, child.0, Some(LayerKey(id)), depth + 1, hidden);
        }
    }

    /// The effect rows of `group` of `layer`, top first; empty for a group the layer has none of.
    fn stack(&self, layer: &LayerKey, group: SubRowGroup) -> &[EffectRow] {
        match (self.rows.get(layer), group) {
            (Some(row), SubRowGroup::Effects) => &row.effects,
            (Some(row), SubRowGroup::MaskEffects) => &row.mask_effects,
            _ => &[],
        }
    }

    /// The id of the effect the `index`-th row (top first) of `group` of `layer` stands for.
    pub(crate) fn effect_at(&self, layer: &LayerKey, group: SubRowGroup, index: usize) -> Option<u64> {
        self.stack(layer, group).get(index).map(|row| row.id)
    }

    /// The number of effect rows of `group` of `layer`.
    pub(crate) fn stack_len(&self, layer: &LayerKey, group: SubRowGroup) -> usize {
        self.stack(layer, group).len()
    }

    /// The effect a sub-row key stands for; `None` for a layer row, a header or a mask.
    pub(crate) fn effect_of(&self, row: &LayerRowKey<LayerKey>) -> Option<u64> {
        match row {
            LayerRowKey::Effects(layer, Some(index)) => self.effect_at(layer, SubRowGroup::Effects, *index),
            LayerRowKey::MaskEffects(layer, Some(index)) => self.effect_at(layer, SubRowGroup::MaskEffects, *index),
            _ => None,
        }
    }

    /// The effect, with its layer and group, a sub-row key stands for now: what a menu or a rename
    /// keeps instead of the row index, which moves when the stack changes.
    pub(crate) fn effect_target(&self, row: &LayerRowKey<LayerKey>) -> Option<(LayerKey, SubRowGroup, u64)> {
        let (layer, group) = match row {
            LayerRowKey::Effects(layer, Some(_)) => (*layer, SubRowGroup::Effects),
            LayerRowKey::MaskEffects(layer, Some(_)) => (*layer, SubRowGroup::MaskEffects),
            _ => return None,
        };
        self.effect_of(row).map(|effect| (layer, group, effect))
    }

    /// The row key of `effect` in `group` of `layer` as the stack is now; `None` once it is gone.
    pub(crate) fn effect_row(&self, layer: &LayerKey, group: SubRowGroup, effect: u64) -> Option<LayerRowKey<LayerKey>> {
        let index = self.stack(layer, group).iter().position(|row| row.id == effect)?;
        Some(match group {
            SubRowGroup::MaskEffects => LayerRowKey::MaskEffects(*layer, Some(index)),
            _ => LayerRowKey::Effects(*layer, Some(index)),
        })
    }

    /// The stack a click on `part` of `layer` toggles: its content effects or its mask's, `None`
    /// when that part has no effects.
    pub(crate) fn stack_of_part(&self, layer: &LayerKey, part: LayerPart) -> Option<(u64, bool)> {
        let mask = part == LayerPart::LayerMask;
        let group = if mask { SubRowGroup::MaskEffects } else { SubRowGroup::Effects };
        (!self.stack(layer, group).is_empty()).then_some((layer.0.0, mask))
    }

    /// Whether `layer` is a folder.
    pub(crate) fn is_folder(&self, layer: &LayerKey) -> bool {
        self.rows.get(layer).is_some_and(|row| row.folder.is_some())
    }

    /// The folders inside `layer`, at every depth the panel lists.
    pub(crate) fn folders_in(&self, layer: &LayerKey) -> Vec<LayerKey> {
        let mut found = Vec::new();
        let mut pending: Vec<LayerKey> = self.rows.get(layer).map(|row| row.children.clone()).unwrap_or_default();
        while let Some(next) = pending.pop() {
            if let Some(row) = self.rows.get(&next).filter(|row| row.folder.is_some()) {
                found.push(next);
                pending.extend(row.children.iter().copied());
            }
        }
        found
    }

    /// The selected layer.
    pub(crate) fn active(&self) -> Option<LayerKey> {
        self.selection.active
    }
}

/// The mask `layer` draws with, including a mask inherited from its source.
fn mask_of(project: &Project, layer: LayerId) -> Option<&texturecraft_engine::core::Mask> {
    project.layers.get(&project.mask_owner(layer)).and_then(|owner| owner.mask.as_ref())
}

/// The effects of `group` of `layer` in row order: a stack is kept bottom first and listed top
/// first, so row `i` is the stack's effect `len - 1 - i`. Empty for a group with no effects.
pub(crate) fn effect_rows(project: &Project, layer: LayerId, group: SubRowGroup) -> impl Iterator<Item = &Effect> {
    let stack: &[Effect] = match group {
        SubRowGroup::Effects => project.layers.get(&layer).map(|layer| layer.content_effects.as_slice()).unwrap_or_default(),
        SubRowGroup::MaskEffects => mask_of(project, layer).map(|mask| mask.effects.as_slice()).unwrap_or_default(),
        _ => &[],
    };
    stack.iter().rev()
}

fn row_kind(kind: &LayerKind) -> RowKind {
    match kind {
        LayerKind::Paint | LayerKind::Instance { .. } => RowKind::Pixel,
        LayerKind::Fill(_) => RowKind::Fill,
        LayerKind::Group { .. } => RowKind::Group,
    }
}

fn layer_info(session: &Session, layer: &Layer, hidden: bool, effects: &[EffectRow], mask_effects: &[EffectRow]) -> LayerInfo {
    let project = &session.doc.project;
    let mut info = LayerInfo::new(layer.name.clone(), row_kind(&layer.kind));
    info.visible = layer.visible;
    info.dimmed = hidden;
    info.label = label_of(layer.color_tag);
    info.thumb_loads_selection = false;
    info.soloed = session.solo.is_some_and(|solo| solo.layer == layer.id);
    match mask_of(project, layer.id) {
        Some(mask) => {
            let mut shown = MaskInfo::new(LayerPart::LayerMask, mask.enabled, false);
            shown.in_view = session.view == ViewMode::Mask(layer.id);
            info.masks = vec![shown];
        }
        None => info.mask_slot = true,
    }
    if !effects.is_empty() {
        info.stack_thumbs.push((LayerPart::Pixels, SubRowGroup::Effects));
    }
    if !mask_effects.is_empty() {
        info.stack_thumbs.push((LayerPart::LayerMask, SubRowGroup::MaskEffects));
    }
    info.detail = Some(detail(project, layer, effects.len() + mask_effects.len()));
    info
}

/// The second line of a layer row: its kind, then an instance's source and set or its effect count.
fn detail(project: &Project, layer: &Layer, effects: usize) -> String {
    let kind = tr(match &layer.kind {
        LayerKind::Paint => "Paint layer",
        LayerKind::Fill(_) => "Fill layer",
        LayerKind::Group { .. } => "Folder",
        LayerKind::Instance { .. } => "Instance",
    });
    let source = layer.instance_source().map(|source| {
        let set = project.locate(source).and_then(|(set, _, _)| project.texture_sets.get(set)).map(|set| set.name.as_str()).unwrap_or("?");
        project.layers.get(&source).map_or_else(|| tr("missing source").to_string(), |source_layer| format!("{} · {set}", source_layer.name))
    });
    match (source, effects) {
        (Some(source), _) => format!("{kind} · {source}"),
        (None, 0) => kind.to_string(),
        (None, 1) => format!("{kind} · {}", tr("1 effect")),
        (None, count) => format!("{kind} · {}", trf("{count} effects", &[("count", &count)])),
    }
}

/// The selection as the panel shows it: the selected layers, the active one, its target's
/// thumbnail and a selected effect's row.
fn selection(session: &Session) -> LayerSelection<LayerKey> {
    let project = &session.doc.project;
    let active = session.selected_layer();
    let part = if super::content_target(session) { LayerPart::Pixels } else { LayerPart::LayerMask };
    let layers = session.selected_layers().into_iter().map(LayerKey).collect();
    let mut selection = LayerSelection::new(layers, active.map(LayerKey), part);
    if let (StackTarget::Effect(effect), Some(layer)) = (session.target, active) {
        let row = |group| effect_rows(project, layer, group).position(|other| other.id == effect);
        selection.sub_row = match (row(SubRowGroup::Effects), row(SubRowGroup::MaskEffects)) {
            (Some(index), _) => Some(LayerRowKey::Effects(LayerKey(layer), Some(index))),
            (None, Some(index)) => Some(LayerRowKey::MaskEffects(LayerKey(layer), Some(index))),
            (None, None) => None,
        };
    }
    selection
}

impl LayerTree for LayersModel {
    type Id = LayerKey;

    fn children(&self, parent: Option<&LayerKey>) -> Vec<LayerKey> {
        match parent {
            None => self.top.clone(),
            Some(parent) => self.rows.get(parent).map(|row| row.children.clone()).unwrap_or_default(),
        }
    }

    fn parent(&self, id: &LayerKey) -> Option<LayerKey> {
        self.rows.get(id).and_then(|row| row.parent)
    }

    fn is_open(&self, id: &LayerKey) -> bool {
        self.rows.get(id).and_then(|row| row.folder).is_some_and(|collapsed| !collapsed)
    }

    fn sub_rows_open(&self, id: &LayerKey, group: SubRowGroup) -> bool {
        let mask = match group {
            SubRowGroup::Effects => false,
            SubRowGroup::MaskEffects => true,
            _ => return false,
        };
        self.stack == Some((id.0.0, mask))
    }

    fn info(&self, id: &LayerKey) -> LayerInfo {
        self.rows.get(id).map_or_else(|| LayerInfo::new(String::new(), RowKind::Pixel), |row| row.info.clone())
    }

    fn selection(&self) -> LayerSelection<LayerKey> {
        self.selection.clone()
    }

    fn sub_rows(&self, id: &LayerKey, group: SubRowGroup) -> Option<SubRows> {
        let icon = match group {
            SubRowGroup::Effects => "sphere",
            SubRowGroup::MaskEffects => "wand",
            _ => return None,
        };
        let stack = self.stack(id, group);
        if stack.is_empty() {
            return None;
        }
        let mut rows = SubRows::headless(stack.iter().map(|effect| effect.sub_row(icon)).collect());
        rows.reorderable = true;
        Some(rows)
    }

    fn properties(&self) -> Option<LayerProperties> {
        // The panel's own blend rows are off: each row carries its blend pair
        None
    }

    fn blend_modes(&self, _group: bool, _current: &str) -> Vec<Entry<String>> {
        Vec::new()
    }

    fn accepts_drop(&self, mv: &ReorderMove<LayerRowKey<LayerKey>>, _mods: Mods) -> bool {
        // The panel asks only for moves into another place: layers go anywhere, while an effect
        // stays in its own layer's stack (a drop of effect rows here would be a transfer)
        mv.keys.iter().all(|key| matches!(key, LayerRowKey::Layer(_)))
    }

    fn accepts_mask_drop(&self, _from: &LayerKey, _part: LayerPart, _to: &LayerKey) -> bool {
        // A mask stays with its layer: no mask drag moves it to another one
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use texturecraft_engine::execute;
    use texturecraft_engine::geom::primitives;

    #[test]
    fn the_open_stack_follows_the_selection_and_closes_when_its_layer_goes() {
        let mut session = Session::new_project("thumb", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let layer = session.selected_layer().unwrap();
        let effect = execute(&mut session, "effect.add.filter", &json!({"layer": layer.0, "target": "content", "filter": "invert"})).unwrap()["effect"]
            .as_u64()
            .unwrap();
        execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": effect})).unwrap();

        let open = follow_selection(&session, None);
        assert_eq!(open, Some((layer.0, false)), "selecting an effect opens its stack");

        execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": "content"})).unwrap();
        let open = follow_selection(&session, open);
        assert_eq!(open, Some((layer.0, false)), "the layer's content keeps its stack open");

        let other = execute(&mut session, "layer.add.paint", &json!({})).unwrap()["layer"].as_u64().unwrap();
        assert_ne!(session.selected_layer(), Some(layer), "the new layer takes the selection");
        assert_eq!(follow_selection(&session, open), None, "the selection moved to another layer");

        execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": effect})).unwrap();
        let open = follow_selection(&session, None);
        execute(&mut session, "layer.remove", &json!({"layer": layer.0})).unwrap();
        assert!(session.doc.project.layers.contains_key(&LayerId(other)));
        assert_eq!(follow_selection(&session, open), None, "the deleted layer leaves no open stack");
    }
}
