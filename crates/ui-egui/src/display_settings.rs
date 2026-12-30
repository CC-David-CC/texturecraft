//! The Display Settings panel: the view mode, then environment, camera, post effect and viewer settings as sections a tab strip jumps between

use std::ops::RangeInclusive;

use craft::behavior::IconId;
use craft::theme::Srgba;
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::choice::{Checkbox, Segmented, Swatch};
use craft::ui::contract::{Bind, BodyCx, Entry, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::UnitKind;
use craft::ui::sections::{JumpSection, JumpTabs, Section};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::ViewMode;
use texturecraft_engine::camera_cmds::DEFAULT_CAMERA;
use texturecraft_engine::core::ToneMapping;
use texturecraft_engine::core::project::{DisplaySettings, EnvAlignment, ShadowMode};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::project_form::NOT_AVAILABLE;

/// The page's sections, in the reference's tab order
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Part {
    Environment,
    Camera,
    PostEffects,
    Render,
    Visualization,
}

/// The tabs of the page: each section's title and icon
fn sections() -> [JumpSection<Part>; 5] {
    let section = |key, title: &'static str, icon: &'static str| JumpSection::new(key, tr(title), IconId::new(icon).into());
    [
        section(Part::Environment, "Environment settings", "mountains"),
        section(Part::Camera, "Camera settings", "video_camera"),
        section(Part::PostEffects, "Post effects", "function"),
        section(Part::Render, "Render settings", "cube"),
        section(Part::Visualization, "Visualization settings", "checkerboard"),
    ]
}

/// What the greyed wireframe color shows: the 3D wireframe's gray; the color is not settable yet
const WIREFRAME_COLOR_SHOWN: Srgba = Srgba { r: 89.0 / 255.0, g: 89.0 / 255.0, b: 89.0 / 255.0, a: 1.0 };

/// The Display Settings panel's strip, pinned above its body: the view mode and the section tabs. `cx` is the dock
/// group's context, whose scroll is the body's; the result is the section a tab click asked for, which the body reveals.
pub(crate) fn strip(app: &mut TextureCraftApp, ui: &mut Ui, cx: &BodyCx<'_>) -> Option<Part> {
    crate::view_mode_picker::show(app, ui);
    JumpTabs::new(&sections()).shows(craft::ui::tabs::TabShows::Icon).show_in_strip(ui, cx).jumped
}

/// The Display Settings panel body (a dock tab or rail popup), which the dock group scrolls; `jumped` is the section the
/// strip's tab click asked for in this pass
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui, jumped: Option<&Part>) {
    let mut import_hdr = false;
    page_section(ui, Part::Environment, "Environment settings", jumped, |ui| import_hdr |= environment(app, ui));
    page_section(ui, Part::Camera, "Camera settings", jumped, |ui| camera(app, ui));
    // The Post effects section is its own caption: it folds and carries the reset
    let _ = JumpTabs::section(ui, &Part::PostEffects, jumped, None, |ui| post_effects(app, ui));
    page_section(ui, Part::Render, "Render settings", jumped, |ui| render_settings(app, ui));
    page_section(ui, Part::Visualization, "Visualization settings", jumped, |ui| visualization(app, ui));

    if import_hdr {
        let ctx = ui.ctx().clone();
        crate::web_files::import_environment(app, &ctx);
    }
}

/// One section of the page under its caption and as a jump target of the tab strip; the framework sizes it while it is out of view
fn page_section(ui: &mut Ui, key: Part, title: &'static str, jumped: Option<&Part>, mut rows: impl FnMut(&mut Ui)) {
    let _ = JumpTabs::section(ui, &key, jumped, None, |ui| {
        let _ = Section::fixed(tr(title)).quiet_header().show(ui, |ui, _| rows(ui));
    });
}

/// Sets one display field (or a few) through `display.set`, which relights the layers the environment lights and
/// marks the view for a redraw
fn set(app: &mut TextureCraftApp, params: Value) {
    app.run("display.set", params);
}

