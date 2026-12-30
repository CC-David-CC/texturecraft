//! The Alpha section of a paint tool's Properties: the alpha's slot with its picker, its Parameters beside a picture of the shape they make, and the Text band

use std::ops::RangeInclusive;

use craft::behavior::cursor::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, clicked};
use craft::ui::display::PictureSize;
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbSize;
use craft::ui::patterns::presets::PickerField;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::UnitKind;
use craft::ui::sections::{DropAction, HeaderStrength, Section};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Map, Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::core::Channel;
use texturecraft_engine::paint::alpha_params::MAX_ALPHA_CONTRAST;
use texturecraft_engine::paint::{BrushAlpha, BrushSettings, alphas};

use crate::TextureCraftApp;
use crate::alpha_choice::AlphaChoice;
use crate::brush_pictures::BrushPicture;
use crate::i18n::{n_, tr};
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::shelf::{Asset, ShelfDrag};
// PLAN: assumed `shelf_drop::{AssetZone, slot_takes}` (assets-w7, as.A14)
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::thumbs::AppThumbKey;
use crate::tile_picture::TilePicture;

/// Hardness, Roundness and Size X / Y, in percent
const HARDNESS_PERCENT_RANGE: RangeInclusive<f64> = 0.0..=99.9;
const ROUNDNESS_PERCENT_RANGE: RangeInclusive<f64> = 0.0..=100.0;
const ALPHA_SIZE_PERCENT_RANGE: RangeInclusive<f64> = 5.0..=100.0;

/// Turn of the alpha inside the stamp, in degrees
const ALPHA_ROTATION_RANGE: RangeInclusive<f64> = -360.0..=360.0;

/// Rows the text box shows before it scrolls
const TEXT_ROWS: usize = 2;

/// The Alpha section's body: the alpha's slot, its Parameters band and the Text band
pub(crate) fn alpha_section(app: &mut TextureCraftApp, ui: &mut Ui) {
    alpha_slot(app, ui);
    parameters_band(app, ui);
    text_band(app, ui);
}

/// The slot showing the alpha in use; a click opens the picker of shapes, library alphas and images, its clear part goes back to the Round shape, and an alpha or texture dropped on it becomes the alpha
fn alpha_slot(app: &mut TextureCraftApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let current = current_choice(&app.session);
    let tabs = alpha_tabs(&app.session, app.session.tool.brush.hardness);
    let detail = match &current {
        AlphaChoice::Library(_) => tr("Library alpha"),
        AlphaChoice::Image(_) => tr("Imported image"),
        AlphaChoice::Shape(_) | AlphaChoice::Import => tr("Built-in shape"),
    }
    .to_owned();
    // The default Round shape has nothing to clear back to
    let clearable = current != AlphaChoice::Shape(BrushAlpha::default().label());

    let (brush_zone, image_zone) = (slot_takes(AssetZone::Brush), slot_takes(AssetZone::ImageSlot));
    let mut picked = None;
    let mut cleared = false;
    let shown = DropAction::<ShelfDrag>::new(move |drag| brush_zone(drag) || image_zone(drag)).show(ui, |ui, _| {
        // PLAN: assumed as.A15 `show(ui, id, Bind<Option<K>>, &tabs, &thumbs, configure)` (assets-w8)
        let output = resource_picker::show(ui, tr("Alpha source").to_owned(), Bind::given(Some(current.clone())), &tabs, &app.thumbs, |picker| {
            let picker = picker.field(PickerField::Card).detail(detail.clone());
            if clearable { picker.clear_part(tr("Clear").to_owned()) } else { picker }
        });
        picked = output.picked;
        cleared = output.cleared;
    });
    let dropped = shown.output.dropped;

    match picked {
        Some(AlphaChoice::Import) => crate::menus::invoke(app, &ctx, "resource.import"),
        Some(choice) if choice != current_choice(&app.session) => {
            app.run("tool.brush", json!({ "alpha": alpha_value(&choice) }));
        }
        _ => {}
    }
    if cleared {
        app.run("tool.brush", json!({ "alpha": BrushAlpha::default().label() }));
    }
    if let Some(drag) = dropped {
        match &drag.asset {
            Asset::Texture(name) => {
                app.run("tool.brush", json!({ "alpha": { "image": name } }));
            }
            asset => crate::shelf::apply_dropped(app, asset),
        }
    }
}

