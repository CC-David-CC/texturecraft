//! A fill's Properties: its projection, size, placement and edges, then its material

use std::ops::RangeInclusive;

use craft::behavior::{IconId, Mixed};
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Entry, FieldLayout, GlyphLabel, LabelKind, Props as _, Show as _, ShowContainer as _, SideLabel, Sizing};
use craft::ui::display::Picture;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::pickers::Select;
use craft::ui::primitives::{ContentPainterCx, Revision};
use craft::ui::runtime::env::{Env, Label, UnitKind};
use craft::ui::runtime::pointer;
use craft::ui::sections::{HeaderStrength, JumpTabs, Section};
use craft::ui::text::{LinkMode, LinkedFields, LinkedLayout, NumberField, link_toggle};
use craft::ui::value_drag::SliderFill;
use egui::{Rect, Ui};
use serde_json::{Value, json};
use texturecraft_engine::compose::frame_placement;
use texturecraft_engine::compose::tile_length::{MeshSize, tile_length, tiling_for_length};
use texturecraft_engine::core::{Backface, Channel, Fill, Filtering, LayerId, Projection, Projector, ScaleMode, ShapeCrop, UvWrap};
use texturecraft_engine::layer_cmds::{MAX_PLACEMENT, MIN_SCALE};

use crate::TextureCraftApp;
use crate::dock::with;
use crate::edit_merge::last_edit;
use crate::fill_pictures::{
    angle_picture, backface_picture, crop_picture, depth_picture, filtering_picture, projection_picture, warp_preview, window_preview, wrap_picture,
};
use crate::fill_symmetry_panel::{AXIS_HUES, AXIS_NAMES};
use crate::filter_rows::{ChoiceLook, SliderNumber, angle_in, angle_row, choice_row, slider_in, slider_ranged, slider_row};
use crate::i18n::{filtering_label, n_, tr, wrap_label};
use crate::move_on_model::{MoveOnModel, pad};
use crate::placement::Placement;
use crate::projection_kind::ProjectionKind;
use crate::projection_preview::{PreviewColors, projection_preview};
use crate::state::ViewLink;

/// Centimetres in one mesh unit: meshes are read in metres
const CM_PER_UNIT: f32 = 100.0;

/// What a Tiling track spans
const TILING_TRACK: RangeInclusive<f32> = 0.01..=5.0;

/// What a typed tiling may be: the command's own limits
const TILING_TYPED: RangeInclusive<f32> = MIN_SCALE..=MAX_PLACEMENT;

/// What a Size (cm) track spans
const SIZE_CM_TRACK: RangeInclusive<f32> = 1.0..=500.0;

/// What a typed size (cm) may be
const SIZE_CM_TYPED: RangeInclusive<f32> = 0.1..=100_000.0;

/// What a typed Offset may be: the command's own limits, past the track
const OFFSET_TYPED: RangeInclusive<f32> = -MAX_PLACEMENT..=MAX_PLACEMENT;

/// What an Offset track spans (tiles, centred on zero)
const OFFSET_TRACK: RangeInclusive<f32> = -2.0..=2.0;

/// Tri-planar blend's largest exponent: Hardness 1 (0 = exponent 1, 0.5 = 8)
const TRIPLANAR_SHARPNESS_MAX: f32 = *Projection::TRIPLANAR_SHARPNESS_RANGE.end();

/// Range of every Hardness the panel shows
const HARDNESS_RANGE: RangeInclusive<f32> = 0.0..=1.0;

/// What a cylindrical projection's Angle may be: the arc one repeat spans, in degrees
const CYLINDER_ANGLE_RANGE: RangeInclusive<f32> = Projection::CYLINDER_ANGLE_RANGE;

/// What Backface culling's Angle may be, in degrees from facing the projector
const BACKFACE_ANGLE_RANGE: RangeInclusive<f32> = Backface::ANGLE_RANGE;

/// What the Projection Depth track spans, in lengths of the frame's longer side
const PROJECTION_DEPTH_TRACK: RangeInclusive<f32> = 0.0..=1.0;

/// A degenerate warp frame's preview size: its side spans the preview's middle
const WARP_SPAN_FALLBACK: f32 = 1.7;

/// Change per pixel dragged on a 3D offset field
const OFFSET_FIELD_SPEED: f32 = 0.01;

/// Change per pixel dragged on a 3D rotation field, in degrees
const ROTATION_FIELD_SPEED: f32 = 0.5;

/// Change per pixel dragged on a 3D scale field
const SCALE_FIELD_SPEED: f32 = 0.01;

