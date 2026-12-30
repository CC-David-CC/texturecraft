//! The Brush section of the Tool page: six bands of brush settings and the brush presets popover.

use std::cell::{Cell, LazyCell, RefCell};
use std::ops::RangeInclusive;

use craft::behavior::IconId;
use craft::behavior::overlay::{Align, Side};
use craft::ui::buttons::{Button, IconButton, PopupMark, ToggleButton};
use craft::ui::choice::{Checkbox, Segmented};
use craft::ui::contract::overlay::{Anchor, Place};
use craft::ui::contract::{Bind, Entry, LeastWidth, MemoProps, Props, Remember, Show, ShowContainer, Trigger};
use craft::ui::display::{Picture, PictureSize};
use craft::ui::form::{Field, SliderField, SliderFieldLayout};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::MenuItem;
use craft::ui::patterns::presets::{PresetBrowser, PresetEvent, PresetFns, PresetListStyle, PresetRow, PresetSource, PresetState, PresetView};
use craft::ui::pickers::Select;
use craft::ui::popover::Popover;
use craft::ui::runtime::env::{Env, UnitKind};
use craft::ui::sections::{HeaderStrength, Section};
use craft::ui::style::SurfaceKind;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::brush_ranges::{
    ANGLE, ANGLE_FADE, FRACTION_PERCENT, MAX_BRUSH_SIZE, PERCENT, POSITION_JITTER_PERCENT, SIZE_PERCENT, SPACING_PERCENT, STAMP_DEPTH,
};
use texturecraft_engine::paint::presets::PRESETS;
use texturecraft_engine::paint::{Alignment, BrushSettings, StampBlending};

use crate::TextureCraftApp;
use crate::brush_pictures::{BrushPicture, alignment_picture, dial_ring};
use crate::fill_pictures::backface_picture;
use crate::i18n::tr;
use crate::thumbs::AppThumbKey;

/// The place key of the brush sheet's pictures, apart from the same brush's pictures elsewhere
const BRUSH_SHEET: &str = "brush-sheet";

/// The most brush rows the presets popover shows before its list scrolls: the list keeps its own scroll, as the
/// presets did in a scroll area about this many rows tall
const PRESET_ROWS: u16 = 17;

/// Width of the preset name entry, in characters, leaving room for the adjacent save button
const PRESET_NAME_CHARS: u16 = 14;

/// The alignments in `Select` order: the value, `tool.brush`'s name for it and its label
const ALIGNMENTS: [(Alignment, &str, &str); 2] = [(Alignment::Tangent, "tangent", "Tangent | Wrap"), (Alignment::Camera, "camera", "Camera")];

/// The coverage rules in `Select` order
const STAMP_BLENDINGS: [(StampBlending, &str); 3] =
    [(StampBlending::Normal, "Build coverage"), (StampBlending::Lighten, "Keep strongest"), (StampBlending::Add, "Sum coverage")];

/// The group the user's saved brushes are listed under
const MY_BRUSHES: &str = "My brushes";

/// The `tool.brush` commands the bands asked for in this pass, run once every band has been shown (the pictures borrow the app until then)
#[derive(Default)]
struct Queue(RefCell<Vec<Value>>);

impl Queue {
    /// Asks for `command`
    fn push(&self, command: Value) {
        self.0.borrow_mut().push(command);
    }
}

/// The translation of `text`, owned so a label can hold it
fn t(text: &str) -> String {
    tr(text).to_owned()
}

/// A brush fraction as the percent the sliders show and `tool.brush` takes
fn percent(fraction: f32) -> f64 {
    f64::from(fraction * PERCENT)
}

/// A range in the sliders' type
fn wide(range: RangeInclusive<f32>) -> RangeInclusive<f64> {
    f64::from(*range.start())..=f64::from(*range.end())
}

/// The position of `alignment` in [`ALIGNMENTS`]
fn alignment_index(alignment: Alignment) -> u8 {
    ALIGNMENTS.iter().position(|(candidate, ..)| *candidate == alignment).map_or(0, |at| at as u8)
}

