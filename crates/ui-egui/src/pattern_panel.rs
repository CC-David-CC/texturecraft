//! A pattern's properties under its fill source slot: the Tile Generator's parameters and image inputs

use std::ops::RangeInclusive;

use craft::behavior::EditEvents;
use craft::behavior::IconId;
use craft::theme::TypeRole;
use craft::ui::buttons::Button;
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::sections::DropAction;
use craft::ui::sections::Section;
use craft::ui::value_drag::AngleDial;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{Procedural, TileBlending, TileGenerator, TileInputDistribution, TileShape, TileSizeMode, TileSymmetry};

use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::i18n::{tr, trf};
use crate::material_sheet::gray_ramp;
use crate::pattern_target::PatternTarget;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker_item::ResourcePickerItem;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::tile_edits::TileEdits;
use crate::tile_picture::TilePicture;

// PLAN: assumed `shelf::{AssetZone, slot_takes}` (as.A14, assets-w7) and
// `resource_picker::show(ui, label, Bind<Option<K>>, &[PickerTab<K>], &thumbs, |picker| ..) -> Option<PickerOutput<K>>` with `picked`, `cleared`,
// `create` (as.A15, assets-w8); neither is in this tree yet.
// PLAN: assumed `material_sheet::gray_ramp(ui, &str, f32, RangeInclusive<f32>) -> Option<(f32, bool)>` (pt.T13 as ruled in decision 12, tools-w7): the
// bool is the merge flag of `edit_merge::merged`.
// PLAN: assumed `Section::nested(bool)`, the nested look of decision 20 (controls-w5): the sub-sections sit inset under Parameters.

/// A Tile Generator under a slot whose rows already show its scale, contrast, seed and resolution: its own parameters and image inputs
pub(crate) fn tile_generator_sections(app: &mut TextureCraftApp, ui: &mut Ui, target: &PatternTarget, pattern: &Procedural, tile: &TileGenerator) {
    let id = |name: &str| format!("pattern_{name}_{}", target.salt);
    Section::new(tr("Parameters")).id_salt(id("parameters")).show(ui, |ui, _| {
        tile_parameters(app, ui, target, pattern, tile);
        restore_row(app, ui, target, pattern);
    });
    Section::new(tr("Image inputs")).initially_open(false).id_salt(id("inputs")).show(ui, |ui, _| image_inputs(app, ui, target, pattern, tile));
}

/// Restore defaults, at the end edge; disabled while the pattern already holds its kind's defaults
fn restore_row(app: &mut TextureCraftApp, ui: &mut Ui, target: &PatternTarget, pattern: &Procedural) {
    // The image inputs stay on Restore defaults, so they are not part of what differs from the defaults
    let at_defaults = Procedural { tile: pattern.tile.clone(), ..Procedural::new(pattern.kind) } == *pattern
        && pattern.tile.as_deref().is_none_or(|tile| {
            *tile == TileGenerator { inputs: tile.inputs.clone(), background_image: tile.background_image.clone(), ..TileGenerator::default() }
        });
    let tip = TooltipSpec::new(tr("Put the parameters and the resolution back to the defaults; the image inputs stay"))
        .disabled_text(tr("The parameters are already the defaults"));
    let clicked = Row::new()
        .fill_width()
        .align(RowAlign::End)
        .show(ui, |ui, _| Button::new(tr("Restore defaults")).enabled(!at_defaults).tooltip(tip.clone()).show(ui).clicks > 0)
        .inner
        .unwrap_or(false);
    if clicked {
        restore_defaults(app, target, pattern);
    }
}

/// Sends `pattern` again (its kind, scale, seed, contrast, balance and invert) with `extra` to its fill
pub(crate) fn send(app: &mut TextureCraftApp, target: &PatternTarget, pattern: &Procedural, extra: Value) {
    let mut params = target.base.clone();
    let fields = json!({
        "procedural": pattern.kind.label(),
        "scale": pattern.scale,
        "seed": pattern.seed,
        "contrast": pattern.contrast,
        "balance": pattern.balance,
        "invert": pattern.invert,
    });
    if let (Some(params), Value::Object(fields), Value::Object(extra)) = (params.as_object_mut(), fields, extra) {
        params.extend(fields);
        params.extend(extra);
    }
    app.run(target.command, params);
}