/// The icon of a section's reset and of Reset frame
const RESET: IconId = IconId::new("reset");

/// The projection gizmos' eye while they show, and while they are hidden
const EYE: IconId = IconId::new("eye");
const EYE_OFF: IconId = IconId::new("eye_off");

/// Which fill a `base` addresses, (layer, effect), as the salt of its rows' widget state
pub(crate) type FillKey = (Option<u64>, Option<u64>);

/// The [`FillKey`] of the fill at `base`
pub(crate) fn fill_key(base: &Value) -> FillKey {
    (base.get("layer").and_then(Value::as_u64), base.get("effect").and_then(Value::as_u64))
}

/// One change a row of the Fill section asks for. A section's body may run twice in a pass (its measuring run, then the real one), so the rows return their changes and the section applies the last run's once it has shown
enum Edit {
    /// A command and its params
    Run(&'static str, Value),
    /// A link toggle's new state
    Link(ViewLink, bool),
}

/// The `layer.fill.projection` edit of the fill `base` names with `fields`
fn projection_edit(base: &Value, fields: Value) -> Edit {
    Edit::Run("layer.fill.projection", with(base, fields))
}

/// Applies the rows' changes in the order they asked for them
fn apply(app: &mut TextureCraftApp, edits: Vec<Edit>) {
    for edit in edits {
        match edit {
            Edit::Run(command, params) => {
                app.run(command, params);
            }
            Edit::Link(link, on) => {
                app.ui.property_views.links.insert(link, on);
            }
        }
    }
}

/// A fill's whole Properties: the Fill section, the Symmetry section, then the Material section with one slot per channel that is on
/// `jumped` is the section the page's tab strip asked for in this pass
pub(crate) fn fill_properties(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    fill: &Fill,
    base: &Value,
    on: &[Channel],
    reader: LayerId,
    jumped: Option<&'static str>,
) {
    placement_sections(app, ui, fill, base, reader, jumped);
    // PLAN: assumed `material_section(app, ui, fill, base, on, reader, jumped: Option<&'static str>)` (properties-w7, ruling 13)
    crate::fill_material_panel::material_section(app, ui, fill, base, on, reader, jumped);
}

/// The Fill section (with its reset) and the Symmetry section of the fill at `base`: a fill layer's, a content fill effect's or a mask fill's
pub(crate) fn placement_sections(app: &mut TextureCraftApp, ui: &mut Ui, fill: &Fill, base: &Value, reader: LayerId, jumped: Option<&'static str>) {
    // The section reset: projection, placement, sampling and culling back to a new fill's in one undo step
    let changed = !texturecraft_engine::fill_reset_cmds::at_defaults(&fill.projection, fill.sampling);
    let mut reset = false;
    // The title is the key of the page's Fill tab
    let key = tr("Fill");
    // PLAN: assumed `JumpTabs::section(ui, key, jumped, estimate: Option<f32>, body)` (ruling 14: `None` keeps the last measured size)
    let shown = JumpTabs::section(ui, &key, jumped.as_ref(), None, |ui| {
        Section::new(key)
            .controls(|ui, _| {
                if reset_button(ui, tr("Reset Fill"), changed) {
                    reset = true;
                }
            })
            .show(ui, |ui, _| projection_rows(app, ui, fill, base, reader))
    });

    if reset {
        app.run("layer.fill.resetProjection", base.clone());
    }
    if let Some(shown) = shown {
        apply(app, shown.inner.unwrap_or_default());
    }
    crate::fill_symmetry_panel::symmetry_section(app, ui, &fill.projection, fill.sampling, base, jumped);
}

/// An icon button named `label` that resets a section, inert while the section is at its defaults; whether it was pressed
fn reset_button(ui: &mut Ui, label: &'static str, changed: bool) -> bool {
    IconButton::new(RESET).label(label).tooltip(label).enabled(changed).show(ui).clicked()
}

/// Runs `layer.fill.projection` on the fill `base` names with `fields`
pub(crate) fn run_projection(app: &mut TextureCraftApp, base: &Value, fields: Value) {
    app.run("layer.fill.projection", with(base, fields));
}

/// A Select of `entries` (`current` picked) in `field`, each option drawn by `picture`; the option committed this pass
fn pictured_select<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    field: Field<'_>,
    label: &'static str,
    current: T,
    entries: &[Entry<T>],
    picture: fn(&ContentPainterCx, Rect, T),
) -> Option<T> {
    let mut picked = None;
    field.show(ui, |ui, _| {
        let shown =
            Select::new(label, Bind::given(current), entries).picture(move |value: &T, cx: &ContentPainterCx, rect: Rect| picture(cx, rect, *value)).show(ui);
        picked = shown.events.committed().copied().filter(|picked| *picked != current);
    });
    picked
}

