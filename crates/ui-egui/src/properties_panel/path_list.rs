//! A path effect's paths: a row per path that picks it for editing, and a button on the row that removes it

use craft::behavior::{IconId, Selection, keyed};
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::list::{List, ListRow, RowEvent, TrailingFace, TrailingPart};
use craft::ui::primitives::IconSpec;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::LayerId;

use crate::TextureCraftApp;
use crate::i18n::tr;

/// The row's remove button
const REMOVE: TrailingPart = TrailingPart::new(0);

/// What a row's pick asks of the path tool
enum PathPick {
    /// Edit the path at this index
    Edit(usize),
    /// Stop editing
    Stop,
}

/// The paths of effect `effect`, `count` of them, keyed by their index in the effect: the selected row is the path
/// being edited. Picking another row edits it; picking the edited row again stops. The arrow keys move the lead only.
pub(super) fn path_list(app: &mut TextureCraftApp, ui: &mut Ui, effect: LayerId, count: usize) {
    let _ = Text::new(tr(
        "Paths stay editable: pick one to move its points or change its brush and material, and the sublayer repaints at once. Add paths with the Path tool.",
    ))
    .shade(Shade::Muted)
    .show(ui);

    let editing = app.session.tool.path.editing.and_then(|(owner, index)| (owner == effect).then_some(index));
    let paths: Vec<usize> = (0..count).collect();
    let source = keyed(&paths, |index: &usize| *index);
    let selection = Selection::new(editing.into_iter().collect(), editing, editing);
    let remove_face = TrailingFace::Icon(IconSpec::svg(IconId::new("trash")));
    let out = List::<usize>::new(tr("Paths"))
        .select(SelectMode::Single)
        .arrows_select(false)
        .selection(Bind::given(selection))
        .sizing(Sizing::FillWidth)
        .natural_height(true)
        .show_items(ui, &source, &mut |index, _| {
            let name = format!("{} {}", tr("Path"), index + 1);
            ListRow::new(name.clone()).tooltip(tr("Edit")).trailing_part(REMOVE, remove_face.clone(), format!("{} ({name})", tr("Remove")))
        });

    let mut pick = None;
    let mut removed = None;
    for event in &out.events {
        match event {
            // Only a click or an activation picks a path, as production's rows did
            CollectionEvent::Picked { key, .. } if editing == Some(*key) => pick = Some(PathPick::Stop),
            CollectionEvent::Picked { key, .. } => pick = Some(PathPick::Edit(*key)),
            CollectionEvent::Item(index, RowEvent::Trailing { part, .. }) if *part == REMOVE => removed = Some(*index),
            _ => {}
        }
    }

    match pick {
        Some(PathPick::Edit(index)) => {
            app.run("path.edit", json!({"effect": effect.0, "index": index}));
        }
        Some(PathPick::Stop) if editing.is_some() => {
            app.run("tool.path", json!({"clear": true}));
        }
        _ => {}
    }
    if let Some(index) = removed {
        app.run("path.remove", json!({"effect": effect.0, "index": index}));
    }
}