/// The picker's choice the brush's alpha is
fn current_choice(session: &Session) -> AlphaChoice {
    let brush = &session.tool.brush;
    match (&brush.alpha_image, brush.alpha_library.as_deref().and_then(alphas::find)) {
        (Some(name), _) => AlphaChoice::Image(name.clone()),
        (None, Some(alpha)) => AlphaChoice::Library(alpha.id.as_str()),
        (None, None) => AlphaChoice::Shape(brush.alpha.label()),
    }
}

/// What `tool.brush` takes as `alpha` for `choice`
fn alpha_value(choice: &AlphaChoice) -> Value {
    match choice {
        AlphaChoice::Shape(label) => json!(label),
        AlphaChoice::Library(id) => json!({ "library": id }),
        AlphaChoice::Image(name) => json!({ "image": name }),
        AlphaChoice::Import => Value::Null,
    }
}

/// The picker's one tab: the built-in Shapes at the brush's `hardness`, the library's Alphas in their shelf groups, then Textures with Import... first
fn alpha_tabs(session: &Session, hardness: f32) -> Vec<PickerTab<AlphaChoice>> {
    let shapes = BrushAlpha::ALL
        .into_iter()
        .map(|shape| ResourcePickerItem {
            id: AlphaChoice::Shape(shape.label()),
            label: tr(shape.label()).to_owned(),
            caption: None,
            picture: TilePicture::Shape(shape, hardness),
        })
        .collect();
    let library = alphas::library()
        .iter()
        .map(|alpha| ResourcePickerItem {
            id: AlphaChoice::Library(alpha.id.as_str()),
            label: tr(&alpha.label).to_owned(),
            caption: Some(tr(alpha.category)),
            picture: TilePicture::Alpha(alpha),
        })
        .collect();
    let textures = ResourcePickerItem::textures(session, AlphaChoice::Import, |name| AlphaChoice::Image(name.to_owned()));
    let groups = [(n_("Shapes"), shapes), (n_("Alphas"), library), (n_("Textures"), textures)]
        .into_iter()
        .map(|(header, items)| PickerGroup { header: Some(tr(header)), items })
        .collect();
    vec![PickerTab { icon: IconId::new("contrast"), name: tr("Alphas"), groups }]
}

/// What `tool.brush` takes to put hardness, the shared parameters and the library alpha's options back
fn reset_value(brush: &BrushSettings) -> Value {
    let defaults = BrushSettings::default();
    let params = defaults.alpha_params;
    let mut reset = json!({
        "hardness": defaults.hardness * 100.0, "alphaRoundness": params.roundness * 100.0,
        "alphaSizeX": params.size_x * 100.0, "alphaSizeY": params.size_y * 100.0,
        "alphaRotation": params.rotation, "alphaContrast": params.contrast, "alphaInvert": params.invert,
    });
    for option in library_options(brush) {
        if brush.alpha_library_params.contains_key(&option.control) {
            reset["alphaLibraryParams"][option.control.key()] = Value::Null;
        }
    }
    reset
}

/// The options of the library alpha the brush uses; an image alpha has none
fn library_options(brush: &BrushSettings) -> &'static [alphas::AlphaOption] {
    brush.library_alpha().filter(|_| brush.alpha_image.is_none()).map(|alpha| alpha.options()).unwrap_or_default()
}

/// Hardness and the parameters every alpha shares beside the shape they make; the band's reset puts them all back
fn parameters_band(app: &mut TextureCraftApp, ui: &mut Ui) {
    let defaults = BrushSettings::default();
    let brush = &app.session.tool.brush;
    let changed = brush.hardness != defaults.hardness || brush.alpha_params != defaults.alpha_params || !brush.alpha_library_params.is_empty();
    let mut reset = false;
    let mut edits = Map::new();
    Section::new(tr("Parameters").to_owned())
        .strength(HeaderStrength::Band)
        .controls(|ui, _| {
            let button = IconButton::new(IconId::new("reset")).label(tr("Restore defaults").to_owned()).enabled(changed).show(ui);
            reset = clicked(&button);
        })
        .show(ui, |ui, _| parameter_rows(ui, app, &mut edits));

    if reset {
        let value = reset_value(&app.session.tool.brush);
        app.run("tool.brush", value);
    } else if !edits.is_empty() {
        app.run("tool.brush", Value::Object(edits));
    }
}

