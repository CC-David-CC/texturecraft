//! The Output templates tab's plan of the selected template and the pictures of the hovered output map. They live on
//! the app, are made in the logic phase (`update`) and are only read by the tab's views.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use craft::ui::primitives::Revision;
use egui::{Color32, ColorImage};
use serde_json::Value;
use texturecraft_engine::formats::{Dest, MapPreview};

use super::{PlannedOutput, plan_params, planned_outputs, selected};
use crate::TextureCraftApp;

/// Pixels across an output map's hover preview: enough to read the packing, cheap to sample
const PREVIEW_SIDE_PIXELS: u32 = 150;

/// The Output templates tab: the value of `ExportUi::tab` while it shows
const TEMPLATES_TAB: u8 = 1;

/// The plan of the selected template for the current texture set and the hovered output map's pictures, made again
/// together when the template, the window's settings or the document change.
pub(crate) struct MapPreviews {
    /// What the plan and pictures were made for: the hash of the plan params, the project id and the session revision
    key: Option<(u64, u64, u64)>,
    /// The file each output map writes (None: no sources in this texture set), or why the template cannot be planned
    pub(super) plan: Result<Arc<[Option<PlannedOutput>]>, String>,
    /// The pictures of the one output map last hovered
    pub(super) pictures: HashMap<usize, Arc<MapPreviewPictures>>,
    /// The output map whose pictures the view asked for this frame; `update` takes it
    pub(super) wanted: Option<usize>,

    /// The output map whose preview made no picture for this key, so it is not asked for again
    missing: Option<usize>,
}

impl Default for MapPreviews {
    fn default() -> Self {
        MapPreviews { key: None, plan: Ok(Arc::from(Vec::new())), pictures: HashMap::new(), wanted: None, missing: None }
    }
}

impl MapPreviews {
    /// The revision of the pictures: they are made again exactly when the key changes, so it versions the `Picture`s
    /// that show them.
    pub(super) fn revision(&self) -> Revision {
        Revision::of(&self.key)
    }

    /// Whether output map `index` writes a file whose pictures are not made yet: the view asks for a frame after
    /// wanting them only then.
    pub(super) fn waits_for(&self, index: usize) -> bool {
        let writes = self.plan.as_ref().is_ok_and(|plan| plan.get(index).is_some_and(Option::is_some));
        writes && !self.pictures.contains_key(&index) && self.missing != Some(index)
    }
}

/// An output map's file, small, then each of its channels in grey, as images for `Picture`s
pub(crate) struct MapPreviewPictures {
    pub(super) file: Arc<ColorImage>,
    /// Empty for a one-channel file, whose picture is its channel
    pub(super) channels: Vec<(Dest, Arc<ColorImage>)>,
    /// Height over width
    pub(super) aspect: f32,
}

impl MapPreviewPictures {
    /// The pictures of `preview`
    pub(super) fn new(preview: &MapPreview) -> MapPreviewPictures {
        let size = [preview.width as usize, preview.height as usize];
        let pixel_count = size[0] * size[1];
        let count = preview.channels.len().max(1);
        let value = |pixel: usize, channel: usize| preview.pixels.get(pixel * count + channel).copied().unwrap_or(0);

        // Keep alpha separate so the file preview shows the stored colour
        let color = preview.channels.starts_with(&[Dest::R, Dest::G, Dest::B]);
        let pixels: Vec<_> = (0..pixel_count)
            .map(|pixel| if color { Color32::from_rgb(value(pixel, 0), value(pixel, 1), value(pixel, 2)) } else { Color32::from_gray(value(pixel, 0)) })
            .collect();
        let grayscale = !color || pixels.iter().all(|pixel| pixel.r() == pixel.g() && pixel.g() == pixel.b());
        let file = Arc::new(ColorImage::new(size, pixels));

        // A gray file picture also stands for each of its colour channels
        let channels = if preview.channels.len() > 1 {
            let channel = |(channel_index, dest): (usize, &Dest)| {
                if grayscale && *dest != Dest::A {
                    return (*dest, Arc::clone(&file));
                }

                let image = ColorImage::from_gray_iter(size, (0..pixel_count).map(|pixel| value(pixel, channel_index)));
                (*dest, Arc::new(image))
            };
            preview.channels.iter().enumerate().map(channel).collect()
        } else {
            Vec::new()
        };

        MapPreviewPictures { file, channels, aspect: preview.height as f32 / preview.width.max(1) as f32 }
    }
}