/// Projection, Scale, the preview with size and offset (held, it moves the projection on the model), Rotation, the culling rows, then the Filtering and edges and 3D projection settings sections
fn projection_rows(app: &mut TextureCraftApp, ui: &mut Ui, fill: &Fill, base: &Value, reader: LayerId) -> Vec<Edit> {
    let kind = ProjectionKind::of(&fill.projection);
    let mut edits = Vec::new();

    // The eye controls the project's viewport gizmo visibility; a UV projection has no gizmo to show
    let gizmos = app.session.doc.project.display.projection_gizmos;
    let mut eye = None;
    let mut field = Field::new(tr("Projection"));
    if !matches!(kind, ProjectionKind::Uv | ProjectionKind::UvTile) {
        field = field.trailing(|ui, _| {
            // The name stays and the toggled state tells whether they show; the tooltip names what a click does
            let tip = if gizmos { tr("Hide projection gizmos") } else { tr("Show projection gizmos") };
            let shown = ToggleButton::new(tr("Show projection gizmos"), Bind::given(gizmos)).icon(EYE_OFF).on_icon(EYE).icon_only().tooltip(tip).show(ui);
            if let Some(&on) = shown.events.value().filter(|on| **on != gizmos) {
                eye = Some(on);
            }
        });
    }
    let kinds: Vec<Entry<ProjectionKind>> = ProjectionKind::ALL.iter().map(|&kind| Entry::new(kind, tr(kind.label()))).collect();
    if let Some(picked) = pictured_select(ui, field, tr("Projection"), kind, &kinds, projection_picture) {
        edits.push(projection_edit(base, json!({"projection": picked.id()})));
    }
    if let Some(on) = eye {
        edits.push(Edit::Run("display.set", json!({"projectionGizmos": on})));
    }

    // Per-tile fills still sample images without a placement to edit
    if kind != ProjectionKind::UvTile {
        // The engine measures the mesh once per mesh; the material picks the UV density it is measured on
        let material = app.session.doc.project.texture_set(app.session.ts()).map_or(0, |texture_set| texture_set.material);
        let size = app.session.mesh_size(material);
        let length = tile_length(&fill.projection, size);
        let physical = length.is_some() && fill.sampling.scale == ScaleMode::PhysicalSize;
        if length.is_some() {
            let current = if physical { ScaleMode::PhysicalSize } else { ScaleMode::Tiling };
            if let Some(mode) = choice_row(ui, tr("Scale"), ChoiceLook::Segmented, &ScaleMode::ALL, current, scale_mode_label) {
                edits.push(projection_edit(base, json!({"scaleMode": mode.id()})));
            }
        }

        let target = match base.get("effect").and_then(Value::as_u64) {
            Some(effect) => MoveOnModel { layer: reader, effect: Some(LayerId(effect)) },
            None => MoveOnModel::layer(reader),
        };
        edits.extend(placement_rows(app, ui, fill, base, length.filter(|_| physical), size, target));
        edits.extend(frame_rows(ui, fill, base));
        edits.extend(culling_rows(ui, fill, base));
    }

    edits.extend(edge_rows(ui, fill, base, kind));
    edits.extend(world_rows(app, ui, fill, base));
    edits
}

/// The Scale choice's name for `mode`
fn scale_mode_label(mode: ScaleMode) -> &'static str {
    match mode {
        ScaleMode::Tiling => n_("Tiling"),
        ScaleMode::PhysicalSize => n_("Physical size"),
    }
}