/// One captioned slider and what it sends
struct SliderRow<'a> {
    label: &'static str,
    value: f64,
    range: RangeInclusive<f64>,
    step: f64,
    unit: Option<UnitKind>,
    enabled: bool,
    /// Why the row is greyed, shown as its hover text while it is
    why_off: Option<&'static str>,
    /// Pen pressure on Size: the pen button in the row's trailing group, with its state
    pen: Option<bool>,
    /// The command a new value is sent as
    send: &'a dyn Fn(f64) -> Value,
}

/// Shows `row` and queues its command on every edit
fn slider(ui: &mut Ui, queue: &Queue, row: SliderRow<'_>) {
    let SliderRow { label, value, range, step, unit, enabled, why_off, pen, send } = row;

    // The trailing group runs with the body, so the last run's report stands
    let pen_edit = Cell::new(None::<bool>);
    let mut field = Field::new(t(label)).enabled(enabled);
    if !enabled && let Some(reason) = why_off {
        field = field.disabled_reason(t(reason));
    }
    if let Some(on) = pen {
        let pen_edit = &pen_edit;
        field = field.trailing(move |ui, _| {
            let toggled = ToggleButton::new(t("Pen pressure"), Bind::given(on)).icon(IconId::new("pen")).icon_only().show(ui);
            pen_edit.set(toggled.value().copied());
        });
    }

    let shown = field
        .show(ui, |ui, _| {
            let mut slider = SliderField::new(t(label), Bind::given(value), range.clone()).layout(SliderFieldLayout::Inline).step(step);
            if let Some(unit) = unit {
                slider = slider.unit_kind(unit);
            }
            slider.show(ui)
        })
        .inner;

    if let Some(next) = shown.as_ref().and_then(|output| output.value()) {
        queue.push(send(*next));
    }
    if let Some(next) = pen_edit.get() {
        queue.push(json!({"sizePressure": next}));
    }
}

/// A 0..1 brush setting shown in percent and sent as `key` in percent
fn percent_slider(ui: &mut Ui, queue: &Queue, label: &'static str, key: &'static str, fraction: f32, range: RangeInclusive<f32>) {
    let send = |value: f64| json!({ key: value });
    slider(
        ui,
        queue,
        SliderRow {
            label,
            value: percent(fraction),
            range: wide(range),
            step: 1.0,
            unit: Some(UnitKind::Percent),
            enabled: true,
            why_off: None,
            pen: None,
            send: &send,
        },
    );
}

/// One Band section: `reset` goes out as a `tool.brush` command when its "Restore defaults" button, enabled only while `changed`, is pressed
fn band(ui: &mut Ui, queue: &Queue, title: &'static str, open: bool, changed: bool, reset: Value, mut body: impl FnMut(&mut Ui)) {
    Section::new(t(title))
        .strength(HeaderStrength::Band)
        .initially_open(open)
        .controls(|ui, _| {
            if IconButton::new(IconId::new("reset")).label(t("Restore defaults")).enabled(changed).show(ui).clicked() {
                queue.push(reset.clone());
            }
        })
        .show(ui, |ui, _| body(ui));
}