/// The tooltip of a row that cannot work yet, shown while it is disabled
fn unavailable() -> TooltipSpec {
    TooltipSpec::new(tr(NOT_AVAILABLE)).disabled_text(tr(NOT_AVAILABLE))
}

/// A slider row over `shown`: the edited value, if the pass edited it. The value is stored as `f32` and edited as `f64`,
/// so only an edit event's value goes back.
fn slider(ui: &mut Ui, label: &'static str, shown: f32, range: RangeInclusive<f64>, decimals: usize, enabled: bool, tip: Option<&'static str>) -> Option<f32> {
    let mut value = f64::from(shown);
    let mut field =
        SliderField::new(tr(label), Bind::bound(&mut value), range).typed_decimals(decimals).field_decimals(FieldDecimals::Fixed(decimals)).enabled(enabled);
    if let Some(tip) = tip {
        field = field.tooltip(tr(tip));
    }
    field.show(ui).value().map(|edited| *edited as f32)
}

/// A percent row over a fraction (0..1) shown as 0..100: the edited fraction
fn percent(ui: &mut Ui, label: &'static str, fraction: f32, enabled: bool) -> Option<f32> {
    let mut value = f64::from(fraction) * 100.0;
    let out = SliderField::new(tr(label), Bind::bound(&mut value), 0.0..=100.0)
        .unit_kind(UnitKind::Percent)
        .typed_decimals(0)
        .field_decimals(FieldDecimals::Fixed(0))
        .enabled(enabled)
        .show(ui);
    out.value().map(|edited| (*edited / 100.0).clamp(0.0, 1.0) as f32)
}

/// A check box row: the edited state
fn checkbox(ui: &mut Ui, label: &'static str, on: bool, enabled: bool, tip: Option<&'static str>) -> Option<bool> {
    let mut check = Checkbox::new(Bind::given(on)).label(tr(label)).enabled(enabled);
    if let Some(tip) = tip {
        check = check.tooltip(tr(tip));
    }
    check.show(ui).value().copied()
}

/// A choice row over `entries`: the picked value
fn choice<T: craft::behavior::Value + 'static>(ui: &mut Ui, label: &'static str, current: T, entries: &[Entry<T>], enabled: bool) -> Option<T> {
    Select::new(tr(label), Bind::given(current), entries).enabled(enabled).show(ui).events.committed().cloned()
}

