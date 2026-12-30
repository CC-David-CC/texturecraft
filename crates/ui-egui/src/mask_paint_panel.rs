//! The paint tools' Grayscale section while a mask is painted: the slot of the gray a stroke lays down

use craft::behavior::IconId;
use craft::ui::contract::{Bind, Props as _, ShowContainer as _, Sizing};
use craft::ui::patterns::presets::PickerField;
use craft::ui::sections::DropAction;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::Session;
use texturecraft_engine::core::{NormalFormat, Source};

use crate::TextureCraftApp;
use crate::fill_material_panel::{shown_color, source_line};
use crate::i18n::{n_, tr};
use crate::mask_source_choice::MaskSourceChoice;
use crate::material_sheet::gray_ramp;
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::tile_picture::TilePicture;

/// The Grayscale section's body: a slot card for one gray, with its ramp under it, or for an image whose gray is
/// painted; the card takes a texture dropped from the shelf
pub(crate) fn grayscale_section(app: &mut TextureCraftApp, ui: &mut Ui) {
    let gray = app.session.tool.mask_value;
    let (current, source) = match &app.session.tool.mask_image {
        Some(name) => (MaskSourceChoice::Image(name.clone()), Source::Image { name: name.clone(), normal_format: NormalFormat::default() }),
        None => (MaskSourceChoice::Uniform, Source::Uniform([gray; 3])),
    };
    let image = app.session.tool.mask_image.is_some();
    let detail = source_line(app, &source);
    let tabs = source_tabs(&app.session, shown_color([gray; 3]));

    let shown = DropAction::new(slot_takes(AssetZone::ImageSlot)).sizing(Sizing::FillWidth).show(ui, |ui, _| {
        resource_picker::show(ui, tr("Grayscale source"), Bind::given(Some(current.clone())), &tabs, &app.thumbs, |picker| {
            let picker = picker.field(PickerField::Card).detail(detail.clone());
            // Only an image can be cleared: clearing returns to the kept uniform gray.
            if image { picker.clear_part(tr("Clear")) } else { picker }
        })
    });

    if let Some(picker) = shown.inner {
        match picker.picked {
            Some(MaskSourceChoice::Import) => {
                let ctx = ui.ctx().clone();
                crate::menus::invoke(app, &ctx, "resource.import");
            }
            Some(MaskSourceChoice::Image(name)) if app.session.tool.mask_image.as_deref() != Some(name.as_str()) => {
                app.run("tool.material", json!({"maskImage": name}));
            }
            Some(MaskSourceChoice::Uniform) if image => {
                app.run("tool.material", json!({"maskImage": null}));
            }
            _ => {}
        }
        if picker.cleared {
            app.run("tool.material", json!({"maskImage": null}));
        }
    }
    if let Some(ShelfDrag { asset: Asset::Texture(name), .. }) = shown.output.dropped {
        app.run("tool.material", json!({"maskImage": name}));
    }

    if !image && let Some(value) = gray_ramp(ui, tr("Grayscale"), gray, 0.0..=1.0) {
        // PLAN: assumed gray_ramp -> Option<(f32, bool)>, the bool being the gesture's merge flag (pt.T13, decision 12)
        let (value, merge) = value;
        app.run("tool.material", json!({"maskValue": value, "merge": merge}));
    }
}

/// The picker's one Resources tab: Textures (Import... first, then the project's images) and Uniform
fn source_tabs(session: &Session, uniform: egui::Color32) -> Vec<PickerTab<MaskSourceChoice>> {
    let textures = ResourcePickerItem::textures(session, MaskSourceChoice::Import, |name| MaskSourceChoice::Image(name.to_owned()));
    let uniform =
        vec![ResourcePickerItem { id: MaskSourceChoice::Uniform, label: tr("Uniform value").to_owned(), caption: None, picture: TilePicture::Swatch(uniform) }];
    let groups =
        [(n_("Textures"), textures), (n_("Uniform"), uniform)].into_iter().map(|(header, items)| PickerGroup { header: Some(tr(header)), items }).collect();
    vec![PickerTab { icon: IconId::new("layout_grid"), name: tr("Resources"), groups }]
}