/// The Filtering and edges section: Filtering, UV Wrap (not for tri-planar, which has no tile to repeat) and, for a projector, Shape crop; its reset puts back those three
fn edge_rows(ui: &mut Ui, fill: &Fill, base: &Value, kind: ProjectionKind) -> Vec<Edit> {
    let crop = projector_of(&fill.projection).map(|projector| projector.crop);
    let shows_wrap = kind != ProjectionKind::Triplanar;
    let edges_changed = fill.sampling.filtering != Filtering::default()
        || (shows_wrap && fill.sampling.wrap != UvWrap::default())
        || crop.is_some_and(|crop| crop != ShapeCrop::default());

    let filterings: Vec<Entry<Filtering>> = Filtering::ALL.iter().map(|&filtering| Entry::new(filtering, tr(filtering_label(filtering)))).collect();
    let wraps: Vec<Entry<UvWrap>> = UvWrap::ALL.iter().map(|&wrap| Entry::new(wrap, tr(wrap_label(wrap)))).collect();
    let crops: Vec<Entry<ShapeCrop>> = ShapeCrop::ALL.iter().map(|&crop| Entry::new(crop, tr(crop_label(crop)))).collect();

    let mut reset = false;
    let shown = Section::new(tr("Filtering and edges"))
        .strength(HeaderStrength::Band)
        .controls(|ui, _| {
            if reset_button(ui, tr("Reset Filtering and edges"), edges_changed) {
                reset = true;
            }
        })
        .show(ui, |ui, _| {
            let mut edits = Vec::new();
            let filtering = fill.sampling.filtering;
            if let Some(picked) = pictured_select(ui, Field::new(tr("Filtering")), tr("Filtering"), filtering, &filterings, filtering_picture) {
                edits.push(projection_edit(base, json!({"filtering": picked.id()})));
            }
            if shows_wrap && let Some(picked) = pictured_select(ui, Field::new(tr("UV Wrap")), tr("UV Wrap"), fill.sampling.wrap, &wraps, wrap_picture) {
                edits.push(projection_edit(base, json!({"wrap": picked.id()})));
            }
            if let Some(crop) = crop
                && let Some(picked) = pictured_select(ui, Field::new(tr("Shape crop")), tr("Shape crop"), crop, &crops, crop_picture)
            {
                edits.push(projection_edit(base, json!({"shapeCrop": picked.id()})));
            }
            edits
        });

    let mut edits = Vec::new();
    if reset {
        let mut fields = json!({"filtering": Filtering::default().id(), "wrap": UvWrap::default().id()});
        if crop.is_some() {
            fields["shapeCrop"] = json!(ShapeCrop::default().id());
        }
        edits.push(projection_edit(base, fields));
    }
    edits.extend(shown.inner.unwrap_or_default());
    edits
}

/// The settings of the projector itself, shared by every 3D projection
fn projector_of(projection: &Projection) -> Option<&Projector> {
    match projection {
        Projection::Triplanar { projector, .. }
        | Projection::Planar { projector, .. }
        | Projection::Spherical { projector, .. }
        | Projection::Cylindrical { projector, .. }
        | Projection::Warp { projector, .. } => Some(projector),
        Projection::Uv { .. } | Projection::UvTile => None,
    }
}

/// The name of a Shape crop choice; both fit beside the label at the default panel width
fn crop_label(crop: ShapeCrop) -> &'static str {
    match crop {
        ShapeCrop::Cropped => n_("Cropped to Shape"),
        ShapeCrop::ExtendsOutside => n_("Extends Outside Shape"),
    }
}

/// Tri-planar Hardness as the panel shows it (0..1) from the blend's exponent (1..64): exponent = 64^hardness
fn triplanar_hardness(sharpness: f32) -> f32 {
    (sharpness.max(1.0).ln() / TRIPLANAR_SHARPNESS_MAX.ln()).clamp(0.0, 1.0)
}

/// The blend's exponent for a tri-planar Hardness the panel shows
fn triplanar_sharpness(hardness: f32) -> f32 {
    TRIPLANAR_SHARPNESS_MAX.powf(hardness.clamp(0.0, 1.0))
}

/// A warp's Projection Depth and Reset frame
fn frame_rows(ui: &mut Ui, fill: &Fill, base: &Value) -> Vec<Edit> {
    let Projection::Warp { depth, .. } = &fill.projection else { return Vec::new() };
    let mut edits = Vec::new();

    // Its info tells it apart from Depth culling
    let info = tr(
        "How far the warp projection reaches into the mesh, in front of and behind its frame, in lengths of the frame's longer side. It bounds the fill only when cropped to its shape.",
    );
    let field = Field::new(tr("Depth")).side(SideLabel::new().info(info));
    if let Some((depth, merge)) = slider_in(ui, field, *depth, PROJECTION_DEPTH_TRACK, 2, SliderFill::Start) {
        edits.push(projection_edit(base, json!({"projectionDepth": depth, "merge": merge})));
    }
    if Button::new(tr("Reset frame")).icon(RESET).show(ui).clicked() {
        edits.push(Edit::Run("layer.fill.resetFrame", base.clone()));
    }
    edits
}

