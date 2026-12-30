//! A paint tool's Properties page: the tool's header, then one section per `PaintSection` under the panel's jump
//! tabs, and the brush preview band the panel pins over them

use std::cell::RefCell;

use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Picture, PictureSize};
use craft::ui::layout_components::Stack;
use craft::ui::list::ThumbAspect;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{HeaderStrength, JumpSection, JumpTabs, Section};
use craft::ui::style::SurfaceKind;
use egui::{Rect, Ui, pos2, vec2};
use texturecraft_engine::Session;
use texturecraft_engine::core::Channel;
use texturecraft_engine::texel::linear_to_srgb;

use crate::TextureCraftApp;
use crate::brush_pictures::{BrushPicture, StrokeTint};
use crate::i18n::tr;
use crate::paint_section::PaintSection;
use crate::thumbs::{AppThumbKey, SPHERE_DEFAULT_METALLIC, SPHERE_DEFAULT_ROUGHNESS, paint_material_sphere};

/// The base colour the preview shows while the tool paints no Base Color
const PREVIEW_FALLBACK_BASE_COLOR: [f32; 3] = [0.8; 3];

/// Samples a mask's gray is read at across the preview stroke
const STROKE_GRAY_SAMPLES: u32 = 64;

/// The preview sphere's radius as a share of the band's height: room around it inside the band
const SPHERE_HEIGHT_SHARE: f32 = 0.41;

/// The material the preview sphere shows: the arguments of [`paint_material_sphere`]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SphereMaterial {
    /// The linear base colour
    pub base_color: [f32; 3],
    /// Metallic, 0 to 1
    pub metallic: f32,
    /// Roughness, 0 to 1
    pub roughness: f32,
}

/// How the brush preview shows what the tool paints: the stroke's tint, and on content the material sphere
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreviewLook {
    /// The stroke's tint
    pub stroke: StrokeTint,
    /// The sphere's material; `None` while a mask is painted
    pub sphere: Option<SphereMaterial>,
}

impl PreviewLook {
    /// The look of `session`'s tool on a target that is the layer content (`content`) or a mask. Only the channels the
    /// tool paints count: a disabled channel shows its default whatever value it keeps.
    pub(crate) fn of(session: &Session, content: bool) -> Self {
        let tool = &session.tool;
        let channel_value = |channel| if tool.enabled.contains(&channel) { tool.values.get(&channel).copied() } else { None };
        let base_color = channel_value(Channel::BaseColor).unwrap_or(PREVIEW_FALLBACK_BASE_COLOR);

        let stroke = if session.quick_mask.editing {
            // The quick mask stores coverage, independent of the tool's material and mask gray
            StrokeTint::Flat([u8::MAX; 3])
        } else if content {
            StrokeTint::Flat(base_color.map(|linear| (linear_to_srgb(linear) * 255.0 + 0.5) as u8))
        } else {
            // A mask paints gray: an image-backed one is read across the stroke
            let gray = session.mask_gray();
            let samples = (0..STROKE_GRAY_SAMPLES).map(|sample| (gray.at(sample, 0, (STROKE_GRAY_SAMPLES, 1)) * 255.0).round() as u8);
            StrokeTint::MaskGray(samples.collect())
        };

        let sphere = content.then(|| SphereMaterial {
            base_color,
            metallic: channel_value(Channel::Metallic).map_or(SPHERE_DEFAULT_METALLIC, |metallic| metallic[0]),
            roughness: channel_value(Channel::Roughness).map_or(SPHERE_DEFAULT_ROUGHNESS, |roughness| roughness[0]),
        });
        PreviewLook { stroke, sphere }
    }
}

/// The page's sections in order: Stencil for the brush tools it shapes, except while they paint the quick mask;
/// Grayscale in place of Material on a mask. The strip's tabs and the page's sections both come from here.
fn paint_sections(app: &TextureCraftApp) -> Vec<PaintSection> {
    PaintSection::page(crate::viewport::stencil_applies(app), crate::layers_panel::targets_content(app))
}

/// The jump tabs of the tool page, one per section, keyed by the section's title as the page's sections are
pub(crate) fn tool_jump_sections(app: &TextureCraftApp) -> Vec<JumpSection<&'static str>> {
    paint_sections(app).into_iter().map(|section| JumpSection::new(section.title(), section.title(), IconSpec::svg(section.icon()))).collect()
}

/// The tool's header, then each section of the page with its jump target: `jumped` is the section the panel strip's
/// tab click asked for in this pass
pub(crate) fn tool_page(app: &mut TextureCraftApp, ui: &mut Ui, jumped: Option<&'static str>) {
    crate::tool_header::tool_header(app, ui);

    let sections = paint_sections(app);
    let app = RefCell::new(app);
    for section in sections {
        let key = section.title();
        JumpTabs::section(ui, &key, jumped.as_ref(), None, |ui| {
            let header = Section::new(key).id_salt(key).strength(HeaderStrength::Band);
            let header = match section {
                PaintSection::Brush => header.controls(|ui, _| with_app(&app, |app| crate::brush_sheet::presets_button(app, ui))),
                PaintSection::Stencil => header.controls(|ui, _| with_app(&app, |app| crate::stencil_sheet::reset_button(app, ui))),
                PaintSection::Alpha | PaintSection::Material | PaintSection::Grayscale => header,
            };
            header.show(ui, |ui, _| with_app(&app, |app| section_body(section, app, ui)));
        });
    }
}