/// One slider field over `value`; the edit it made this pass, none when the value stayed. `decimals` is the field's places and its step
fn number(ui: &mut Ui, label: &'static str, value: f64, range: RangeInclusive<f64>, unit: Option<UnitKind>, decimals: usize) -> Option<f64> {
    let step = 10f64.powi(-(decimals as i32));
    let mut field = SliderField::new(tr(label).to_owned(), Bind::given(value), range).step(step).field_decimals(FieldDecimals::Fixed(decimals));
    if let Some(unit) = unit {
        field = field.unit_kind(unit);
    }
    field.show(ui).edit.value().copied().filter(|edited| *edited != value)
}

/// The picture of the alpha beside its sliders, then rotation, contrast, invert and the library alpha's options; only what moved goes into `edits`
fn parameter_rows(ui: &mut Ui, app: &TextureCraftApp, edits: &mut Map<String, Value>) {
    let brush = &app.session.tool.brush;
    let image = brush.alpha_image.as_ref().and_then(|name| app.session.images.get(name));
    // The shape is drawn in the text ink on a well, so it reads in every theme
    let ink = ui.visuals().text_color();
    let tint = [ink.r(), ink.g(), ink.b()];

    // Only the procedural Round shape has a roundness
    let round = brush.alpha == BrushAlpha::Round && brush.alpha_image.is_none() && brush.alpha_library.is_none();
    let percent = |fraction: f32| f64::from(fraction) * 100.0;
    let params = brush.alpha_params;
    let mut moved = Vec::new();
    Row::new().show(ui, |ui, _| {
        // PLAN: assumed `Stack::surface(SurfaceKind)` (ContainerProps::surface) for the well under the picture
        Stack::new().surface(craft::ui::style::SurfaceKind::Well).show(ui, |ui, _| {
            let picture = app.thumbs.picture(tr("Alpha shape").to_owned(), AppThumbKey::brush(BrushPicture::alpha(brush, image, tint), "alpha-sheet"));
            picture.checker(false).extent(PictureSize::Thumb(ThumbSize::Large)).show(ui);
        });
        Stack::new().show(ui, |ui, _| {
            moved.push(("hardness", number(ui, n_("Hardness"), percent(brush.hardness), HARDNESS_PERCENT_RANGE, None, 0)));
            if round {
                moved.push(("alphaRoundness", number(ui, n_("Roundness"), percent(params.roundness), ROUNDNESS_PERCENT_RANGE, None, 0)));
            }
            moved.push(("alphaSizeX", number(ui, n_("Size X"), percent(params.size_x), ALPHA_SIZE_PERCENT_RANGE, None, 0)));
            moved.push(("alphaSizeY", number(ui, n_("Size Y"), percent(params.size_y), ALPHA_SIZE_PERCENT_RANGE, None, 0)));
        });
    });

    moved.push(("alphaRotation", number(ui, n_("Alpha rotation"), f64::from(params.rotation), ALPHA_ROTATION_RANGE, Some(UnitKind::Degrees), 0)));
    moved.push(("alphaContrast", number(ui, n_("Contrast"), f64::from(params.contrast), 1.0..=f64::from(MAX_ALPHA_CONTRAST), None, 2)));
    for (key, edit) in moved {
        if let Some(value) = edit {
            edits.insert(key.into(), json!(value));
        }
    }

    let invert = Checkbox::new(Bind::given(params.invert)).label(tr("Invert").to_owned()).show(ui).events.landed().copied();
    if let Some(invert) = invert.filter(|invert| *invert != params.invert) {
        edits.insert("alphaInvert".into(), json!(invert));
    }

    let mut library_edits = Map::new();
    for option in library_options(brush) {
        let decimals = if option.control.whole_number() { 0 } else { 2 };
        let original = f64::from(option.value(&brush.alpha_library_params));
        let range = f64::from(option.minimum)..=f64::from(option.maximum);
        if let Some(value) = number(ui, option.label, original, range, None, decimals) {
            library_edits.insert(option.control.key().into(), json!(value));
        }
    }
    if !library_edits.is_empty() {
        edits.insert("alphaLibraryParams".into(), Value::Object(library_edits));
    }
}