/// A switch named `label`, explained by `info` on its label, after the picture `paint` draws (`shown` keys it); the new state when it was flipped
fn picture_switch(
    ui: &mut Ui,
    label: &'static str,
    info: &'static str,
    on: bool,
    paint: impl Fn(&ContentPainterCx, Rect) + Copy,
    shown: Revision,
) -> Option<bool> {
    let mut flipped = None;
    // The switch is the field's one control, so the field's label names it
    Row::new().show(ui, |ui, _| {
        Picture::painter(Label::Empty, ThumbAspect::SQUARE, paint).revision(shown).show(ui);
        Field::new(label).side(SideLabel::new().info(info)).show(ui, |ui, _| {
            let switched = Switch::new(Bind::given(on)).show(ui);
            if let Some(&value) = switched.events.value().filter(|value| **value != on) {
                flipped = Some(value);
            }
        });
    });
    flipped
}

/// Cylindrical Angle, then Depth culling (planar, warp) and Backface culling (planar, cylindrical), each with its settings under it
fn culling_rows(ui: &mut Ui, fill: &Fill, base: &Value) -> Vec<Edit> {
    let (projector, angle) = match &fill.projection {
        Projection::Cylindrical { projector, angle, .. } => (projector, Some(*angle)),
        Projection::Planar { projector, .. } | Projection::Warp { projector, .. } => (projector, None),
        _ => return Vec::new(),
    };
    let mut edits = Vec::new();

    if let Some(arc) = angle {
        let mut turned = None;
        Row::new().show(ui, |ui, _| {
            Picture::painter(Label::Empty, ThumbAspect::SQUARE, move |cx, rect| angle_picture(cx, rect, arc)).revision(Revision::of(&arc.to_bits())).show(ui);
            if let Some(found) =
                slider_ranged(ui, Field::new(tr("Angle")), arc, CYLINDER_ANGLE_RANGE, 0, SliderFill::Start, SliderNumber::unit(UnitKind::Degrees))
            {
                turned = Some(found);
            }
        });
        if let Some((angle, merge)) = turned {
            edits.push(projection_edit(base, json!({"angle": angle, "merge": merge})));
        }
    }

    if !matches!(fill.projection, Projection::Cylindrical { .. }) {
        let culling = projector.depth;
        let info = tr("Paints only the surface the projector sees first; parts hidden behind it stay unpainted.");
        if let Some(on) = picture_switch(ui, tr("Depth culling"), info, culling.on, depth_picture, Revision::default()) {
            edits.push(projection_edit(base, json!({"depthCulling": on})));
        }
        if let Some((hardness, merge)) = slider_in(ui, Field::new(tr("Hardness")).level(1), culling.hardness, HARDNESS_RANGE, 2, SliderFill::Start) {
            edits.push(projection_edit(base, json!({"depthCullingHardness": hardness, "merge": merge})));
        }
    }

    if !matches!(fill.projection, Projection::Warp { .. }) {
        let backface = projector.backface;
        let culled = backface.on;
        let info = tr("Leaves out faces turned away from the projector, so the fill doesn't run onto their back.");
        let paint = move |cx: &ContentPainterCx, rect: Rect| backface_picture(cx, rect, culled);
        if let Some(on) = picture_switch(ui, tr("Backface culling"), info, culled, paint, Revision::of(&culled)) {
            edits.push(projection_edit(base, json!({"backfaceCulling": on})));
        }

        // Cylindrical culls by the angle to its axis's outward direction alone
        if angle.is_none()
            && let Some((degrees, merge)) = angle_in(ui, tr("Angle"), 1, backface.angle, BACKFACE_ANGLE_RANGE)
        {
            edits.push(projection_edit(base, json!({"backfaceAngle": degrees, "merge": merge})));
        }
        if let Some((hardness, merge)) = slider_in(ui, Field::new(tr("Hardness")).level(1), backface.hardness, HARDNESS_RANGE, 2, SliderFill::Start) {
            edits.push(projection_edit(base, json!({"backfaceHardness": hardness, "merge": merge})));
        }
    }
    edits
}

/// A warp's frame as its preview draws it: its corners, its size in lengths of the mesh's diagonal and its turn, as its gizmo leaves them
type WarpFrame = ([[f32; 2]; 4], [f32; 2], f32);