/// A select of `entries` on `current`, in a row labelled `label`; the entry picked
fn pick_one<T: Clone + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    label: &'static str,
    current: T,
    entries: &[Entry<T>],
    tip: Option<&'static str>,
) -> Option<T> {
    Field::new(label)
        .show(ui, |ui, _| {
            let mut select = Select::new(label, Bind::given(current.clone()), entries);
            if let Some(tip) = tip {
                select = select.tooltip(tip);
            }
            select.show(ui).value().cloned()
        })
        .inner
        .flatten()
}

/// The edit events of `events`, each with its merge flag
fn folded(ctx: &egui::Context, events: &EditEvents<f64>) -> Vec<(f64, bool)> {
    merged(ctx, events.iter().as_slice())
}

/// A slider with its number field in a row labelled `label`, showing `decimals` places; the values it proposes this pass
fn slide(ui: &mut Ui, label: &'static str, value: f64, range: RangeInclusive<f64>, decimals: usize) -> Vec<(f64, bool)> {
    let events = Field::new(label)
        .show(ui, |ui, _| {
            SliderField::new(label, Bind::given(value), range.clone())
                .layout(SliderFieldLayout::Inline)
                .step(10f64.powi(-(decimals as i32)))
                .field_decimals(FieldDecimals::Fixed(decimals))
                .show(ui)
                .edit
                .events
        })
        .inner
        .unwrap_or_default();
    folded(ui.ctx(), &events)
}

/// A switch in a row labelled `label`; the value it was set to
fn switch(ui: &mut Ui, label: &'static str, value: bool) -> Option<bool> {
    Field::new(label).show(ui, |ui, _| Switch::new(Bind::given(value)).label(label).show(ui).value().copied()).inner.flatten()
}

/// Puts the pattern's parameters and resolution back to the defaults of its kind; its image inputs stay
fn restore_defaults(app: &mut TextureCraftApp, target: &PatternTarget, pattern: &Procedural) {
    let defaults = Procedural::new(pattern.kind);
    let mut extra = json!({
        "resolution": format!("{:?}", defaults.resolution.mode),
        "customResolution": defaults.resolution.custom,
        "resolutionFactor": defaults.resolution.factor,
    });

    // The images stay: Restore defaults puts back the parameters, not the inputs
    if let Some(tile) = pattern.tile.as_deref() {
        extra["tileDefaults"] = json!(true);
        extra["tile"] = json!({"inputs": tile.inputs, "backgroundImage": tile.background_image});
    }
    send(app, target, &defaults, extra);
}

/// A slider on a 0–1 style setting `key`
fn slider(ui: &mut Ui, edits: &mut TileEdits, label: &'static str, key: &str, value: f32, range: RangeInclusive<f32>) {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    for (proposed, merge) in slide(ui, label, f64::from(value), range, 2) {
        edits.set(key, json!(proposed as f32), merge);
    }
}

/// A whole-number slider on `key`
fn count(ui: &mut Ui, edits: &mut TileEdits, label: &'static str, key: &str, value: u32, range: RangeInclusive<u32>) {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    for (proposed, merge) in slide(ui, label, f64::from(value), range, 0) {
        edits.set(key, json!(proposed.round() as u32), merge);
    }
}