/// Text drawn in a font, as the brush alpha or a decal (`resource.text`); closed at first, and the installed fonts are read when it first opens
fn text_band(app: &mut TextureCraftApp, ui: &mut Ui) {
    Section::new(tr("Text").to_owned()).strength(HeaderStrength::Band).initially_open(false).show(ui, |ui, _| text_rows(app, ui));
}

/// The text box, its font and style, and the two buttons that make an alpha or a decal of it
fn text_rows(app: &mut TextureCraftApp, ui: &mut Ui) {
    if app.ui.text.fonts.is_empty()
        && let Some(fonts) = app.run("text.fonts", Value::Null)
    {
        let installed = fonts["installed"].as_array().into_iter().flatten().map(|font| {
            let styles = font["styles"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            (font["family"].as_str().unwrap_or_default().to_string(), styles)
        });
        let built_in = fonts["builtIn"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| (name.to_string(), Vec::new()));
        app.ui.text.fonts = installed.chain(built_in).collect();
    }

    // A decal shows the text in the tool's base color; an alpha must stay white
    let color = app.session.tool.values.get(&Channel::BaseColor).copied().unwrap_or([1.0; 3]);
    let text = &mut app.ui.text;
    TextField::new(tr("Text to draw").to_owned(), Bind::bound(&mut text.text)).lines(TEXT_ROWS).placeholder(tr("Text").to_owned()).show(ui);

    // Index 0 is the default font, then the families in the order `text.fonts` lists them
    let family = text.fonts.iter().position(|(family, _)| *family == text.font).map_or(0, |index| index + 1);
    let families: Vec<Entry<usize>> = std::iter::once(Entry::new(0, tr("Default").to_owned()))
        .chain(text.fonts.iter().enumerate().map(|(index, (family, _))| Entry::new(index + 1, family.clone())))
        .collect();
    if let Some(index) = Select::new(tr("Font").to_owned(), Bind::given(family), &families).show(ui).value().copied().filter(|index| *index != family) {
        text.font = if index == 0 { String::new() } else { text.fonts[index - 1].0.clone() };
        text.style = String::new();
    }

    let styles = text.fonts.iter().find(|(family, _)| *family == text.font).map(|(_, styles)| styles.clone()).unwrap_or_default();
    if styles.len() > 1 {
        let style = styles.iter().position(|style| *style == text.style).map_or(0, |index| index + 1);
        let entries: Vec<Entry<usize>> = std::iter::once(Entry::new(0, tr("Default").to_owned()))
            .chain(styles.iter().enumerate().map(|(index, name)| Entry::new(index + 1, name.clone())))
            .collect();
        if let Some(index) = Select::new(tr("Style").to_owned(), Bind::given(style), &entries).show(ui).value().copied().filter(|index| *index != style) {
            text.style = if index == 0 { String::new() } else { styles[index - 1].clone() };
        }
    }

    let mut params =
        json!({"text": text.text, "font": (!text.font.is_empty()).then_some(&text.font), "style": (!text.style.is_empty()).then_some(&text.style)});
    let ready = !text.text.trim().is_empty();
    let alpha = Button::new(tr("Use as brush alpha").to_owned()).icon(IconId::new("contrast")).enabled(ready).show(ui).clicked();
    let decal = Button::new(tr("Place as decal").to_owned()).icon(IconId::new("stamp")).enabled(ready).show(ui).clicked();
    if decal {
        params["color"] = json!(color);
    }
    if (alpha || decal)
        && let Some(name) = app.run("resource.text", params).and_then(|result| result["name"].as_str().map(str::to_string))
    {
        if alpha {
            app.run("tool.brush", json!({"alpha": {"image": name}}));
        } else {
            app.run("layer.add.decal", json!({"image": name}));
        }
    }
}