/// Environment and Shadows, greyed while a mesh map shows (it ignores lighting); true when Import HDR was picked
fn environment(app: &mut TextureCraftApp, ui: &mut Ui) -> bool {
    let display = app.session.doc.project.display.clone();
    let enabled = !matches!(app.session.view, ViewMode::MeshMap(_));
    let mut import_hdr = false;
    let _ = Stack::new().enabled(enabled).show(ui, |ui, _| {
        let _ = Section::fixed(tr("Environment")).show(ui, |ui, _| {
            let mut picked = display.clone();
            import_hdr = crate::environment_picker::show(app, ui, &mut picked);
            if picked.environment != display.environment {
                set(app, json!({"environment": picked.environment}));
            }

            let _ = Checkbox::new(Bind::given(false)).label(tr("Override environment map color space")).enabled(false).tooltip(unavailable()).show(ui);
            let auto = [Entry::new(0_u8, tr("Auto").to_owned())];
            let _ = Select::new(tr("Environment map color space"), Bind::given(0_u8), &auto).enabled(false).tooltip(unavailable()).show(ui);

            if let Some(opacity) = percent(ui, "Environment Opacity", display.env_opacity, true) {
                set(app, json!({"opacity": opacity}));
            }
            if let Some(exposure) = slider(ui, "Environment Exposure (EV)", display.env_exposure, -10.0..=10.0, 2, true, None) {
                set(app, json!({"exposure": exposure}));
            }
            if let Some(blur) = percent(ui, "Environment Blur", display.env_blur, true) {
                set(app, json!({"blur": blur}));
            }
            if let Some(rotation) = slider(ui, "Environment Rotation", display.env_rotation, 0.0..=360.0, 0, true, None) {
                set(app, json!({"rotation": rotation}));
            }
            let alignments: Vec<Entry<EnvAlignment>> =
                EnvAlignment::ALL.into_iter().map(|alignment| Entry::new(alignment, tr(alignment.label()).to_owned())).collect();
            if let Some(alignment) = choice(ui, "Environment Alignment", display.env_alignment, &alignments, true) {
                set(app, json!({"alignment": alignment.id()}));
            }
        });

        // The check box inside is named "Cast shadows" too, so the group takes a name of its own
        let _ = Section::fixed(tr("Cast shadows")).description(tr("Cast shadows settings")).show(ui, |ui, _| {
            if let Some(on) = checkbox(ui, "Cast shadows", display.shadows, true, Some("Key light (shadow-casting light, direct only)")) {
                set(app, json!({"shadows": on}));
            }
            // The shadow settings work only while shadows are on
            let modes: Vec<Entry<ShadowMode>> = ShadowMode::ALL.into_iter().map(|mode| Entry::new(mode, tr(mode.label()).to_owned())).collect();
            if let Some(mode) = choice(ui, "Computation mode", display.shadow_mode, &modes, display.shadows) {
                set(app, json!({"shadowMode": mode.id()}));
            }
            if let Some(opacity) = percent(ui, "Shadows opacity", display.shadow_opacity, display.shadows) {
                set(app, json!({"shadowOpacity": opacity}));
            }
        });
    });
    import_hdr
}

/// The camera preset and its restore, the lens, the saved cameras and depth of field
fn camera(app: &mut TextureCraftApp, ui: &mut Ui) {
    let display = app.session.doc.project.display.clone();
    let current = texturecraft_engine::camera_cmds::current(&app.session);
    let mut presets = vec![Entry::new(None, tr(DEFAULT_CAMERA).to_owned())];
    presets.extend(app.session.doc.project.cameras.iter().enumerate().map(|(index, camera)| Entry::new(Some(index), camera.name.clone())));
    let (mut picked, mut restore) = (None, false);
    let _ = Row::new().show(ui, |ui, _| {
        picked = choice(ui, "Preset", current, &presets, true);
        // Back to the preset's own view, after orbiting away from it
        restore |= Button::new(tr("Restore")).tooltip(tr("Return to the preset's view")).show(ui).clicked();
    });
    if let Some(picked) = picked {
        app.run("camera.select", picked.map_or_else(|| json!({}), |index| json!({"index": index})));
    }
    if restore {
        app.run("camera.select", current.map_or_else(|| json!({}), |index| json!({"index": index})));
    }

    if let Some(fov) = slider(ui, "Field of view (deg)", display.fov, 5.0..=120.0, 0, true, None) {
        // A running camera glide takes the edited value too (`settle_camera_glide`), so it does not end on the old one
        set(app, json!({"fov": fov}));
    }
    if let Some(ortho) = checkbox(ui, "Orthographic", app.session.camera.ortho, true, None) {
        app.run("camera.set", json!({"ortho": ortho}));
    }
    let tones = [Entry::new(ToneMapping::Linear, tr("Linear").to_owned()), Entry::new(ToneMapping::AcesFilmic, tr("ACES filmic").to_owned())];
    if let Some(tone) = choice(ui, "Tone mapping", display.tone_mapping, &tones, true) {
        let id = match tone {
            ToneMapping::Linear => "linear",
            ToneMapping::AcesFilmic => "aces",
        };
        set(app, json!({"toneMapping": id}));
    }
    cameras(app, ui);

    let _ = Section::fixed(tr("Depth of field")).show(ui, |ui, _| {
        if let Some(on) = checkbox(ui, "Depth of field (viewport and Rendering mode)", display.dof.enabled, true, None) {
            set(app, json!({"dof": {"enabled": on}}));
        }
        // Focus distance's range follows the orbit distance each pass: an input, not carried state
        let far = f64::from((app.session.camera.distance * 4.0).max(display.dof.focus_distance));
        let on = display.dof.enabled;
        let tip = "Depth of the sharp plane along the view (0: the orbit center)";
        if let Some(distance) = slider(ui, "Focus distance", display.dof.focus_distance, 0.0..=far, 2, on, Some(tip)) {
            set(app, json!({"dof": {"focusDistance": distance}}));
        }
        let tip = "Lens size: how quickly things blur away from the focus distance";
        if let Some(aperture) = slider(ui, "Aperture", display.dof.aperture, 0.0..=1.0, 3, on, Some(tip)) {
            set(app, json!({"dof": {"aperture": aperture}}));
        }
        let mut picking = app.picking_focus_distance;
        let out = ToggleButton::new(tr("Pick focus in the viewport"), Bind::bound(&mut picking)).icon(IconId::new("sampler")).enabled(on).show(ui);
        if let Some(now) = out.edit.value() {
            app.picking_focus_distance = *now;
        }
    });
}