/// The Brush section's bands; every edit is one `tool.brush` command
pub(crate) fn brush_section(app: &mut TextureCraftApp, ui: &mut Ui) {
    let image = app.session.tool.brush.alpha_image.as_ref().and_then(|name| app.session.images.get(name)).cloned();
    let brush = app.session.tool.brush.clone();
    let defaults = BrushSettings::default();
    let queue = Queue::default();
    let thumbs = &app.thumbs;

    // Each band's reset puts back only the fields it shows
    let size_fields = |settings: &BrushSettings| (settings.size, settings.size_pressure, settings.min_size, settings.spacing);
    band(
        ui,
        &queue,
        "Size",
        true,
        size_fields(&brush) != size_fields(&defaults),
        json!({
            "size": percent(defaults.size / MAX_BRUSH_SIZE), "sizePressure": defaults.size_pressure,
            "minSize": percent(defaults.min_size), "spacing": percent(defaults.spacing),
        }),
        |ui| {
            let size = |value: f64| json!({"size": value});
            slider(
                ui,
                &queue,
                SliderRow {
                    label: "Size",
                    value: percent(brush.size / MAX_BRUSH_SIZE),
                    range: wide(SIZE_PERCENT),
                    step: 1.0,
                    unit: Some(UnitKind::Percent),
                    enabled: true,
                    why_off: None,
                    pen: Some(brush.size_pressure),
                    send: &size,
                },
            );
            let min_size = |value: f64| json!({"minSize": value});
            slider(
                ui,
                &queue,
                SliderRow {
                    label: "Minimum Size (%)",
                    value: percent(brush.min_size),
                    range: wide(FRACTION_PERCENT),
                    step: 1.0,
                    unit: Some(UnitKind::Percent),
                    enabled: brush.size_pressure,
                    why_off: Some("Applies only while pen pressure on Size is on"),
                    pen: None,
                    send: &min_size,
                },
            );
            percent_slider(ui, &queue, "Spacing", "spacing", brush.spacing, SPACING_PERCENT);
        },
    );

    let opacity_fields = |settings: &BrushSettings| (settings.flow, settings.opacity);
    band(
        ui,
        &queue,
        "Opacity",
        true,
        opacity_fields(&brush) != opacity_fields(&defaults),
        json!({"flow": percent(defaults.flow), "opacity": percent(defaults.opacity)}),
        |ui| {
            percent_slider(ui, &queue, "Flow", "flow", brush.flow, FRACTION_PERCENT);
            percent_slider(ui, &queue, "Stroke opacity", "opacity", brush.opacity, FRACTION_PERCENT);
        },
    );

    let orientation_fields = |settings: &BrushSettings| (settings.angle, settings.follow_path);
    band(
        ui,
        &queue,
        "Orientation",
        true,
        orientation_fields(&brush) != orientation_fields(&defaults),
        json!({"angle": defaults.angle, "followPath": defaults.follow_path}),
        |ui| {
            // The stamp with the angle's dial ring over it, beside the Angle slider
            let angle = brush.angle;
            let send = |value: f64| json!({"angle": value});
            Row::new().show(ui, |ui, _| {
                thumbs
                    .picture(t("Stamp preview"), AppThumbKey::brush(BrushPicture::stamp(&brush, image.as_ref(), text_tint(ui)), BRUSH_SHEET))
                    .over(move |cx, rect| dial_ring(cx, rect, angle))
                    .checker(false)
                    .extent(PictureSize::Thumb(ThumbSize::Medium))
                    .show(ui);
                slider(
                    ui,
                    &queue,
                    SliderRow {
                        label: "Angle",
                        value: f64::from(brush.angle),
                        range: wide(ANGLE),
                        step: 1.0,
                        unit: Some(UnitKind::Degrees),
                        enabled: true,
                        why_off: None,
                        pen: None,
                        send: &send,
                    },
                );
            });
            if let Some(next) = Checkbox::new(Bind::given(brush.follow_path)).label(t("Follow Path")).show(ui).value() {
                queue.push(json!({"followPath": *next}));
            }
        },
    );

    let jitter_fields = |settings: &BrushSettings| (settings.jitter_size, settings.jitter_flow, settings.jitter_angle, settings.jitter_position);
    band(
        ui,
        &queue,
        "Jitter",
        true,
        jitter_fields(&brush) != jitter_fields(&defaults),
        json!({
            "jitterSize": percent(defaults.jitter_size), "jitterFlow": percent(defaults.jitter_flow),
            "jitterAngle": percent(defaults.jitter_angle), "jitterPosition": percent(defaults.jitter_position),
        }),
        |ui| {
            // Render the strip at its own aspect, independently of the Orientation stamp
            Stack::new().surface(SurfaceKind::Well).show(ui, |ui, _| {
                let ink = craft::ui::style::rgba_color(Env::of(ui).tokens.color.text.normal);
                let strip = BrushPicture::jitter(&brush, image.as_ref(), [ink.r(), ink.g(), ink.b()]);
                thumbs
                    .picture(t("Jitter preview"), AppThumbKey::brush(strip, BRUSH_SHEET))
                    .checker(false)
                    .extent(PictureSize::Fill)
                    .over(crate::brush_pictures::jitter_border)
                    .show(ui);
            });
            percent_slider(ui, &queue, "Size Jitter", "jitterSize", brush.jitter_size, FRACTION_PERCENT);
            percent_slider(ui, &queue, "Flow Jitter", "jitterFlow", brush.jitter_flow, FRACTION_PERCENT);
            percent_slider(ui, &queue, "Angle Jitter", "jitterAngle", brush.jitter_angle, FRACTION_PERCENT);
            percent_slider(ui, &queue, "Position Jitter", "jitterPosition", brush.jitter_position, POSITION_JITTER_PERCENT);
        },
    );

    let projection_fields =
        |settings: &BrushSettings| (settings.alignment, settings.backface_culling, settings.angle_fade, settings.screen_space, settings.depth);
    band(
        ui,
        &queue,
        "Projection",
        true,
        projection_fields(&brush) != projection_fields(&defaults),
        json!({
            "alignment": ALIGNMENTS[usize::from(alignment_index(defaults.alignment))].1, "backfaceCulling": defaults.backface_culling,
            "angleFade": [defaults.angle_fade.0, defaults.angle_fade.1], "screenSpace": defaults.screen_space, "stampDepth": defaults.depth,
        }),
        |ui| projection_rows(ui, &queue, &brush),
    );

    let overlap = STAMP_BLENDINGS.iter().position(|(mode, _)| *mode == brush.stamp_blending).map_or(0, |at| at as u8);
    band(ui, &queue, "Stamp Overlap", false, brush.stamp_blending != defaults.stamp_blending, json!({"stampBlending": defaults.stamp_blending}), |ui| {
        let entries: Vec<Entry<u8>> = STAMP_BLENDINGS.iter().enumerate().map(|(at, entry)| Entry::new(at as u8, t(entry.1))).collect();
        let picked = Field::new(t("Coverage Rule"))
            .show(ui, |ui, _| Select::new(t("Coverage Rule"), Bind::given(overlap), &entries).show(ui).value().copied())
            .inner
            .flatten();
        if let Some(mode) = picked.and_then(|at| STAMP_BLENDINGS.get(usize::from(at))) {
            queue.push(json!({"stampBlending": mode.0}));
        }
    });

    for command in queue.0.take() {
        app.run("tool.brush", command);
    }
}

