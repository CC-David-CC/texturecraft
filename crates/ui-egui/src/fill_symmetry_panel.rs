//! A fill's Symmetry section: mirrored or radial copies of its 3D projection

use std::ops::RangeInclusive;

use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, FieldLayout, GlyphLabel, LabelKind, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::display::{Picture, Text};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::pickers::Select;
use craft::ui::primitives::Revision;
use craft::ui::runtime::env::UnitKind;
use craft::ui::sections::{GateLook, JumpTabs, Section};
use craft::ui::style::DataChannel;
use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{FillSymmetry, Projection, Sampling, SymmetryKind};

use crate::TextureCraftApp;
use crate::fill_panel::run_projection;
use crate::fill_pictures::ring_picture;
use crate::filter_rows::{SliderNumber, slider_ranged, whole_slider_typed};
use crate::i18n::{n_, tr};

/// What the Axis position track spans, in mesh radii from the mesh's centre
const POSITION_RANGE: RangeInclusive<f32> = -FillSymmetry::REACH..=FillSymmetry::REACH;

/// What the Count track spans; a typed count reaches the engine's fewest and most copies, as the symmetry popup's Count does
const COUNT_TRACK: RangeInclusive<f32> = *FillSymmetry::COUNTS.start() as f32..=16.0;

/// What a typed Count may be: the engine's fewest and most copies
const COUNT_TYPED: RangeInclusive<f32> = *FillSymmetry::COUNTS.start() as f32..=*FillSymmetry::COUNTS.end() as f32;

/// The axes' names, X, Y and Z, as the Axis choice and the Axis position rows read them
pub(crate) const AXIS_NAMES: [&str; 3] = ["X", "Y", "Z"];

/// The axes' data colours: X red, Y green, Z blue, as the viewport's gizmos draw them
pub(crate) const AXIS_HUES: [DataChannel; 3] = [DataChannel::Red, DataChannel::Green, DataChannel::Blue];