/// The preview square of `projection`: a warp's frame over its checker, a 3D projection's preview on its shape (lighter while `held`), else the window of tiles `placement` lays
fn preview(
    app: &TextureCraftApp,
    projection: &Projection,
    warp: Option<WarpFrame>,
    placement: Placement,
    held: bool,
    colors: PreviewColors,
) -> Picture<'static> {
    let name = tr("Projection preview");
    if let Some((corners, size, turn)) = warp {
        let shown = format!("{corners:?} {size:?} {turn} {placement:?}");
        return Picture::painter(name, ThumbAspect::SQUARE, move |cx, rect| warp_preview(cx, rect, corners, size, turn, placement))
            .revision(Revision::of(&shown));
    }
    let bounds = app.viewport_mesh_bounds.get(&app.session.mesh);
    projection_preview(app, projection, bounds, held, colors).unwrap_or_else(|| {
        let shown = format!("{placement:?}");
        Picture::painter(name, ThumbAspect::SQUARE, move |cx, rect| window_preview(cx, rect, placement)).revision(Revision::of(&shown))
    })
}

/// The preview square beside the size (tiling, or the tile's length while Physical size) and offset, held to move `target` on the model; Rotation under it
fn placement_rows(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    fill: &Fill,
    base: &Value,
    length: Option<[f32; 2]>,
    size: MeshSize,
    target: MoveOnModel,
) -> Vec<Edit> {
    let (tiling, rotation, offset, offset_key) = match &fill.projection {
        Projection::Uv { scale, rotation, offset } => (*scale, *rotation, *offset, "offset"),
        Projection::Triplanar { uv, .. }
        | Projection::Planar { uv, .. }
        | Projection::Spherical { uv, .. }
        | Projection::Cylindrical { uv, .. }
        | Projection::Warp { uv, .. } => (uv.tiling, uv.rotation, uv.offset, "uvOffset"),
        Projection::UvTile => return Vec::new(),
    };

    let salt = fill_key(base);
    let link = ViewLink::Tiling(salt);
    let linked = app.ui.property_views.links.get(&link).copied().unwrap_or(tiling[0] == tiling[1]);
    let shown = match length {
        Some(length) => length.map(|units| units * CM_PER_UNIT),
        None => tiling,
    };
    let (label, track, typed, decimals) = match length {
        Some(_) => (tr("Size (cm)"), SIZE_CM_TRACK, SIZE_CM_TYPED, 0),
        None => (tr("Tiling"), TILING_TRACK, TILING_TYPED, 2),
    };
    let hardness = match &fill.projection {
        Projection::Triplanar { sharpness, .. } => Some(triplanar_hardness(*sharpness)),
        _ => None,
    };
    let placement = Placement { tiling, rotation, offset };

    // A warp shows its frame's size and turn as its gizmo leaves them
    let warp = match &fill.projection {
        Projection::Warp { corners, .. } => {
            let bounds = app.viewport_mesh_bounds.get(&app.session.mesh);
            let landed = frame_placement::folded(&fill.projection);
            let frame = landed.as_ref().and_then(Projection::frame);
            let diagonal = (bounds.1 - bounds.0).length().max(f32::EPSILON);
            let size = frame.map_or([1.0 / WARP_SPAN_FALLBACK; 2], |frame| frame.size.map(|side| side / diagonal));
            let turn = frame.and_then(frame_placement::upright_turn).unwrap_or(0.0);
            Some((*corners, size, turn))
        }
        _ => None,
    };
    let colors = PreviewColors::of(&Env::of(ui).tokens);
    let held = !pointer::held_in_any_window(ui.ctx()).is_empty();

    // The sliders beside the square take the row's room after it, so their tracks end at the panel's end
    let block = Row::new().sizing(Sizing::FillWidth).show(ui, |ui, _| {
        let mut edits = Vec::new();
        let square = preview(app, &fill.projection, warp, placement, held, colors);
        pad(app, ui, square, target);

        Stack::new().sizing(Sizing::FillWidth).show(ui, |ui, _| {
            let values = shown.map(|value| Mixed::Same(Some(f64::from(value))));
            let range = f64::from(*typed.start())..=f64::from(*typed.end());
            // PLAN: assumed `LinkedLayout::Sliders` with `track(range)` and `decimals(n)`: linked slider pairs over a track, typing reaching `range` (ruling 21, controls-w2)
            let track = f64::from(*track.start())..=f64::from(*track.end());
            let sized = LinkedFields::new(label, Bind::given(values), Bind::given(linked))
                .mode(LinkMode::Equal)
                .layout(LinkedLayout::Sliders)
                .track(track)
                .decimals(decimals)
                .range(range)
                .edit_target(salt)
                .sizing(Sizing::FillWidth)
                .show(ui);
            if let Some(&on) = sized.link.value().filter(|on| **on != linked) {
                edits.push(Edit::Link(link.clone(), on));
            }
            if let Some((parts, merge)) = last_edit(ui.ctx(), &sized.edit.events) {
                let values: [f32; 2] = std::array::from_fn(|axis| match parts[axis] {
                    Mixed::Same(Some(value)) => value as f32,
                    _ => shown[axis],
                });
                if values != shown {
                    let tiling = match length {
                        Some(_) => tiling_for_length(&fill.projection, size, values.map(|cm| cm / CM_PER_UNIT)).map_or(tiling, |converted| {
                            // Keep the stored tiling for axes that did not change
                            std::array::from_fn(|axis| if values[axis] == shown[axis] { tiling[axis] } else { converted[axis] })
                        }),
                        None => values,
                    };
                    edits.push(projection_edit(base, json!({"tiling": tiling, "merge": merge})));
                }
            }

            match hardness {
                Some(hardness) => {
                    if let Some((hardness, merge)) = slider_row(ui, tr("Hardness"), hardness, HARDNESS_RANGE, 2, SliderFill::Start) {
                        edits.push(projection_edit(base, json!({"sharpness": triplanar_sharpness(hardness), "merge": merge})));
                    }
                }
                None => {
                    for (axis, name) in [tr("Offset U"), tr("Offset V")].into_iter().enumerate() {
                        if let Some((value, merge)) =
                            slider_ranged(ui, Field::new(name), offset[axis], OFFSET_TRACK, 2, SliderFill::From(0.0), SliderNumber::typed(OFFSET_TYPED))
                        {
                            let mut moved = offset;
                            moved[axis] = value;
                            edits.push(projection_edit(base, json!({offset_key: moved, "merge": merge})));
                        }
                    }
                }
            }
        });
        edits
    });

    let mut edits = block.inner.unwrap_or_default();
    if let Some((degrees, merge)) = angle_row(ui, tr("Rotation"), rotation) {
        edits.push(projection_edit(base, json!({"rotation": degrees, "merge": merge})));
    }
    edits
}

