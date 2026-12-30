//! Properties of a folder: CONTENTS, the Scale and Rotation laid on every fill inside on top of their own (the round reset drops them and puts back the seeds Randomize seeds changed), and Randomize seeds

use std::cell::Cell;

use craft::behavior::IconId;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{Field, FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Label, UnitKind};
use craft::ui::sections::Section;
use craft::ui::value_drag::{AngleDial, SliderFill, SliderScale};
use serde_json::json;
use texturecraft_engine::core::{ContentsOffset, LayerId};
use texturecraft_engine::folder_cmds::{contents_changed, has_contents};

use crate::TextureCraftApp;
use crate::color_selection_editor::merged_edits;
use crate::i18n::{tr, trf};

/// Halvings and doublings of the Scale track on each side of x1: it spans x1/4 to x4
const SCALE_DOUBLINGS: f64 = 2.0;

/// The properties of folder `folder`; every change goes through the `folder.*` commands
pub(crate) fn folder_properties(app: &mut TextureCraftApp, ui: &mut egui::Ui, folder: LayerId) {
    let project = &app.session.doc.project;
    if !has_contents(project, folder) {
        Notice::new(Tone::Neutral, tr("No properties found")).layout(NoticeLayout::Centred).show(ui);
        return;
    }

    let offset = project.contents_offset(folder);
    let changed = contents_changed(project, folder);
    let reset = Cell::new(false);
    let (low, high) = ContentsOffset::SCALE_RANGE;
    let (turn_start, turn_end) = ContentsOffset::ROTATION_RANGE;

    Section::new(tr("Contents"))
        .id_salt(("folder_properties", folder.0))
        .controls(|ui, _| {
            // PLAN: assumed catalog icon id "undo"
            if IconButton::new(IconId::new("undo")).label(tr("Contents: Reset to defaults")).enabled(changed).show(ui).clicks > 0 {
                reset.set(true);
            }
        })
        .show(ui, |ui, _| {
            // The track spans SCALE_DOUBLINGS halvings and doublings about x1; typing reaches the whole range
            let track = SCALE_DOUBLINGS.exp2().recip()..=SCALE_DOUBLINGS.exp2();
            let out = SliderField::new(tr("Scale"), Bind::given(f64::from(offset.scale)), track)
                .scale(SliderScale::Log)
                .typed_range(f64::from(low)..=f64::from(high))
                .unit_kind(UnitKind::Times)
                .show(ui);
            for (scale, merge) in merged_edits(ui.ctx(), &out.edit.events) {
                app.run("folder.contents.set", json!({"layer": folder.0, "scale": scale, "merge": merge}));
            }

            // PLAN: `filter_rows::angle_row` spans one turn from 0 and so cannot hold a negative rotation: this row is its shape over `ROTATION_RANGE`
            let range = f64::from(turn_start)..=f64::from(turn_end);
            let rotation = tr("Rotation");
            let dial_name = trf("{name} dial", &[("name", &rotation)]);
            let mut turned = Vec::new();
            let mut slid = Vec::new();
            Field::new(rotation)
                .trailing(|ui, _| {
                    let dial = AngleDial::new(Bind::given(f64::from(offset.rotation))).range(range.clone()).label(dial_name.clone()).show(ui);
                    turned = merged_edits(ui.ctx(), &dial.events);
                })
                .show(ui, |ui, _| {
                    // The enclosing field shows the label and names the slider by it. The rotation adds to each fill's
                    // own, so it reads as a signed whole-degree turn ("+30°") from a mark at zero
                    let out = SliderField::new(Label::Empty, Bind::given(f64::from(offset.rotation)), range.clone())
                        .layout(SliderFieldLayout::Inline)
                        .fill(SliderFill::From(0.0))
                        .unit_kind(UnitKind::Degrees)
                        .field_decimals(FieldDecimals::Fixed(0))
                        .explicit_plus()
                        .show(ui);
                    slid = merged_edits(ui.ctx(), &out.edit.events);
                });
            for (rotation, merge) in turned.into_iter().chain(slid) {
                app.run("folder.contents.set", json!({"layer": folder.0, "rotation": rotation, "merge": merge}));
            }

            // PLAN: assumed catalog icon id "dice_five" (ct.C16 `Icon::random`)
            if Button::new(tr("Randomize seeds")).icon(IconSpec::svg(IconId::new("dice_five"))).show(ui).clicks > 0 {
                app.run("folder.randomizeSeeds", json!({"layer": folder.0}));
            }
        });

    if reset.get() {
        app.run("folder.contents.reset", json!({"layer": folder.0}));
    }
}