/// The camera list: view, rename or delete saved and imported cameras, save the current view
fn cameras(app: &mut TextureCraftApp, ui: &mut Ui) {
    let current = texturecraft_engine::camera_cmds::current(&app.session);
    let names: Vec<String> = app.session.doc.project.cameras.iter().map(|camera| camera.name.clone()).collect();
    let (mut viewed, mut removed, mut renamed) = (None, None, Vec::new());
    for (index, name) in names.iter().enumerate() {
        let _ = Row::new().show(ui, |ui, _| {
            if IconButton::new(IconId::new("video_camera")).label(tr("View through this camera")).selected(current == Some(index)).show(ui).clicked() {
                viewed = Some(index);
            }
            // The field keeps an in-progress name until it commits (Enter or leaving it): the name goes in as a given
            // value, so the typing run is the field's own until the commit comes out
            let field = TextField::new(format!("{} {}", tr("Camera name"), index + 1), Bind::given(name.clone())).show(ui);
            if let Some(committed) = field.events.committed() {
                renamed.push((index, committed.trim().to_owned()));
            }
            if IconButton::new(IconId::new("trash")).label(tr("Delete this camera")).show(ui).clicked() && removed.is_none() {
                removed = Some(index);
            }
        });
    }

    if let Some(index) = viewed {
        app.run("camera.select", json!({"index": index}));
    }
    // A rename commits before a deletion in the same pass shifts the rows it names
    for (index, to) in renamed {
        if !to.is_empty() && names.get(index).is_some_and(|name| *name != to) {
            app.run("camera.rename", json!({"index": index, "to": to}));
        }
    }
    if let Some(index) = removed {
        app.run("camera.remove", json!({"index": index}));
    }

    if Button::new(tr("Save view as camera")).icon(IconId::new("plus")).show(ui).clicked() {
        app.run("camera.add", json!({}));
    }
}