/// Alignment, Backface culling with its Angle fade under it, Size Space and Stamp depth
fn projection_rows(ui: &mut Ui, queue: &Queue, brush: &BrushSettings) {
    let entries: Vec<Entry<u8>> = ALIGNMENTS.iter().enumerate().map(|(at, entry)| Entry::new(at as u8, t(entry.2))).collect();
    let picked = Field::new(t("Alignment"))
        .show(ui, |ui, _| {
            Select::new(t("Alignment"), Bind::given(alignment_index(brush.alignment)), &entries)
                .picture(|value: &u8, cx, rect| alignment_picture(cx, rect, ALIGNMENTS[usize::from(*value).min(ALIGNMENTS.len() - 1)].0))
                .show(ui)
                .value()
                .copied()
        })
        .inner
        .flatten();
    if let Some(entry) = picked.and_then(|at| ALIGNMENTS.get(usize::from(at))) {
        queue.push(json!({"alignment": entry.1}));
    }

    let culled = brush.backface_culling;
    let toggled = Row::new()
        .show(ui, |ui, _| {
            Picture::painter(t("Backface culling"), ThumbAspect::SQUARE, move |cx, rect| backface_picture(cx, rect, culled)).show(ui);
            Checkbox::new(Bind::given(culled)).label(t("Backface culling")).show(ui).value().copied()
        })
        .inner
        .flatten();
    if let Some(next) = toggled {
        queue.push(json!({"backfaceCulling": next}));
    }

    // Faces only fade towards their edge while backfaces are culled
    let (from, to) = brush.angle_fade;
    let why = "Fades only while Backface culling is on";
    let fade_from = |value: f64| json!({"angleFade": [value, f64::from(to)]});
    slider(
        ui,
        queue,
        SliderRow {
            label: "Angle fade from",
            value: f64::from(from),
            range: wide(ANGLE_FADE),
            step: 1.0,
            unit: Some(UnitKind::Degrees),
            enabled: culled,
            why_off: Some(why),
            pen: None,
            send: &fade_from,
        },
    );
    let fade_to = |value: f64| json!({"angleFade": [f64::from(from), value]});
    slider(
        ui,
        queue,
        SliderRow {
            label: "Angle fade to",
            value: f64::from(to),
            range: wide(ANGLE_FADE),
            step: 1.0,
            unit: Some(UnitKind::Degrees),
            enabled: culled,
            why_off: Some(why),
            pen: None,
            send: &fade_to,
        },
    );

    let spaces = [Entry::new(0u8, t("Object")), Entry::new(1, t("Viewport"))];
    let space = Field::new(t("Size Space"))
        .show(ui, |ui, _| Segmented::new(t("Size Space"), Bind::given(u8::from(brush.screen_space)), &spaces).show(ui).value().copied())
        .inner
        .flatten();
    if let Some(space) = space {
        queue.push(json!({"screenSpace": space == 1}));
    }

    let depth = |value: f64| json!({"stampDepth": value});
    slider(
        ui,
        queue,
        SliderRow {
            label: "Stamp depth",
            value: f64::from(brush.depth),
            range: wide(STAMP_DEPTH),
            step: 0.01,
            unit: None,
            enabled: true,
            why_off: None,
            pen: None,
            send: &depth,
        },
    );
}