/// Two sliders for one `[horizontal, vertical]` setting `key`
fn pair(ui: &mut Ui, edits: &mut TileEdits, labels: [&'static str; 2], key: &str, value: [f32; 2], range: RangeInclusive<f32>) {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    let mut shown = value;
    for (axis, label) in labels.into_iter().enumerate() {
        for (proposed, merge) in slide(ui, label, f64::from(value[axis]), range.clone(), 2) {
            shown[axis] = proposed as f32;
            edits.set(key, json!(shown), merge);
        }
    }
}

/// A switch on `key`
fn check(ui: &mut Ui, edits: &mut TileEdits, label: &'static str, key: &str, value: bool) {
    if let Some(on) = switch(ui, label, value) {
        edits.set(key, json!(on), false);
    }
}

/// An angle in degrees on `key`: a slider with a dial beside it
fn angle(ui: &mut Ui, edits: &mut TileEdits, label: &'static str, key: &str, degrees: f32) {
    let mut dial = EditEvents::new();
    let slider = Field::new(label)
        .trailing(|ui, _| dial = AngleDial::new(Bind::given(f64::from(degrees))).label(label).range(0.0..=360.0).show(ui).events)
        .show(ui, |ui, _| {
            SliderField::new(label, Bind::given(f64::from(degrees)), 0.0..=360.0)
                .layout(SliderFieldLayout::Inline)
                .step(1.0)
                .field_decimals(FieldDecimals::Fixed(0))
                .show(ui)
                .edit
                .events
        })
        .inner
        .unwrap_or_default();
    for (proposed, merge) in folded(ui.ctx(), &slider).into_iter().chain(folded(ui.ctx(), &dial)) {
        edits.set(key, json!(proposed as f32), merge);
    }
}

/// A gray from black to white with a button that inverts it
fn gray(ui: &mut Ui, edits: &mut TileEdits, label: &'static str, key: &str, value: f32) {
    if let Some((picked, merge)) = gray_ramp(ui, label, value, 0.0..=1.0) {
        edits.set(key, json!(picked), merge);
    }
}

/// A select of `choices`, sent by their saved names
fn choice<T: Copy + PartialEq + std::fmt::Debug + Send + Sync + 'static>(
    ui: &mut Ui,
    edits: &mut TileEdits,
    label: &'static str,
    key: &str,
    current: T,
    choices: &[T],
    name: fn(T) -> &'static str,
) {
    let entries: Vec<_> = choices.iter().map(|&option| Entry::new(option, tr(name(option)))).collect();
    if let Some(picked) = pick_one(ui, label, current, &entries, None) {
        edits.set(key, json!(format!("{picked:?}")), false);
    }
}

/// The Tile Generator's settings, in the reference app's sections
fn tile_parameters(app: &mut TextureCraftApp, ui: &mut Ui, target: &PatternTarget, pattern: &Procedural, tile: &TileGenerator) {
    let mut edits = TileEdits::default();
    let mut invert = pattern.invert;
    if let Some(on) = switch(ui, tr("Invert"), invert) {
        invert = on;
        edits.merge = Some(false);
    }
    slider(ui, &mut edits, tr("Position"), "position", tile.position, 0.0..=1.0);
    slider(ui, &mut edits, tr("Contrast"), "contrast", tile.contrast, 0.0..=1.0);
    let mut amount = tile.amount;
    for (axis, label) in [tr("X amount"), tr("Y amount")].into_iter().enumerate() {
        let range = f64::from(*TileGenerator::AMOUNT.start())..=f64::from(*TileGenerator::AMOUNT.end());
        for (proposed, merge) in slide(ui, label, f64::from(tile.amount[axis]), range, 0) {
            amount[axis] = proposed.round() as u32;
            edits.set("amount", json!(amount), merge);
        }
    }
    check(ui, &mut edits, tr("Non-square expansion"), "nonSquareExpansion", tile.non_square_expansion);

    let id = |name: &str| format!("tile_{name}_{}", target.salt);
    Section::new(tr("Pattern")).level(1).initially_open(false).id_salt(id("pattern")).show(ui, |ui, _| shape_section(ui, &mut edits, tile));
    Section::new(tr("Size")).level(1).initially_open(false).id_salt(id("size")).show(ui, |ui, _| size_section(ui, &mut edits, tile));
    Section::new(tr("Position")).level(1).initially_open(false).id_salt(id("position")).show(ui, |ui, _| position_section(ui, &mut edits, tile));
    Section::new(tr("Rotation")).level(1).initially_open(false).id_salt(id("rotation")).show(ui, |ui, _| {
        angle(ui, &mut edits, tr("Rotation"), "rotation", tile.rotation);
        slider(ui, &mut edits, tr("Rotation random"), "rotationRandom", tile.rotation_random, 0.0..=1.0);
    });
    Section::new(tr("Color")).level(1).initially_open(false).id_salt(id("color")).show(ui, |ui, _| color_section(ui, &mut edits, tile));

    if let Some(merge) = edits.merge {
        let edited = (invert != pattern.invert).then(|| Procedural { invert, ..pattern.clone() });
        send(app, target, edited.as_ref().unwrap_or(pattern), json!({"tile": Value::Object(edits.settings), "merge": merge}));
    }
}