/// The Symmetry section under the Fill section: its switch on the caption, then Type, Axis, the radial copies beside their picture, Flip copy and Axis position
pub(crate) fn symmetry_section(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    projection: &Projection,
    sampling: Sampling,
    base: &Value,
    jumped: Option<&'static str>,
) {
    let symmetry = sampling.symmetry;
    // The title is the key of the page's Symmetry tab
    let key = tr("Symmetry");

    if !projection.takes_symmetry() {
        let reason = match projection {
            Projection::UvTile => tr("Not available with Fill (Match per UV Tile)"),
            _ => tr("Not available with UV projection"),
        };

        JumpTabs::section(ui, &key, jumped.as_ref(), None, |ui| {
            Section::fixed(key)
                .controls(move |ui, _| {
                    Text::new(reason).show(ui);
                })
                .show(ui, |_, _| ());
        });
        return;
    }

    let kinds: Vec<Entry<SymmetryKind>> = SymmetryKind::ALL.iter().map(|&kind| Entry::new(kind, tr(kind_label(kind)))).collect();
    let axes: Vec<Entry<usize>> = AXIS_NAMES.iter().zip(AXIS_HUES).enumerate().map(|(axis, (&name, hue))| Entry::new(axis, name).hue(hue)).collect();

    // The rows ask for their edits; they run once the section has shown, from the body's last run of the pass
    let shown = JumpTabs::section(ui, &key, jumped.as_ref(), None, |ui| {
        Section::new(key).gate(Bind::given(symmetry.on)).gate_look(GateLook::Switch).show(ui, |ui, _| {
            let mut edits: Vec<Value> = Vec::new();
            if !symmetry.on {
                return edits;
            }

            Field::new(tr("Type")).show(ui, |ui, _| {
                let picked = Select::new(tr("Type"), Bind::given(symmetry.kind), &kinds).show(ui);
                if let Some(kind) = picked.events.committed() {
                    edits.push(json!({"symmetryType": kind.id()}));
                }
            });

            let axis = symmetry.axis_index();
            Field::new(tr("Axis")).show(ui, |ui, _| {
                let picked = Segmented::new(tr("Axis"), Bind::given(axis), &axes).show(ui);
                if let Some(picked) = picked.events.committed() {
                    edits.push(json!({"symmetryAxis": picked}));
                }
            });

            if symmetry.kind == SymmetryKind::Radial {
                edits.extend(radial_rows(ui, &symmetry));
            }

            let mut flip = symmetry.flip;
            Field::new(tr("Flip copy")).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    for (side, letter) in ["U", "V"].into_iter().enumerate() {
                        let toggled = Switch::new(Bind::given(symmetry.flip[side])).label(letter).id_salt(letter).show(ui);
                        if let Some(&on) = toggled.events.committed() {
                            flip[side] = on;
                        }
                    }
                });
            });
            if flip != symmetry.flip {
                edits.push(json!({"flipCopy": flip}));
            }

            // Mirror position moves along its normal and radial position moves across its axis
            let moving: Vec<usize> = match symmetry.kind {
                SymmetryKind::Mirror => vec![axis],
                SymmetryKind::Radial => (0..AXIS_NAMES.len()).filter(|other| *other != axis).collect(),
            };
            // One row holds a lettered slider per moving axis, each in the axis's colour
            Field::new(tr("Axis position")).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    for moved in moving.iter().copied() {
                        let name = AXIS_NAMES[moved];
                        let tag = SideLabel::new().kind(LabelKind::Glyph(GlyphLabel::text(name))).layout(FieldLayout::Inside).hue(AXIS_HUES[moved]);
                        let field = Field::new(format!("{} {name}", tr("Axis position"))).side(tag);
                        if let Some((value, merge)) =
                            slider_ranged(ui, field, symmetry.position[moved], POSITION_RANGE, 2, SliderFill::From(0.0), SliderNumber::default())
                        {
                            let mut position = symmetry.position;
                            position[moved] = value;
                            edits.push(json!({"axisPosition": position, "merge": merge}));
                        }
                    }
                });
            });
            edits
        })
    });

    if let Some(shown) = shown {
        if let Some(&on) = shown.output.gate.committed() {
            run_projection(app, base, json!({"symmetry": on}));
        }
        for fields in shown.inner.unwrap_or_default() {
            run_projection(app, base, fields);
        }
    }
}

/// Count and Angle span beside the ring of copies, seen along the axis: each edit's fields for `layer.fill.projection`
fn radial_rows(ui: &mut Ui, symmetry: &FillSymmetry) -> Vec<Value> {
    let axis = AXIS_HUES.get(symmetry.axis_index()).copied().unwrap_or(DataChannel::Red);
    let shown = *symmetry;
    let revision = Revision::of(&(symmetry.copies(), symmetry.span.to_bits(), symmetry.axis_index()));

    let mut edits = Vec::new();
    Row::new().show(ui, |ui, _| {
        Picture::painter(tr("Radial copies"), ThumbAspect::SQUARE, move |cx, rect| ring_picture(cx, rect, &shown, axis)).revision(revision).show(ui);
        Stack::new().show(ui, |ui, _| {
            // The count is whole: its slider steps by one copy, so a drag that stays on the stored count is no edit
            if let Some((count, merge)) = whole_slider_typed(ui, tr("Count"), symmetry.copies() as f32, COUNT_TRACK, COUNT_TYPED) {
                edits.push(json!({"symmetryCount": count.round() as u32, "merge": merge}));
            }
            if let Some((span, merge)) =
                slider_ranged(ui, Field::new(tr("Angle span")), symmetry.span, FillSymmetry::SPANS, 0, SliderFill::Start, SliderNumber::unit(UnitKind::Degrees))
            {
                edits.push(json!({"angleSpan": span, "merge": merge}));
            }
        });
    });
    edits
}

/// The Type dropdown's name for `kind`
fn kind_label(kind: SymmetryKind) -> &'static str {
    match kind {
        SymmetryKind::Mirror => n_("Mirror symmetry"),
        SymmetryKind::Radial => n_("Radial symmetry"),
    }
}