/// The post effects switch and amounts, with a reset on their header
fn post_effects(app: &mut TextureCraftApp, ui: &mut Ui) {
    // The switch gates all four amounts (the engine has one switch for the group); each amount 0 leaves that effect out
    let display = app.session.doc.project.display.clone();
    let fields = |d: &DisplaySettings| (d.post_effects, d.bloom, d.vignette, d.sharpen, d.grain);
    let defaults = DisplaySettings::default();
    let changed = fields(&display) != fields(&defaults);
    let mut reset = false;
    let _ = Section::new(tr("Post effects"))
        .initially_open(false)
        .controls(|ui, _| {
            reset = IconButton::new(IconId::new("reset")).label(tr("Post effects: Reset to defaults")).enabled(changed).show(ui).clicked();
        })
        .show(ui, |ui, _| {
            if let Some(on) = checkbox(ui, "Post effects (viewport and Rendering mode)", display.post_effects, true, None) {
                set(app, json!({"postEffects": on}));
            }
            let on = display.post_effects;
            if let Some(glow) = slider(ui, "Glow", display.bloom, 0.0..=1.0, 2, on, Some("Bright areas bleed light into their surroundings")) {
                set(app, json!({"bloom": glow}));
            }
            if let Some(vignette) = slider(ui, "Vignette", display.vignette, 0.0..=1.0, 2, on, Some("Darkens the corners of the view")) {
                set(app, json!({"vignette": vignette}));
            }
            if let Some(sharpen) = slider(ui, "Sharpen", display.sharpen, 0.0..=1.0, 2, on, Some("Brings out fine detail")) {
                set(app, json!({"sharpen": sharpen}));
            }
            if let Some(grain) = slider(ui, "Film grain", display.grain, 0.0..=1.0, 2, on, Some("Adds fine noise over the view")) {
                set(app, json!({"grain": grain}));
            }
        });
    if reset {
        let (post_effects, bloom, vignette, sharpen, grain) = fields(&defaults);
        set(app, json!({"postEffects": post_effects, "bloom": bloom, "vignette": vignette, "sharpen": sharpen, "grain": grain}));
    }
}

/// Temporal anti-aliasing and the viewport texture resolution (an app setting, not the project's)
fn render_settings(app: &mut TextureCraftApp, ui: &mut Ui) {
    let taa = app.session.doc.project.display.taa;
    if let Some(on) = checkbox(ui, "Temporal anti-aliasing (refines the 3D view while it is still)", taa, true, None) {
        set(app, json!({"taa": on}));
    }
    let resolutions = [Entry::new(0_u8, tr("Full").to_owned()), Entry::new(1_u8, tr("Half").to_owned()), Entry::new(2_u8, tr("Quarter").to_owned())];
    let tip = "Size of the textures the viewport shows: lower uses less GPU memory with large texture sets. Painting and export keep full resolution.";
    let out = Segmented::new(tr("Texture resolution"), Bind::given(app.ui.prefs.viewport_texture), &resolutions).tooltip(tr(tip)).show(ui);
    if let Some(picked) = out.events.committed() {
        app.ui.prefs.viewport_texture = *picked;
    }
}