/// Runs `run` on the app the page's header controls and section bodies share; they run one after the other, never
/// inside each other, so the borrow is always free, and a nested run is a bug that must show
fn with_app(app: &RefCell<&mut TextureCraftApp>, run: impl FnOnce(&mut TextureCraftApp)) {
    run(&mut app.borrow_mut());
}

/// The rows of `section`
fn section_body(section: PaintSection, app: &mut TextureCraftApp, ui: &mut Ui) {
    match section {
        PaintSection::Brush => crate::brush_sheet::brush_section(app, ui),
        PaintSection::Alpha => crate::alpha_sheet::alpha_section(app, ui),
        PaintSection::Stencil => crate::stencil_sheet::stencil_section(app, ui),
        PaintSection::Material => crate::material_sheet::material_section(app, ui),
        PaintSection::Grayscale => crate::mask_paint_panel::grayscale_section(app, ui),
    }
}

/// The brush's stroke in its target's tint on the left half of a band, with the material sphere in the middle of
/// the right half while the layer content is painted
pub(crate) fn brush_preview_band(app: &TextureCraftApp, ui: &mut Ui) {
    let look = PreviewLook::of(&app.session, crate::layers_panel::targets_content(app));
    let brush = &app.session.tool.brush;
    let alpha = brush.alpha_image.as_ref().and_then(|name| app.session.images.get(name));
    // PLAN: assumed `AppThumbKey::brush(picture: BrushPicture, place: &'static str)` (decision 29, assets-w6)
    let stroke = AppThumbKey::brush(BrushPicture::stroke(brush, alpha, look.stroke.clone()), "properties.band");

    Stack::new().surface(SurfaceKind::Canvas).fill_width().show(ui, |ui, _| {
        Picture::painter(tr("Brush preview"), ThumbAspect::SQUARE, |cx, rect| {
            let half_width = rect.width() * 0.5;
            // The store fits the stroke picture inside its cell at the picture's own aspect
            app.thumbs.paint(cx, Rect::from_min_size(rect.min, vec2(half_width, rect.height())), &stroke);
            if let Some(sphere) = look.sphere {
                let center = pos2(rect.left() + half_width * 1.5, rect.center().y);
                paint_material_sphere(&cx.painter, center, rect.height() * SPHERE_HEIGHT_SHARE, sphere.base_color, sphere.metallic, sphere.roughness);
            }
        })
        .extent(PictureSize::Band)
        .show(ui);
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use texturecraft_engine::execute;

    use super::*;

    fn paint_session() -> Session {
        let mut session = texturecraft_engine::sample_session(128, 32).unwrap();
        execute(&mut session, "tool.select", &json!({"tool": "paint"})).unwrap();
        session
    }

    #[test]
    fn the_brush_preview_keeps_its_picture_until_the_paint_colour_changes() {
        let mut session = paint_session();
        let revision = |session: &Session| BrushPicture::stroke(&session.tool.brush, None, PreviewLook::of(session, true).stroke).revision();
        let first = revision(&session);

        execute(&mut session, "tool.material", &json!({"channel": "metallic", "value": 1.0})).unwrap();
        assert_eq!(revision(&session), first, "an edit the stroke does not show keeps its picture");

        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "color": [0.0, 0.0, 1.0]})).unwrap();
        assert_ne!(revision(&session), first, "a new paint colour draws a new picture");
    }

    #[test]
    fn the_brush_preview_ignores_values_of_disabled_channels() {
        let mut session = paint_session();

        for (channel, material) in [
            ("baseColor", json!({"channel": "baseColor", "color": [0.0, 0.0, 1.0]})),
            ("metallic", json!({"channel": "metallic", "value": 1.0})),
            ("roughness", json!({"channel": "roughness", "value": 0.0})),
        ] {
            execute(&mut session, "tool.material", &material).unwrap();
            let enabled = PreviewLook::of(&session, true);

            execute(&mut session, "tool.material", &json!({"channel": channel, "enabled": false})).unwrap();
            let disabled = PreviewLook::of(&session, true);

            assert!(disabled.sphere.is_some() && disabled.sphere != enabled.sphere, "disabling {channel} shows its default on the sphere");
            if channel == "baseColor" {
                assert_ne!(disabled.stroke, enabled.stroke, "disabling base color tints the stroke with the default");
            }

            execute(&mut session, "tool.material", &json!({"channel": channel, "enabled": true})).unwrap();
            assert_eq!(PreviewLook::of(&session, true), enabled, "re-enabling {channel} shows its kept value again");
        }
    }

    #[test]
    fn the_brush_preview_uses_neutral_coverage_while_editing_the_quick_mask() {
        let mut session = paint_session();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "color": [0.0, 0.0, 1.0]})).unwrap();
        let blue = PreviewLook::of(&session, true).stroke;

        execute(&mut session, "viewport.quickMask", &json!({"enabled": true})).unwrap();
        execute(&mut session, "viewport.quickMask.edit", &json!({"editing": true})).unwrap();
        let editing = PreviewLook::of(&session, true);
        assert_ne!(editing.stroke, blue, "editing the quick mask draws coverage, not the blue paint");
        assert!(editing.sphere.is_some(), "the content's material still shows");

        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "color": [1.0, 0.0, 0.0]})).unwrap();
        assert_eq!(PreviewLook::of(&session, true).stroke, editing.stroke, "material changes do not tint the quick mask stroke");

        execute(&mut session, "viewport.quickMask.edit", &json!({"editing": false})).unwrap();
        let red = PreviewLook::of(&session, true).stroke;
        assert_ne!(red, editing.stroke, "leaving the quick mask tints the stroke with the paint colour again");
        assert_ne!(red, blue, "the colour shown is the current one");
    }
}