/// The plan params' hash with the document they plan: the key the plan and pictures are made for
fn key(app: &TextureCraftApp, params: &Value) -> (u64, u64, u64) {
    let mut hasher = DefaultHasher::new();
    params.hash(&mut hasher);
    (hasher.finish(), app.session.project_id, app.session.revision)
}

/// Once per frame, before the UI: while Output templates shows a template, keep its plan for the current key and make
/// the wanted output map's pictures, holding only that map's; otherwise release everything. A closed window (Cancel,
/// Escape, the title bar) and another tab are the same state here, so no way of leaving keeps pictures.
pub(crate) fn update(app: &mut TextureCraftApp) {
    let wanted = app.export_previews.wanted.take();
    let showing = app.ui.windows.export && app.ui.export.tab == TEMPLATES_TAB;
    let preset = if showing { app.ui.export.draft.clone().or_else(|| selected(app)) } else { None };
    let Some(preset) = preset else {
        app.export_previews = MapPreviews::default();
        return;
    };

    let params = match plan_params(app, &preset) {
        Ok(params) => params,
        Err(error) => {
            app.export_previews = MapPreviews { plan: Err(error), ..MapPreviews::default() };
            return;
        }
    };
    let key = key(app, &params);
    if app.export_previews.key != Some(key) {
        let plan = planned_outputs(app, &params).map(Arc::from);
        app.export_previews = MapPreviews { key: Some(key), plan, ..MapPreviews::default() };
    }

    let Some(index) = wanted.filter(|&index| app.export_previews.waits_for(index)) else { return };
    let preview = app.session.export_preview(&params, index, PREVIEW_SIDE_PIXELS).ok().flatten();
    let previews = &mut app.export_previews;
    previews.pictures.clear();
    match preview {
        Some(preview) => {
            previews.pictures.insert(index, Arc::new(MapPreviewPictures::new(&preview)));
        }
        None => previews.missing = Some(index),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_releases_the_plan_and_pictures_when_the_tab_or_window_leaves() {
        use egui_kittest::Harness;

        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        let app = harness.state_mut();
        let show_templates = |app: &mut TextureCraftApp| {
            app.ui.windows.export = true;
            app.ui.export.tab = TEMPLATES_TAB;
            app.ui.export.preset = "Unreal Engine (Packed)".into();
        };
        // The first two output maps that write a file, from the plan `update` makes
        let filed = |app: &mut TextureCraftApp| {
            show_templates(app);
            update(app);
            let plan = app.export_previews.plan.clone().unwrap();
            plan.iter().enumerate().filter_map(|(index, planned)| planned.as_ref().map(|_| index)).take(2).collect::<Vec<_>>()
        };
        let hover = |app: &mut TextureCraftApp, index: usize| {
            app.export_previews.wanted = Some(index);
            update(app);
        };

        let maps = filed(app);
        assert_eq!(maps.len(), 2, "the sample's template writes two files at least");
        hover(app, maps[0]);
        assert!(app.export_previews.pictures.contains_key(&maps[0]), "the hovered map's pictures are made");

        hover(app, maps[1]);
        assert!(app.export_previews.pictures.len() <= 1, "only the hovered map's pictures are held");
        assert!(!app.export_previews.pictures.contains_key(&maps[0]), "the map hovered before lets its pictures go");

        app.ui.export.tab = 0;
        update(app);
        assert!(app.export_previews.pictures.is_empty(), "another tab releases the pictures");
        assert!(app.export_previews.plan.as_ref().is_ok_and(|plan| plan.is_empty()), "another tab releases the plan");

        filed(app);
        hover(app, maps[0]);
        assert!(!app.export_previews.pictures.is_empty(), "the pictures are made again on the tab");
        app.ui.windows.export = false;
        update(app);
        assert!(app.export_previews.pictures.is_empty(), "a closed window releases the pictures");
        assert!(app.export_previews.plan.as_ref().is_ok_and(|plan| plan.is_empty()), "a closed window releases the plan");
    }
}