/// The mesh wireframe and the single-channel views
fn visualization(app: &mut TextureCraftApp, ui: &mut Ui) {
    let _ = Section::fixed(tr("Mesh wireframe")).show(ui, |ui, _| {
        // One switch for the mesh edges in the 3D view and the UV edges in the 2D view
        if let Some(on) = checkbox(ui, "Show mesh wireframe", app.ui.mesh_wireframe, true, None) {
            app.ui.mesh_wireframe = on;
        }
        let _ = Swatch::new(tr("Wireframe color"), WIREFRAME_COLOR_SHOWN).enabled(false).tooltip(unavailable()).show(ui);
        if let Some(opacity) = slider(ui, "Wireframe opacity", app.ui.wireframe_opacity, 0.0..=100.0, 0, true, None) {
            app.ui.wireframe_opacity = opacity;
        }
    });
    let solo_unlit = app.session.doc.project.display.solo_unlit;
    if let Some(on) = checkbox(ui, "Display solo view without lighting (unlit)", solo_unlit, true, None) {
        set(app, json!({"soloUnlit": on}));
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    fn display_harness() -> Harness<'static, TextureCraftApp> {
        let session = texturecraft_engine::sample_session(128, 32).unwrap();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1600.0, 1200.0))
            .with_step_dt(0.01)
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));
        harness.state_mut().ui.prefs.language = "en".into();
        // Display sits in the icon column: it shows in its flyout, as Window ▸ Display Settings opens it
        crate::docking::open_panel(harness.state_mut(), crate::docking::Panel::Display);
        harness.run_steps(4);
        harness.get_by_role_and_label(egui::Role::Tab, "Camera settings").click();
        harness.run_steps(25);
        harness
    }

    /// Focuses the slider field named `label` and presses `key` on it
    fn press_on(harness: &mut Harness<'static, TextureCraftApp>, label: &str, key: egui::Key) {
        harness.get_by_role_and_label(egui::Role::Slider, label).focus();
        harness.run_steps(2);
        harness.key_press(key);
        harness.run_steps(3);
    }

    #[test]
    fn feedback_editing_fov_during_a_glide_keeps_the_new_value() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut harness = display_harness();
        let app = harness.state_mut();
        app.run("camera.set", json!({"yaw": 70, "pitch": 30})).unwrap();
        app.run("camera.view.front", json!({})).unwrap();
        assert!(app.camera_glide.is_some());

        press_on(&mut harness, "Field of view (deg)", egui::Key::End);
        let edited = harness.state().session.doc.project.display.fov;
        assert_ne!(edited, DisplaySettings::default().fov, "the slider changed");
        harness.run_steps(40);

        let camera = harness.state().session.camera;
        assert_eq!(camera.fov, edited, "the finished glide keeps the edited FOV");
        assert!(camera.yaw.abs() < 1e-5, "the glide reaches the front view");
    }

    #[test]
    fn feedback_deleting_an_earlier_camera_keeps_the_later_rename() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut harness = display_harness();
        for name in ["First", "Second", "Third"] {
            harness.state_mut().run("camera.add", json!({"name": name})).unwrap();
        }
        harness.run_steps(4);

        let second = harness.get_all_by_role(egui::Role::TextInput).find(|node| node.value().as_deref() == Some("Second")).unwrap();
        second.click();
        harness.run_steps(2);
        harness.event(egui::Event::Text("Edited".into()));
        harness.run_steps(2);
        let edited = harness.get_all_by_role(egui::Role::TextInput).find_map(|node| node.value().filter(|text| text.contains("Edited"))).unwrap();
        // Delete the earlier row while the rename is in progress: the click takes the focus to the delete button, so
        // the field commits its rename in the same pass that the deletion shifts the rows. The harness runs a frame
        // per queued event, so no second event can join that pass.
        harness
            .get_all_by_role_and_label(egui::Role::Button, "Delete this camera")
            .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap()
            .click_accesskit();
        for _ in 0..4 {
            harness.step();
        }

        let names: Vec<_> = harness.state().session.doc.project.cameras.iter().map(|camera| camera.name.as_str()).collect();
        assert_eq!(names, [edited.as_str(), "Third"]);
    }

    /// The panel's turned environment composites the layers Baked Lighting Environment lights
    /// again, as `display.set` does: the CPU material keeps the old light otherwise
    #[test]
    fn a_turned_environment_on_the_panel_relights_the_layers_lit_by_it() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut harness = display_harness();
        let app = harness.state_mut();
        app.run("layer.add.fill", json!({})).unwrap();
        app.run("effect.add.filter", json!({"target": "content", "filter": "bakedLightingEnvironment"})).unwrap();
        let revisions = |app: &TextureCraftApp| app.session.caches.iter().map(|cache| cache.material_revision).collect::<Vec<_>>();
        let before = revisions(app);

        let rotation = app.session.doc.project.display.env_rotation;
        harness.get_by_role_and_label(egui::Role::Tab, "Environment settings").click();
        harness.run_steps(25);
        press_on(&mut harness, "Environment Rotation", egui::Key::End);
        let app = harness.state();
        assert_ne!(app.session.doc.project.display.env_rotation, rotation, "the panel turned the environment");

        // Only the set holding the lit layer composites again
        let (after, lit) = (revisions(app), app.session.ts());
        let changed: Vec<usize> = before.iter().zip(&after).enumerate().filter(|(_, (before, after))| before != after).map(|(set, _)| set).collect();
        assert_eq!(changed, [lit], "{before:?} {after:?}");
    }
}