/// How the fields of one X, Y, Z row read
#[derive(Clone, Copy)]
struct AxisLook {
    /// Change per point dragged
    speed: f32,
    /// Decimal places shown
    decimals: usize,
    /// The unit after the number; empty for none
    unit: &'static str,
}

/// The 3D Offset row's fields
const OFFSET_LOOK: AxisLook = AxisLook { speed: OFFSET_FIELD_SPEED, decimals: 2, unit: "" };

/// The 3D Rotation row's fields, in degrees
const ROTATION_LOOK: AxisLook = AxisLook { speed: ROTATION_FIELD_SPEED, decimals: 0, unit: "°" };

/// The 3D Scale row's fields
const SCALE_LOOK: AxisLook = AxisLook { speed: SCALE_FIELD_SPEED, decimals: 2, unit: "" };

/// One X, Y, Z row of the 3D projection settings in `field` (named `label`): three number fields as `look` says, each tagged with its axis in the axis's data colour; the edited axis, its value and its undo-merge flag
fn xyz_row(ui: &mut Ui, field: Field<'_>, label: &str, values: [f32; 3], look: AxisLook, salt: FillKey) -> Option<(usize, f32, bool)> {
    let AxisLook { speed, decimals, unit } = look;
    let mut edit = None;
    field.show(ui, |ui, _| {
        Row::new().show(ui, |ui, _| {
            for (axis, (&name, hue)) in AXIS_NAMES.iter().zip(AXIS_HUES).enumerate() {
                let tag = SideLabel::new().kind(LabelKind::Glyph(GlyphLabel::text(name))).layout(FieldLayout::Inside).hue(hue);
                Field::new(format!("{label} {name}")).side(tag).show(ui, |ui, _| {
                    let mut number = NumberField::new(Label::Empty, Bind::given(Some(f64::from(values[axis]))))
                        .scrub_step(f64::from(speed))
                        .fixed_decimals(decimals)
                        .edit_target(salt);
                    if !unit.is_empty() {
                        number = number.unit(unit);
                    }
                    let shown = number.show(ui);
                    if let Some((Some(value), merge)) = last_edit(ui.ctx(), &shown.edit.events) {
                        edit = Some((axis, value as f32, merge));
                    }
                });
            }
        });
    });
    edit
}

/// `values` with `axis` set to `value`, as the commands take a vector
fn with_axis(values: [f32; 3], axis: usize, value: f32) -> Vec<f32> {
    let mut values = values.to_vec();
    if let Some(slot) = values.get_mut(axis) {
        *slot = value;
    }
    values
}