/// The shape each tile draws and how it is turned and mirrored
fn shape_section(ui: &mut Ui, edits: &mut TileEdits, tile: &TileGenerator) {
    choice(ui, edits, tr("Type"), "shape", tile.shape, &TileShape::ALL, TileShape::label);
    for (index, (label, size)) in [tr("Resolution X"), tr("Resolution Y")].into_iter().zip(tile.shape_resolution).enumerate() {
        let entries: Vec<_> = TileGenerator::SHAPE_RESOLUTIONS.into_iter().map(|option| Entry::new(option, option.to_string())).collect();
        if let Some(picked) = pick_one(ui, label, size, &entries, None) {
            let mut resolution = tile.shape_resolution;
            if let Some(side) = resolution.get_mut(index) {
                *side = picked;
            }
            edits.set("shapeResolution", json!(resolution), false);
        }
    }
    slider(ui, edits, tr("Specific"), "specific", tile.specific, 0.0..=1.0);
    angle(ui, edits, tr("Angle"), "shapeAngle", tile.shape_angle);
    slider(ui, edits, tr("Scale"), "shapeScale", tile.shape_scale, 0.0..=1.0);
    pair(ui, edits, [tr("Size X"), tr("Size Y")], "shapeSize", tile.shape_size, 0.0..=1.0);
    count(ui, edits, tr("Tiling"), "shapeTiling", tile.shape_tiling, TileGenerator::SHAPE_TILING);
    check(ui, edits, tr("Rotation 45°"), "shapeDiagonal", tile.shape_diagonal);
    check(ui, edits, tr("Non-square expansion"), "shapeNonSquareExpansion", tile.shape_non_square_expansion);
    choice(ui, edits, tr("Input distribution"), "inputDistribution", tile.input_distribution, &TileInputDistribution::ALL, TileInputDistribution::label);
    let turns: Vec<_> = (0..4u8).map(|turns| Entry::new(turns, format!("{}°", u32::from(turns) * 90))).collect();
    if let Some(turns) = pick_one(ui, tr("Rotation"), tile.quarter_turns, &turns, None) {
        edits.set("quarterTurns", json!(turns), false);
    }
    slider(ui, edits, tr("Rotation random"), "quarterTurnRandom", tile.quarter_turn_random, 0.0..=1.0);
    check(ui, edits, tr("Quincunx flip"), "quincunxFlip", tile.quincunx_flip);
    slider(ui, edits, tr("Symmetry random"), "symmetryRandom", tile.symmetry_random, 0.0..=1.0);
    choice(ui, edits, tr("Symmetry mode"), "symmetry", tile.symmetry, &TileSymmetry::ALL, TileSymmetry::label);
}