/// A row of the presets list
#[derive(Clone, Debug, PartialEq, Eq, Hash, MemoProps)]
enum PresetKey {
    /// A category of the built-in brushes, or the user's group
    Group(&'static str),
    /// A built-in brush by id
    Builtin(&'static str),
    /// A saved brush by name
    User(String),
}

/// The inputs of the presets list: the names of the user's saved brushes
#[derive(MemoProps)]
struct SavedNames(Vec<String>);

/// The built-in brushes grouped by category, then the user's brushes under their own group
fn preset_rows(names: &SavedNames, _env: &Env) -> Vec<PresetRow<PresetKey>> {
    let mut rows = Vec::new();
    let mut category = "";
    for preset in PRESETS.iter() {
        if preset.category != category {
            category = preset.category;
            rows.push(PresetRow::group(PresetKey::Group(category), tr(category), 0));
        }
        let mut row = PresetRow::item(PresetKey::Builtin(preset.id), tr(preset.label), 1);
        row.tooltip = Some(tr("Use this brush (keeps its size)").to_owned());
        rows.push(row);
    }

    // The save row belongs under this heading even before the first brush is saved
    rows.push(PresetRow::group(PresetKey::Group(MY_BRUSHES), tr(MY_BRUSHES), 0));
    for name in &names.0 {
        let mut row = PresetRow::item(PresetKey::User(name.clone()), name.clone(), 1);
        row.tooltip = Some(tr("Use this brush (with its size)").to_owned());
        rows.push(row);
    }
    rows
}

/// Whether `key` is one of the user's saved brushes: the only rows that can be renamed or deleted
fn is_user(_names: &SavedNames, key: &PresetKey) -> bool {
    matches!(key, PresetKey::User(_))
}

/// The name typed for "Save current brush", kept with the popover
#[derive(Clone, Default)]
struct BrushName(String);

/// What one run of the popover's body asked for; the commands run after the popover is shown
struct PopoverWork {
    /// The browser's events
    events: Vec<PresetEvent<PresetKey>>,
    /// The user brushes whose row menu asked to be replaced by the current brush
    replace: Vec<String>,
    /// The name typed when "Save current brush" was pressed
    save: Option<String>,
}

/// The "Brush presets" button of the Brush page header and its popover: the built-in and saved brushes, and the saving of the current one
pub(crate) fn presets_button(app: &mut TextureCraftApp, ui: &mut Ui) {
    let button = IconButton::new(IconId::new("list")).label(t("Brush presets")).tooltip(t("Brush presets")).popup_mark(PopupMark::Menu).show(ui);

    // Only an open popover needs names, and its sizing and drawing passes can share them
    let source = LazyCell::new(|| {
        let names = SavedNames(app.session.brush_presets.list.iter().map(|preset| preset.name.clone()).collect());
        PresetSource::new(names, PresetFns::new(preset_rows).can_rename(is_user).can_delete(is_user))
    });

    let popover = Popover::new(t("Brush presets"), Bind::kept())
        .overlay(|overlay| overlay.place(Place::anchored(Anchor::Response, Side::Below, Align::End)).opened_by(&button.response, Trigger::Press));
    let mut shown = popover.show(ui, |ui, cx| {
        let replace = RefCell::new(Vec::<String>::new());
        let typed = cx.keep::<BrushName>();
        let mut save = None;

        // Keep the list wide enough for the save row even while it is scrolled out of view
        let events = Stack::new()
            .width(LeastWidth::Popover)
            .show(ui, |ui, _| {
                PresetBrowser::new(t("Brush presets"), Bind::<PresetState<PresetKey>>::kept(), LazyCell::force(&source))
                    .view_lock(PresetView::List)
                    .list_style(PresetListStyle::Names)
                    .max_rows(PRESET_ROWS)
                    .row_body(|ui, key| {
                        if let PresetKey::User(name) = key
                            && MenuItem::new(t("Replace with the current brush")).show(ui).ran
                        {
                            replace.borrow_mut().push(name.clone());
                        }
                    })
                    .after(|ui| {
                        Row::new().show(ui, |ui, _| {
                            TextField::new(t("Brush name"), Bind::bound(&mut typed.0)).placeholder(t("Brush name")).width_chars(PRESET_NAME_CHARS).show(ui);
                            let named = !typed.0.trim().is_empty();
                            if Button::new(t("Save current brush")).enabled(named).show(ui).clicked() {
                                save = Some(typed.0.clone());
                            }
                        });
                    })
                    .show(ui)
                    .events
            })
            .inner
            .unwrap_or_default();

        PopoverWork { events, replace: replace.take(), save }
    });

    let saved = match shown.inner.as_ref() {
        Some(work) => run_popover_work(app, work),
        None => false,
    };
    if saved {
        // The name goes once the brush is stored
        shown.settle(|cx, _| cx.keep::<BrushName>().0.clear());
    }
}

/// Runs what the popover asked for; whether the current brush was stored under the typed name
fn run_popover_work(app: &mut TextureCraftApp, work: &PopoverWork) -> bool {
    // Select and Activate of one pick ask for the same apply once
    let mut asked: Vec<(&'static str, Value)> = Vec::new();
    let mut ask = |id: &'static str, params: Value| {
        if !asked.iter().any(|(ran, same)| *ran == id && *same == params) {
            asked.push((id, params));
        }
    };
    for event in &work.events {
        match event {
            PresetEvent::Select { key, .. } | PresetEvent::Activate { key, .. } => match key {
                PresetKey::Builtin(id) => ask("brush.preset.apply", json!({"preset": id})),
                PresetKey::User(name) => ask("brush.preset.apply", json!({"preset": name})),
                PresetKey::Group(_) => {}
            },
            // A failed rename is reported by the command; the row keeps its name
            PresetEvent::Rename { key: PresetKey::User(name), text, .. } => ask("brush.preset.rename", json!({"name": name, "to": text})),
            PresetEvent::Delete(PresetKey::User(name)) => ask("brush.preset.delete", json!({"name": name})),
            _ => {}
        }
    }
    for name in &work.replace {
        ask("brush.preset.store", json!({"name": name, "overwrite": true}));
    }
    for (id, params) in asked {
        app.run(id, params);
    }
    work.save.as_ref().is_some_and(|name| app.run("brush.preset.store", json!({"name": name})).is_some())
}

/// The sRGB text ink the brush pictures are drawn in on their well, so they read in every theme
fn text_tint(ui: &Ui) -> [u8; 3] {
    let ink = ui.visuals().text_color();
    [ink.r(), ink.g(), ink.b()]
}