/// The 3D projection settings: the projector's Offset, Rotation and Scale in X, Y and Z; a frame on the surface shows its own (where its centre is, how it is turned, how big it is), the same values its gizmo drags
fn world_rows(app: &TextureCraftApp, ui: &mut Ui, fill: &Fill, base: &Value) -> Vec<Edit> {
    let Some(projector) = projector_of(&fill.projection) else { return Vec::new() };
    let salt = fill_key(base);
    let bounds = app.viewport_mesh_bounds.get(&app.session.mesh);

    let shown = Section::new(tr("3D projection settings")).strength(HeaderStrength::Band).show(ui, |ui, _| {
        let mut edits = Vec::new();

        // A placed planar or a warp: the frame, its projector folded in
        if let Some(shown) = frame_placement::placement(&fill.projection, bounds) {
            let decal = |key: &str, values: Vec<f32>, merge: bool| Edit::Run("layer.decal.set", with(base, json!({key: values, "merge": merge})));
            if let Some((axis, value, merge)) = xyz_row(ui, Field::new(tr("Offset")), tr("Offset"), shown.offset, OFFSET_LOOK, salt) {
                edits.push(decal("frameOffset", with_axis(shown.offset, axis, value), merge));
            }
            if let Some((axis, value, merge)) = xyz_row(ui, Field::new(tr("Rotation")), tr("Rotation"), shown.rotation, ROTATION_LOOK, salt) {
                edits.push(decal("frameRotation", with_axis(shown.rotation, axis, value), merge));
            }
            if let Some((scale, merge)) = scale_row(app, ui, shown.scale, salt, &mut edits) {
                edits.push(decal("frameScale", scale, merge));
            }
            return edits;
        }

        let offset = match &fill.projection {
            Projection::Triplanar { offset, .. }
            | Projection::Planar { offset, .. }
            | Projection::Spherical { offset, .. }
            | Projection::Cylindrical { offset, .. } => Some(*offset),
            Projection::Warp { .. } | Projection::Uv { .. } | Projection::UvTile => None,
        };
        if let Some(offset) = offset
            && let Some((axis, value, merge)) = xyz_row(ui, Field::new(tr("Offset")), tr("Offset"), offset, OFFSET_LOOK, salt)
        {
            edits.push(projection_edit(base, json!({"offset": with_axis(offset, axis, value), "merge": merge})));
        }
        if let Some((axis, value, merge)) = xyz_row(ui, Field::new(tr("Rotation")), tr("Rotation"), projector.rotation, ROTATION_LOOK, salt) {
            edits.push(projection_edit(base, json!({"projectorRotation": with_axis(projector.rotation, axis, value), "merge": merge})));
        }
        if let Some((scale, merge)) = scale_row(app, ui, projector.scale, salt, &mut edits) {
            edits.push(projection_edit(base, json!({"projectorScale": scale, "merge": merge})));
        }
        edits
    });
    shown.inner.unwrap_or_default()
}

/// The least size of the edited axis's scale a linked edit scales the others from by a factor
const MIN_LINKED_SCALE_BASE: f32 = f32::EPSILON;

/// The Scale X, Y, Z row with its link: the new scale and whether it continues the drag's undo step; linked, one field scales all three by the same factor. A click on the link adds its new state to `edits`
fn scale_row(app: &TextureCraftApp, ui: &mut Ui, scale: [f32; 3], salt: FillKey, edits: &mut Vec<Edit>) -> Option<(Vec<f32>, bool)> {
    let link = ViewLink::WorldScale(salt);
    let [x, y, z] = scale;
    let linked = app.ui.property_views.links.get(&link).copied().unwrap_or(x == y && y == z);
    let mut toggled = None;
    let field = Field::new(tr("Scale")).trailing(|ui, _| {
        let shown = link_toggle(tr("Scale X, Y and Z together"), Bind::given(linked)).show(ui);
        if let Some(&on) = shown.events.value().filter(|on| **on != linked) {
            toggled = Some(on);
        }
    });
    let edit = xyz_row(ui, field, tr("Scale"), scale, SCALE_LOOK, salt);
    if let Some(on) = toggled {
        edits.push(Edit::Link(link, on));
    }

    let (axis, value, merge) = edit?;
    let mut values = with_axis(scale, axis, value);
    if linked && let Some(&before) = scale.get(axis) {
        // From a scale of about zero no factor reaches the new value: all three take it instead
        let factor = (before.abs() > MIN_LINKED_SCALE_BASE).then_some(value / before);
        values = scale.iter().map(|old| factor.map_or(value, |factor| old * factor)).collect();
    }
    Some((values, merge))
}