/// How big each shape is: the controls of its size mode, then scale and its randomness
fn size_section(ui: &mut Ui, edits: &mut TileEdits, tile: &TileGenerator) {
    choice(ui, edits, tr("Size mode"), "sizeMode", tile.size_mode, &TileSizeMode::ALL, TileSizeMode::label);
    pair(ui, edits, [tr("Middle size horizontal"), tr("Middle size vertical")], "middleSize", tile.middle_size, 0.0..=1.0);
    match tile.size_mode {
        TileSizeMode::NormalInterstice => {
            // Each axis's gap, then its randomness, as the reference lists them
            let (mut gap, mut random) = (tile.interstice, tile.interstice_random);
            let labels = [(tr("Interstice X"), tr("Interstice X random")), (tr("Interstice Y"), tr("Interstice Y random"))];
            for (axis, (gap_label, random_label)) in labels.into_iter().enumerate() {
                for (value, merge) in slide(ui, gap_label, f64::from(tile.interstice[axis]), 0.0..=1.0, 2) {
                    gap[axis] = value as f32;
                    edits.set("interstice", json!(gap), merge);
                }
                for (value, merge) in slide(ui, random_label, f64::from(tile.interstice_random[axis]), 0.0..=1.0, 2) {
                    random[axis] = value as f32;
                    edits.set("intersticeRandom", json!(random), merge);
                }
            }
        }
        TileSizeMode::NormalSize => pair(ui, edits, [tr("Size X"), tr("Size Y")], "size", tile.size, 0.0..=1.0),

        // The shape is the largest square its cell holds: no size of its own
        TileSizeMode::KeepRatio => {}
        TileSizeMode::Absolute => pair(ui, edits, [tr("Size X"), tr("Size Y")], "sizeAbsolute", tile.size_absolute, 0.0..=1.0),
        TileSizeMode::Pixel => pair(ui, edits, [tr("Size X"), tr("Size Y")], "sizePixel", tile.size_pixel, 0.0..=TileGenerator::MAX_SIZE_PIXELS),
    }
    if matches!(tile.size_mode, TileSizeMode::Absolute | TileSizeMode::Pixel) {
        pair(ui, edits, [tr("Size random X"), tr("Size random Y")], "sizeRandom", tile.size_random, 0.0..=1.0);
    }
    slider(ui, edits, tr("Scale"), "scale", tile.scale, 0.0..=TileGenerator::MAX_SCALE);
    slider(ui, edits, tr("Scale random"), "scaleRandom", tile.scale_random, 0.0..=1.0);
    count(ui, edits, tr("Scale random seed"), "scaleRandomSeed", tile.scale_random_seed, 0..=TileGenerator::MAX_RANDOM_SEED);
}

/// Where each shape sits: the row offset, its randomness and the shift of the whole grid
fn position_section(ui: &mut Ui, edits: &mut TileEdits, tile: &TileGenerator) {
    slider(ui, edits, tr("Offset"), "offset", tile.offset, 0.0..=1.0);
    slider(ui, edits, tr("Offset random"), "offsetRandom", tile.offset_random, 0.0..=1.0);
    count(ui, edits, tr("Offset random seed"), "offsetRandomSeed", tile.offset_random_seed, 0..=TileGenerator::MAX_RANDOM_SEED);
    check(ui, edits, tr("Vertical offset"), "verticalOffset", tile.vertical_offset);
    pair(ui, edits, [tr("Position random X"), tr("Position random Y")], "positionRandom", tile.position_random, 0.0..=1.0);
    pair(ui, edits, [tr("Global offset X"), tr("Global offset Y")], "globalOffset", tile.global_offset, 0.0..=1.0);
}

/// Each shape's brightness, the tiles hidden and how overlapping shapes combine
fn color_section(ui: &mut Ui, edits: &mut TileEdits, tile: &TileGenerator) {
    gray(ui, edits, tr("Color"), "color", tile.color);
    slider(ui, edits, tr("Luminance random"), "luminanceRandom", tile.luminance_random, 0.0..=1.0);
    check(ui, edits, tr("Luminance by number"), "luminanceByNumber", tile.luminance_by_number);
    check(ui, edits, tr("Luminance by scale"), "luminanceByScale", tile.luminance_by_scale);
    check(ui, edits, tr("Checker mask"), "checkerMask", tile.checker_mask);
    check(ui, edits, tr("Horizontal mask"), "horizontalMask", tile.horizontal_mask);
    check(ui, edits, tr("Vertical mask"), "verticalMask", tile.vertical_mask);
    slider(ui, edits, tr("Random mask"), "randomMask", tile.random_mask, 0.0..=1.0);
    check(ui, edits, tr("Invert mask"), "invertMask", tile.invert_mask);
    choice(ui, edits, tr("Blending"), "blending", tile.blending, &TileBlending::ALL, TileBlending::label);
    gray(ui, edits, tr("Background"), "background", tile.background);
    slider(ui, edits, tr("Global opacity"), "opacity", tile.opacity, 0.0..=1.0);
    check(ui, edits, tr("Reverse rendering order"), "reverseOrder", tile.reverse_order);
}

