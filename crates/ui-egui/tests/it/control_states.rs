//! Shared controls behave as they did before the move onto craft-libs (#1326): Enter ends a number field's edit, and
//! controls the app disables look disabled

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;

const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

/// Frames for the first layout and fonts to settle, and for a click or a key to land
const STARTUP_FRAMES: usize = 4;
const SETTLE_FRAMES: usize = 3;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    harness
}

/// Every painted text of the last frame with its colour, folded groups flattened
fn painted_texts(harness: &Harness<'_, TextureCraftApp>) -> Vec<(String, egui::Color32)> {
    fn flatten(shape: &egui::Shape, out: &mut Vec<(String, egui::Color32)>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|shape| flatten(shape, out)),
            egui::Shape::PaintChunk(inner) => inner.iter().for_each(|shape| flatten(&shape.shape, out)),
            egui::Shape::Text(text) => {
                let color = text.galley.job.sections.first().map_or(text.fallback_color, |section| section.format.color);
                let color = if color == egui::Color32::PLACEHOLDER { text.fallback_color } else { color };
                out.push((text.galley.text().to_owned(), text.override_text_color.unwrap_or(color)));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    harness.output().shapes.iter().for_each(|clipped| flatten(&clipped.shape, &mut out));
    out
}

/// The colour `text` is painted in, whole
fn ink_of(harness: &Harness<'_, TextureCraftApp>, text: &str) -> egui::Color32 {
    painted_texts(harness).into_iter().find(|(painted, _)| painted == text).map(|(_, color)| color).unwrap_or_else(|| panic!("{text} is painted"))
}

/// How bright a colour reads on the dark theme: its alpha-weighted gamma-space brightness
fn brightness(color: egui::Color32) -> f32 {
    let [r, g, b, a] = color.to_normalized_gamma_f32();
    (0.2126 * r + 0.7152 * g + 0.0722 * b) * a
}

/// Opens File > Export Mesh's options
fn mesh_export_options(harness: &mut Harness<'_, TextureCraftApp>) {
    let ctx = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &ctx, "file.exportMesh");
    harness.run_steps(SETTLE_FRAMES);
    assert!(harness.query_all_by_role_and_label(Role::Dialog, "Mesh Export Options").next().is_some(), "the options are open");
}

#[test]
fn apply_triangulation_is_greyed_with_its_name() {
    let mut harness = app();
    mesh_export_options(&mut harness);

    let (greyed, usable) = (ink_of(&harness, "Apply triangulation"), ink_of(&harness, "Recompute vertex normals"));
    assert!(brightness(greyed) < brightness(usable), "the disabled option's name is dimmer than a usable one's: {greyed:?} against {usable:?}");
}

#[test]
fn an_item_without_a_function_yet_is_greyed_in_the_menu_bar() {
    let mut harness = app();
    harness.get_by_role_and_label(egui::accesskit::Role::MenuItem, "File").click();
    harness.run_steps(SETTLE_FRAMES);
    harness.get_by_label_contains("More Save Options").click();
    harness.run_steps(SETTLE_FRAMES);

    let item = harness.get_by_label_contains("Save and Reduce File Size");
    assert!(item.accesskit_node().is_disabled(), "Save and Reduce File Size has no function yet and shows greyed");
}

#[test]
fn enter_ends_the_edit_of_a_properties_number_field() {
    let mut harness = app();

    // Properties' Size, right of the top bar's
    let focused = |harness: &Harness<'_, TextureCraftApp>| {
        harness.query_all_by_label("Size").any(|node| node.accesskit_node().role() == Role::SpinButton && node.is_focused())
    };
    harness
        .query_all_by_label("Size")
        .filter(|node| node.accesskit_node().role() == Role::SpinButton)
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .expect("the Size field in Properties")
        .focus();
    harness.run_steps(SETTLE_FRAMES);
    assert!(focused(&harness), "the field takes the keyboard");
    let before = harness.state().session.tool.brush.size;

    harness.event(egui::Event::Text("25".into()));
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(SETTLE_FRAMES);

    assert_ne!(harness.state().session.tool.brush.size, before, "Enter commits the typed value");
    assert!(!focused(&harness), "Enter ends the edit: the field gives the keyboard back");
}
