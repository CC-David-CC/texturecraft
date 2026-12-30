//! Display Settings' Environment Map: a slot that names the environment, takes an image dropped from the Assets panel, and opens a searchable grid of environment thumbnails

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, MemoKey, MemoProps, Props as _, Show as _, ShowContainer as _};
use craft::ui::patterns::presets::{PickerField, PresetFns, PresetPicker, PresetRow, PresetSource, ThumbInfo};
use craft::ui::primitives::ContentPainterCx;
use craft::ui::runtime::env::Env;
use craft::ui::sections::DropAction;
use egui::{Rect, Ui};
use texturecraft_engine::core::project::{DisplaySettings, ENV_RESOURCE_PREFIX};
use texturecraft_render::ibl::ENVIRONMENTS;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::shelf::{Asset, ShelfDrag};
use crate::shelf_drop::{AssetZone, slot_takes};
use crate::shelf_preview::ShelfPreview;
use crate::thumbs::{AppThumbKey, Thumbs};

/// One row of a picker over pictures: the key the pick reports, the name shown and the thumbnail's key
pub(crate) struct PictureRow {
    /// What the pick reports
    pub(crate) key: String,
    /// The name shown under the thumbnail and read by a screen reader
    pub(crate) label: String,
    /// The thumbnail's key in the app's thumbnail store
    pub(crate) picture: AppThumbKey,
}

/// The inputs of a `PresetSource` whose rows are named pictures: the rows and the store that paints them. The one place
/// that turns pictures into preset rows, for the environment slot and the view mode picker's image list.
pub(crate) struct PictureRows<'a> {
    /// The app's thumbnail store, which paints each row's thumbnail
    pub(crate) thumbs: &'a Thumbs,
    /// The rows in the order shown
    pub(crate) rows: Vec<PictureRow>,
}

impl MemoProps for PictureRows<'_> {
    fn key(&self, key: &mut MemoKey) {
        self.rows.len().key(key);
        for row in &self.rows {
            row.key.key(key);
            row.label.key(key);
            row.picture.key(key);
        }
    }
}

impl<'a> PictureRows<'a> {
    /// The preset source over `self`, painting each thumbnail through the store
    pub(crate) fn source(self) -> PresetSource<'a, String> {
        PresetSource::new(self, PresetFns::new(Self::preset_rows).thumb(Self::paint_thumb))
    }

    fn preset_rows(&self, _: &Env) -> Vec<PresetRow<String>> {
        self.rows.iter().map(|row| PresetRow::item(row.key.clone(), row.label.clone(), 0)).collect()
    }

    fn paint_thumb(&self, cx: &ContentPainterCx<'_>, rect: Rect, info: ThumbInfo<'_, String>) {
        if let Some(row) = self.rows.iter().find(|row| &row.key == info.key) {
            let _ = self.thumbs.paint(cx, rect, &row.picture);
        }
    }
}

/// The slot and its picker; true when Import HDR was picked. A pick or a dropped image writes `display.environment`,
/// which the page applies as `display.set`.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, display: &mut DisplaySettings) -> bool {
    let mut rows: Vec<PictureRow> = ENVIRONMENTS
        .into_iter()
        .map(|name| PictureRow { key: name.to_owned(), label: name.to_owned(), picture: AppThumbKey::shelf(ShelfPreview::Environment(name)) })
        .collect();
    let mut hdrs: Vec<&String> = app.session.images.iter().filter(|(_, image)| !image.srgb).map(|(name, _)| name).collect();
    hdrs.sort();
    for name in hdrs {
        if let Some(image) = app.session.images.get(name) {
            rows.push(PictureRow {
                key: format!("{ENV_RESOURCE_PREFIX}{name}"),
                label: name.clone(),
                picture: AppThumbKey::shelf(ShelfPreview::Image(name.clone(), image.clone())),
            });
        }
    }
    let source = PictureRows { thumbs: &app.thumbs, rows }.source();

    let shown = display.environment_resource().unwrap_or(&display.environment).to_owned();
    let held = display.environment.clone();
    let mut import_hdr = false;
    let mut picked = None;

    // The slot lights up only for an image the project still holds
    let loaded: std::collections::HashSet<String> = app.session.images.keys().cloned().collect();
    let takes = slot_takes(AssetZone::ImageSlot);
    let accepts = move |drag: &ShelfDrag| takes(drag) && matches!(&drag.asset, Asset::Texture(name) if loaded.contains(name));
    let slot = DropAction::<ShelfDrag>::new(accepts).show(ui, |ui, _| {
        let out = PresetPicker::new(tr("Environment Map"), Bind::given(Some(held.clone())), &source, Bind::kept())
            .field(PickerField::Name)
            .search(true)
            .placeholder(shown.clone())
            .tooltip(shown.clone())
            .tools(|ui| {
                let import = Button::new(tr("Import HDR...")).tooltip(tr("Use an equirectangular .hdr or .exr image as the environment")).show(ui);
                import_hdr |= import.clicked();
            })
            .show(ui);
        picked = out.picked;
    });

    // An image dragged from the Assets panel becomes the environment
    if let Some(drag) = slot.output.dropped
        && let Asset::Texture(name) = drag.asset
    {
        picked = Some(format!("{ENV_RESOURCE_PREFIX}{name}"));
    }
    if let Some(environment) = picked {
        display.environment = environment;
    }
    import_hdr
}