/// The images the Tile Generator can draw in its tiles, and the one under them
fn image_inputs(app: &mut TextureCraftApp, ui: &mut Ui, target: &PatternTarget, pattern: &Procedural, tile: &TileGenerator) {
    let mut inputs = tile.inputs.clone();
    let mut changed = false;
    for index in 0..TileGenerator::MAX_INPUTS {
        let current = inputs.get(index).cloned();
        let label = trf("Pattern input {number}", &[("number", &(index + 1))]);
        if let Some(picked) = input_slot(app, ui, label, current.as_deref(), &format!("{}_{index}", target.salt)) {
            match (picked, inputs.get_mut(index)) {
                (Some(name), Some(slot)) => *slot = name,
                (Some(name), None) => inputs.push(name),
                (None, Some(_)) => {
                    inputs.remove(index);
                }
                (None, None) => {}
            }
            changed = true;
        }

        // Inputs fill in order: one empty slot after the last image
        if current.is_none() {
            break;
        }
    }
    if changed {
        send(app, target, pattern, json!({"tile": {"inputs": inputs}}));
    }
    if let Some(picked) = input_slot(app, ui, tr("Background"), tile.background_image.as_deref(), &format!("{}_background", target.salt)) {
        send(app, target, pattern, json!({"tile": {"backgroundImage": picked}}));
    }
    if tile.shape != TileShape::Image {
        Text::new(tr("The pattern inputs are drawn when the shape type is Custom image input.")).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    }
}

/// One image input: a picker over the project's images that also takes an image dropped from the Assets panel. `Some(pick)` when changed (`None`: emptied)
fn input_slot(app: &mut TextureCraftApp, ui: &mut Ui, label: impl Into<Label>, current: Option<&str>, salt: &str) -> Option<Option<String>> {
    let label: Label = label.into();
    let session = &app.session;
    // The project's own images: the document's resources whose pixels are loaded
    let mut names: Vec<&String> = session.doc.resources.keys().filter(|name| session.images.contains_key(name.as_str())).collect();
    names.sort();
    let items = names
        .into_iter()
        .filter_map(|name| {
            let resource = session.images.get(name.as_str())?;
            Some(ResourcePickerItem { id: name.clone(), label: name.clone(), caption: None, picture: TilePicture::Image(name.clone(), resource.clone()) })
        })
        .collect();
    let tabs = [PickerTab { icon: IconId::new("image"), name: tr("Images"), groups: vec![PickerGroup { header: None, items }] }];
    let shown = current.map(str::to_owned);
    // The slot's salt keys the picker inside it, so each input of each pattern keeps its own picker state
    let slot = DropAction::<ShelfDrag>::new(slot_takes(AssetZone::ImageSlot)).id_salt(format!("pattern_input_{salt}")).show(ui, |ui, _| {
        crate::resource_picker::show(ui, label.clone(), Bind::given(shown.clone()), &tabs, &app.thumbs, |picker| {
            let picker = picker.action_rows([Label::from(tr("Import..."))]);
            // An empty input says so in its name's place
            match current {
                Some(name) => picker.detail(name.to_owned()).clear_part(tr("Empty this input")),
                None => picker.placeholder(tr("Empty").to_owned()),
            }
        })
    });
    let dropped = slot.output.dropped.and_then(|drag| match drag.asset {
        Asset::Texture(name) => Some(name),
        _ => None,
    });
    let out = slot.inner;
    // The one action row is Import...
    if out.as_ref().is_some_and(|out| out.action == Some(0)) {
        crate::menus::invoke(app, ui.ctx(), "resource.import");
    }
    match (dropped, out) {
        (Some(name), _) => Some(Some(name)),
        (None, Some(out)) if out.cleared => Some(None),
        (None, Some(out)) => out.picked.map(Some),
        (None, None) => None,
    }
}
