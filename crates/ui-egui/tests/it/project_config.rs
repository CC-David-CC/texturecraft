//! Edit > Project Configuration...: the 3D mesh section and the project settings. File pickers are answered through
//! `ui.pick`, never shown; the dialog is read through its access tree and automation's dialog list.

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::control;

// PLAN: assumed hub-state's helper in tests/it/main.rs: notices(&Harness<'_, TextureCraftApp>) -> Vec<(String, bool)> (text, error), after a pass
use super::notices;
use super::temp_dir::TempDir;

const QUAD: &str = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n";
const TRIANGLE: &str = "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n";
const TITLE: &str = "Project Configuration";
/// The key automation lists the dialog under: the menu command that opens it.
const KEY: &str = "ui.projectConfig";

fn temp_dir(test: &str) -> TempDir {
    TempDir::new(test)
}

/// An app whose project is the quad in `dir/quad.obj` with a fill layer on it.
fn app_on_a_quad(dir: &std::path::Path) -> Harness<'static, TextureCraftApp> {
    let file = dir.join("quad.obj");
    std::fs::write(&file, QUAD).unwrap();
    let mut session = Session::from_mesh_bytes("quad.obj", QUAD.as_bytes(), 128, "quad").unwrap();
    texturecraft_engine::execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
    session.doc.project.mesh_path = file.display().to_string();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);

    h
}

/// The widget of `role` and `label` inside the window, which sits at the middle of the screen
/// (a panel of the dock may show the same text).
fn in_window<'h>(h: &'h Harness<'_, TextureCraftApp>, role: Role, label: &'h str) -> egui_kittest::Node<'h> {
    let middle = egui::pos2(800.0, 480.0);

    h.get_all_by_role_and_label(role, label)
        .min_by(|a, b| a.rect().center().distance(middle).total_cmp(&b.rect().center().distance(middle)))
        .expect("the widget in the window")
}

fn click_in_window(h: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    in_window(h, role, label).click();
    h.run_steps(3);
}

fn open_window(h: &mut Harness<'_, TextureCraftApp>) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.projectConfig");
    h.run_steps(3);
}

fn window_is_open(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.query_all_by_role_and_label(Role::Dialog, TITLE).next().is_some()
}

fn click(h: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).click();
    h.run_steps(3);
}

/// `ui.inspect`'s result.
fn inspect(h: &mut Harness<'_, TextureCraftApp>) -> Value {
    let ctx = h.ctx.clone();
    let reply = control::handle(h.state_mut(), &ctx, "ui.inspect", &json!({}));
    assert_eq!(reply["ok"], true, "{reply}");

    reply["result"].clone()
}

/// The dialog's fields as automation lists them; `null` while it is closed.
fn dialog_fields(h: &mut Harness<'_, TextureCraftApp>) -> Value {
    let inspected = inspect(h);
    let dialogs = inspected["dialogs"].as_array().cloned().unwrap_or_default();

    dialogs.into_iter().find(|dialog| dialog["key"] == KEY).map_or(Value::Null, |dialog| dialog["fields"].clone())
}

/// Answers the next file picker, or the oldest one still open, with `file`.
fn answer_pick(h: &mut Harness<'_, TextureCraftApp>, file: &std::path::Path) {
    let ctx = h.ctx.clone();
    let reply = control::handle(h.state_mut(), &ctx, "ui.pick", &json!({"files": [file.display().to_string()]}));
    assert_eq!(reply["ok"], true, "{reply}");
}

/// Select... answered with `file`.
fn select(h: &mut Harness<'_, TextureCraftApp>, file: &std::path::Path) {
    click(h, Role::Button, "Select...");
    answer_pick(h, file);
    h.run_steps(3);
}

/// The normal map format picked from the dialog's combo.
fn pick_format(h: &mut Harness<'_, TextureCraftApp>, format: &str) {
    click_in_window(h, Role::ComboBox, "Normal map format");
    h.query_all_by_label(format).find(|node| node.accesskit_node().role() != Role::ComboBox).expect("the format in the open list").click();
    h.run_steps(3);
}

/// The Reimport mesh box as the window shows it.
fn reimport_ticked(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.get_by_role_and_label(Role::CheckBox, "Reimport mesh").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// The tick the user made themselves, as the dialog keeps it.
fn own_tick(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    dialog_fields(h)["reimport"] == true
}

#[test]
fn tangent_space_per_fragment_is_checked_and_disabled() {
    let dir = temp_dir("tangent-space-ticked");
    let mut h = app_on_a_quad(&dir);
    h.set_size(egui::vec2(1600.0, 2000.0));

    open_window(&mut h);

    let node = h.get_by_role_and_label(Role::CheckBox, "Compute tangent space per fragment");
    let checkbox = node.accesskit_node();
    assert!(checkbox.is_disabled(), "it cannot be changed yet");
    assert_eq!(checkbox.toggled(), Some(egui::accesskit::Toggled::True));
}

#[test]
fn opencolorio_can_be_looked_at_but_changes_nothing() {
    let dir = temp_dir("ocio");
    let mut h = app_on_a_quad(&dir);
    h.set_size(egui::vec2(1600.0, 2000.0));
    open_window(&mut h);
    let before = h.state().session.doc.project.clone();

    h.get_by_value("Legacy").click();
    h.run_steps(3);
    h.get_by_label("OpenColorIO").click();
    h.run_steps(3);

    assert!(h.query_by_role_and_label(Role::Heading, "Bitmap import color space defaults").is_some());
    assert!(h.query_by_role_and_label(Role::Heading, "Export color spaces").is_some());

    click(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h));
    assert_eq!(h.state().session.doc.project, before, "OK applies nothing for color management");
}

#[test]
fn another_file_shows_its_path_and_ticks_reimport() {
    let dir = temp_dir("select");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();

    open_window(&mut h);
    click(&mut h, Role::Button, "Select...");
    answer_pick(&mut h, &tri);
    h.run_steps(3);

    assert!(h.query_by_label_contains("tri.obj").is_some(), "the chosen file is shown");
    assert!(reimport_ticked(&h));
    assert!(!own_tick(&mut h), "shown ticked, not stored as the user's tick");
    assert_eq!(h.state().session.mesh.triangle_count(), 2, "nothing changes before OK");
}

#[test]
fn a_delayed_selection_does_not_change_a_reopened_window() {
    let dir = temp_dir("stale-selection");
    let mut harness = app_on_a_quad(&dir);
    let triangle = dir.join("tri.obj");
    std::fs::write(&triangle, TRIANGLE).unwrap();
    open_window(&mut harness);

    // The picker stays open, unanswered, while the window closes and opens again
    click(&mut harness, Role::Button, "Select...");
    click(&mut harness, Role::Button, "Cancel");
    open_window(&mut harness);
    answer_pick(&mut harness, &triangle);
    harness.run_steps(3);

    assert!(window_is_open(&harness));
    assert!(harness.query_by_label_contains("tri.obj").is_none(), "the late answer is not shown");
    assert!(dialog_fields(&mut harness)["mesh"].is_null(), "nor chosen");

    let replacement = dir.join("other.obj");
    std::fs::write(&replacement, TRIANGLE).unwrap();
    select(&mut harness, &replacement);

    assert_eq!(dialog_fields(&mut harness)["mesh"].as_str(), replacement.to_str());
}

#[test]
fn a_delayed_selection_does_not_change_a_window_reopened_after_layout_reset() {
    let dir = temp_dir("reset-layout-selection");
    let mut harness = app_on_a_quad(&dir);
    let triangle = dir.join("tri.obj");
    std::fs::write(&triangle, TRIANGLE).unwrap();
    open_window(&mut harness);

    click(&mut harness, Role::Button, "Select...");

    let context = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.resetUi");
    harness.run_steps(2);
    harness.get_by_label("Reset").click();
    harness.run_steps(2);
    open_window(&mut harness);
    answer_pick(&mut harness, &triangle);
    harness.run_steps(3);

    assert!(window_is_open(&harness));
    assert!(harness.query_by_label_contains("tri.obj").is_none(), "the late answer is not shown");
    assert!(dialog_fields(&mut harness)["mesh"].is_null(), "nor chosen");
}

#[test]
fn ok_moves_the_project_to_the_chosen_mesh_and_keeps_the_layers() {
    let dir = temp_dir("ok");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();
    let layers = h.state().session.doc.project.layers.len();

    open_window(&mut h);
    select(&mut h, &tri);
    click(&mut h, Role::Button, "OK");
    let session = &h.state().session;

    assert_eq!(session.mesh.triangle_count(), 1, "the new mesh is in use");
    assert_eq!(session.doc.project.mesh_file, "tri.obj");
    assert!(session.doc.project.mesh_path.ends_with("tri.obj"), "Reimport mesh follows the new file");
    assert_eq!(session.doc.project.layers.len(), layers, "the layers stay");
    assert!(!window_is_open(&h));
}

#[test]
fn ticking_reimport_alone_reads_the_same_file_again() {
    let dir = temp_dir("reimport");
    let mut h = app_on_a_quad(&dir);
    let project = h.state().session.project_id;
    let layers = h.state().session.doc.project.layers.len();

    // The file changed on disk since it was imported
    std::fs::write(dir.join("quad.obj"), TRIANGLE).unwrap();

    open_window(&mut h);
    click(&mut h, Role::CheckBox, "Reimport mesh");

    assert!(reimport_ticked(&h) && own_tick(&mut h));

    click(&mut h, Role::Button, "OK");
    let session = &h.state().session;

    assert_eq!(session.mesh.triangle_count(), 1, "the edited file was read again");
    assert_eq!(session.project_id, project);
    assert_eq!(session.doc.project.layers.len(), layers);
    assert!(!window_is_open(&h));
}

#[test]
fn ok_with_nothing_chosen_changes_nothing() {
    let dir = temp_dir("nothing");
    let mut h = app_on_a_quad(&dir);
    std::fs::write(dir.join("quad.obj"), TRIANGLE).unwrap();
    let mesh = h.state().session.mesh_id;

    open_window(&mut h);
    click(&mut h, Role::Button, "OK");

    assert_eq!(h.state().session.mesh_id, mesh);
    assert_eq!(h.state().session.mesh.triangle_count(), 2);
    assert!(!window_is_open(&h));
}

#[test]
fn cancel_changes_nothing() {
    let dir = temp_dir("cancel");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();
    let mesh = h.state().session.mesh_id;

    open_window(&mut h);
    select(&mut h, &tri);
    click(&mut h, Role::Button, "Cancel");

    assert!(!window_is_open(&h));
    assert!(dialog_fields(&mut h).is_null(), "the dialog closed");
    assert_eq!(h.state().session.mesh_id, mesh);
    assert_eq!(h.state().session.mesh.triangle_count(), 2);

    // Opened again, the old choice is gone
    open_window(&mut h);

    assert!(!reimport_ticked(&h));
    assert!(h.query_by_label_contains("tri.obj").is_none());
    assert!(dialog_fields(&mut h)["mesh"].is_null());
}

#[test]
fn ok_after_the_ticked_file_went_missing_reports_it_and_stays_open() {
    let dir = temp_dir("ticked-then-missing");
    let mut h = app_on_a_quad(&dir);

    open_window(&mut h);
    click_in_window(&mut h, Role::CheckBox, "Reimport mesh");

    assert!(own_tick(&mut h));

    std::fs::remove_file(dir.join("quad.obj")).unwrap();
    h.run_steps(2);
    click(&mut h, Role::Button, "OK");

    assert!(window_is_open(&h), "the window stays open");
    assert!(notices(&h).iter().any(|(text, error)| *error && text == "File not found"), "the error shows as a toast");
    assert!(!own_tick(&mut h), "the tick that can't be applied is dropped");
    assert_eq!(h.state().session.mesh.triangle_count(), 2);

    click(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h), "a second OK has nothing left to read");
}

#[test]
fn picking_the_projects_own_file_again_drops_the_choice_and_its_tick() {
    let dir = temp_dir("own");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();
    std::fs::write(dir.join("quad.obj"), TRIANGLE).unwrap();
    let mesh = h.state().session.mesh_id;

    open_window(&mut h);
    select(&mut h, &tri);
    let own = h.state().session.doc.project.mesh_path.clone();
    select(&mut h, std::path::Path::new(&own));

    assert!(!reimport_ticked(&h), "the tick was only ever the file's");

    click(&mut h, Role::Button, "OK");

    assert_eq!(h.state().session.mesh_id, mesh, "OK does nothing");
    assert_eq!(h.state().session.mesh.triangle_count(), 2);
}

#[test]
fn a_missing_file_cannot_be_reimported() {
    let dir = temp_dir("missing");
    let mut h = app_on_a_quad(&dir);
    std::fs::remove_file(dir.join("quad.obj")).unwrap();

    open_window(&mut h);

    assert!(h.query_by_label("File not found").is_some());
    assert!(h.get_by_role_and_label(Role::CheckBox, "Reimport mesh").accesskit_node().is_disabled());

    click(&mut h, Role::Button, "OK");

    assert!(inspect(&mut h)["pick"].is_null(), "no file picker");
    assert!(!window_is_open(&h));
    assert!(notices(&h).is_empty());
}

#[test]
fn a_built_in_mesh_shows_its_name_and_has_nothing_to_reimport() {
    let dir = temp_dir("builtin");
    let mut h = app_on_a_quad(&dir);
    h.state_mut().session.doc.project.mesh_path.clear();

    open_window(&mut h);

    assert!(h.query_by_label("quad.obj").is_some(), "the name it was imported under");
    assert!(h.query_by_label("File not found").is_none());
    assert!(h.get_by_role_and_label(Role::CheckBox, "Reimport mesh").accesskit_node().is_disabled());

    h.state_mut().session.doc.project.mesh_file.clear();
    h.run_steps(2);

    assert!(h.query_by_label("Built-in mesh").is_some());
}

#[test]
fn a_failing_change_is_reported_as_a_toast() {
    let dir = temp_dir("error");
    let mut h = app_on_a_quad(&dir);
    let missing = dir.join("missing.obj");

    open_window(&mut h);
    select(&mut h, &missing);
    click(&mut h, Role::Button, "OK");

    assert!(notices(&h).iter().any(|(_, error)| *error), "the error shows as a toast");
    assert!(window_is_open(&h), "the window stays open");
    // The toast names the file too; the window shows the chosen path alone
    assert!(h.query_by_label(&missing.display().to_string()).is_some(), "with the choice kept");
    assert_eq!(h.state().session.mesh.triangle_count(), 2, "the project keeps its mesh");
}

fn project_normal_format(h: &Harness<'_, TextureCraftApp>) -> texturecraft_engine::core::NormalFormat {
    h.state().session.doc.project.normal_format
}

#[test]
fn the_normal_map_format_changes_on_ok_and_shows_in_the_texture_set_panel() {
    use texturecraft_engine::core::NormalFormat;

    let dir = temp_dir("normal-format");
    let mut h = app_on_a_quad(&dir);

    open_window(&mut h);
    pick_format(&mut h, "DirectX");

    assert_eq!(project_normal_format(&h), NormalFormat::OpenGl, "nothing changes before OK");

    click(&mut h, Role::Button, "OK");

    assert_eq!(project_normal_format(&h), NormalFormat::DirectX);

    h.state_mut().ui.dock.focus(texturecraft_ui_egui::docking::Panel::TextureSetSettings);
    h.run_steps(3);

    // The panel's dropdown shows the project's format (the project window is closed by now)
    assert!(
        h.query_all_by_role_and_label(Role::ComboBox, "Normal map format").any(|combo| combo.accesskit_node().value().as_deref() == Some("DirectX")),
        "the Texture Set Settings panel shows the project's format"
    );

    // One undo step puts it back
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);

    assert_eq!(project_normal_format(&h), NormalFormat::OpenGl);
}

#[test]
fn cancel_discards_a_normal_map_format() {
    use texturecraft_engine::core::NormalFormat;

    let dir = temp_dir("normal-format-cancel");
    let mut h = app_on_a_quad(&dir);

    open_window(&mut h);
    pick_format(&mut h, "DirectX");
    click(&mut h, Role::Button, "Cancel");

    assert_eq!(project_normal_format(&h), NormalFormat::OpenGl);
}

/// The disabled reason of the Use UV Tile workflow box, as its access node describes it.
fn uv_tile_reason(h: &Harness<'_, TextureCraftApp>) -> String {
    let node = h.get_by_role_and_label(Role::CheckBox, "Use UV Tile workflow");
    assert!(node.accesskit_node().is_disabled(), "Texture Set Settings owns the UV tiles");

    node.accesskit_node().description().unwrap_or_default().to_owned()
}

#[test]
fn uv_tiles_are_shown_read_only() {
    let dir = temp_dir("udim");
    let mut h = app_on_a_quad(&dir);

    open_window(&mut h);

    assert!(h.query_by_label("UV Tile settings (UDIMs)").is_some());
    assert!(uv_tile_reason(&h).contains("No UV tiles"), "a project without UV tiles");
    assert!(h.query_by_label("Change the UV tiles of a texture set in Texture Set Settings").is_some());

    click(&mut h, Role::Button, "Cancel");

    texturecraft_engine::execute(&mut h.state_mut().session, "textureSet.uvTiles", &json!({"ts": 0, "enabled": true})).unwrap();

    open_window(&mut h);
    let reason = uv_tile_reason(&h);

    assert!(!reason.contains("No UV tiles") && reason.contains("1001"), "the tile list of a UDIM project: {reason}");
}

#[test]
fn preserving_strokes_is_an_import_setting_of_a_mesh_that_is_read() {
    let dir = temp_dir("preserve");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();
    let preserve = |h: &Harness<'_, TextureCraftApp>| {
        let node = h.get_by_role_and_label(Role::CheckBox, "Preserve stroke positions on mesh");
        let node = node.accesskit_node();
        (node.is_disabled(), node.toggled() == Some(egui::accesskit::Toggled::True))
    };

    open_window(&mut h);

    assert_eq!(preserve(&h), (true, true), "greyed while no mesh is going to be read, and on by default");

    select(&mut h, &tri);

    assert_eq!(preserve(&h), (false, true));

    click(&mut h, Role::CheckBox, "Preserve stroke positions on mesh");

    assert_eq!(preserve(&h), (false, false));

    click(&mut h, Role::Button, "OK");

    assert_eq!(h.state().session.mesh.triangle_count(), 1, "the mesh changed without reprojecting strokes");
}

/// The same quad with its UVs mirrored in u.
const MIRRORED_QUAD: &str = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 1 0\nvt 0 0\nvt 0 1\nvt 1 1\nf 1/1 2/2 3/3 4/4\n";

/// Paints the half of the quad with the larger x on its first layer.
fn paint_the_right_half(h: &mut Harness<'_, TextureCraftApp>) -> texturecraft_engine::core::LayerId {
    use texturecraft_engine::core::Channel;

    let session = &mut h.state_mut().session;
    let id = session.doc.project.texture_sets[0].stack[0];
    let (size, cells) = {
        let cache = &session.caches[0];
        let xs: Vec<(usize, f32)> =
            (0..cache.size.0 as usize * cache.size.1 as usize).filter_map(|i| cache.gbuf.surface(&session.mesh, i).map(|p| (i, p.pos.x))).collect();
        let (low, high) = xs.iter().fold((f32::MAX, f32::MIN), |(l, h), (_, x)| (l.min(*x), h.max(*x)));
        (cache.size, xs.into_iter().filter(|(_, x)| *x > (low + high) / 2.0).map(|(i, _)| i).collect::<Vec<_>>())
    };

    let image = session.doc.pixels.layer_mut(id, Channel::BaseColor, size);
    for i in cells {
        image.set(i as u32 % size.0, i as u32 / size.0, &[65535, 0, 0, 65535]);
    }

    id
}

/// Painted texels on the right and on the left half of the quad's surface, away from the middle.
fn painted_halves(h: &Harness<'_, TextureCraftApp>, id: texturecraft_engine::core::LayerId) -> (usize, usize) {
    use texturecraft_engine::core::Channel;

    let session = &h.state().session;
    let cache = &session.caches[0];
    let image = session.doc.pixels.layer(id, Channel::BaseColor).unwrap();
    let texels: Vec<(u32, u32, f32)> = (0..cache.size.0 * cache.size.1)
        .filter_map(|i| cache.gbuf.surface(&session.mesh, i as usize).map(|p| (i % cache.size.0, i / cache.size.0, p.pos.x)))
        .collect();
    let (low, high) = texels.iter().fold((f32::MAX, f32::MIN), |(l, h), t| (l.min(t.2), h.max(t.2)));

    // Ignore the center seam where rasterization may place texels on either side
    let (middle, margin) = ((low + high) / 2.0, (high - low) * 0.05);
    let painted = |x: u32, y: u32| image.get(x, y)[3] > 32768;
    let right = texels.iter().filter(|t| t.2 > middle + margin && painted(t.0, t.1)).count();
    let left = texels.iter().filter(|t| t.2 < middle - margin && painted(t.0, t.1)).count();

    (right, left)
}

/// OK on a mirrored-UV mesh with the Preserve box as given; returns the painted (right, left) texels afterwards.
fn painted_after_changing_to_mirrored_uvs(test: &str, preserve: bool) -> ((usize, usize), (usize, usize)) {
    let dir = temp_dir(test);
    let mut h = app_on_a_quad(&dir);
    let mirrored = dir.join("mirrored.obj");
    std::fs::write(&mirrored, MIRRORED_QUAD).unwrap();
    let id = paint_the_right_half(&mut h);
    let before = painted_halves(&h, id);

    open_window(&mut h);
    select(&mut h, &mirrored);
    if !preserve {
        click(&mut h, Role::CheckBox, "Preserve stroke positions on mesh");
    }
    click(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h));

    (before, painted_halves(&h, id))
}

#[test]
fn preserve_on_moves_the_strokes_with_the_surface() {
    let (before, after) = painted_after_changing_to_mirrored_uvs("preserve-on", true);

    assert!(before.0 > 2000 && before.1 == 0, "painted on the right half: {before:?}");
    assert!(after.0 > 2000 && after.1 < 200, "still on the right half of the surface: {after:?}");
}

#[test]
fn preserve_off_leaves_the_strokes_in_the_uv_layout() {
    let (_, after) = painted_after_changing_to_mirrored_uvs("preserve-off", false);

    assert!(after.1 > 2000 && after.0 < 200, "the paint stayed where it was in UV space, now on the left half: {after:?}");
}

#[test]
fn a_mesh_and_a_format_change_in_one_ok() {
    use texturecraft_engine::core::NormalFormat;

    let dir = temp_dir("both");
    let mut h = app_on_a_quad(&dir);
    let tri = dir.join("tri.obj");
    std::fs::write(&tri, TRIANGLE).unwrap();

    open_window(&mut h);
    select(&mut h, &tri);
    pick_format(&mut h, "DirectX");
    click(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h));
    assert_eq!(h.state().session.mesh.triangle_count(), 1);
    assert_eq!(project_normal_format(&h), NormalFormat::DirectX);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);

    assert_eq!(project_normal_format(&h), NormalFormat::OpenGl, "the format is one undo step");
    assert_eq!(h.state().session.mesh.triangle_count(), 1, "and the mesh stays");
}

#[test]
fn a_format_the_project_already_has_is_not_set_again() {
    use texturecraft_engine::core::NormalFormat;

    let dir = temp_dir("same-format");
    let mut h = app_on_a_quad(&dir);

    open_window(&mut h);
    pick_format(&mut h, "DirectX");

    // The Texture Set Settings panel sets it meanwhile
    texturecraft_engine::execute(&mut h.state_mut().session, "textureSet.settings", &json!({"normalFormat": "directX"})).unwrap();
    let steps = h.state().session.history_labels().len();
    click(&mut h, Role::Button, "OK");

    assert_eq!(project_normal_format(&h), NormalFormat::DirectX);
    assert_eq!(h.state().session.history_labels().len(), steps, "no extra undo step");
}

fn type_project_name(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    in_window(h, Role::TextInput, "Project name").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    in_window(h, Role::TextInput, "Project name").type_text(name);
    h.run_steps(2);
}

#[test]
fn a_typed_project_name_applies_only_with_ok() {
    let dir = temp_dir("project-name");
    let mut h = app_on_a_quad(&dir);
    let before = h.state().session.doc.project.name.clone();

    for button in ["Cancel", "OK"] {
        open_window(&mut h);
        type_project_name(&mut h, "Knight");
        click_in_window(&mut h, Role::Button, button);

        let expected = if button == "OK" { "Knight" } else { before.as_str() };
        assert_eq!(h.state().session.doc.project.name, expected, "after {button}");
        assert!(!window_is_open(&h), "{button} closes the window");
    }
}

#[test]
fn an_invalid_project_name_leaves_other_configuration_changes_pending() {
    use texturecraft_engine::core::NormalFormat;

    let dir = temp_dir("invalid-project-name");
    let mut h = app_on_a_quad(&dir);
    let triangle = dir.join("tri.obj");
    std::fs::write(&triangle, TRIANGLE).unwrap();

    open_window(&mut h);
    select(&mut h, &triangle);
    pick_format(&mut h, "DirectX");
    type_project_name(&mut h, " ");
    click_in_window(&mut h, Role::Button, "OK");

    assert!(window_is_open(&h));
    assert_eq!(h.state().session.doc.project.name, "quad");
    assert_eq!(h.state().session.mesh.triangle_count(), 2);
    assert_eq!(project_normal_format(&h), NormalFormat::OpenGl);
    assert!(notices(&h).iter().any(|(_, error)| *error), "the reason shows as an error");

    type_project_name(&mut h, "Knight");
    click_in_window(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h));
    assert_eq!(h.state().session.doc.project.name, "Knight");
    assert_eq!(h.state().session.mesh.triangle_count(), 1);
    assert_eq!(project_normal_format(&h), NormalFormat::DirectX);
}

#[test]
fn the_project_name_limit_applies_after_trimming_in_the_dialog() {
    use texturecraft_engine::project_cmds::MAX_PROJECT_NAME_CHARS;

    let dir = temp_dir("project-name-limit");
    let mut h = app_on_a_quad(&dir);
    let name = format!("{}Z", "x".repeat(MAX_PROJECT_NAME_CHARS - 1));

    open_window(&mut h);
    type_project_name(&mut h, &format!(" {name} "));
    click_in_window(&mut h, Role::Button, "OK");

    assert!(!window_is_open(&h));
    assert_eq!(h.state().session.doc.project.name, name);
}

#[test]
fn a_reopened_name_field_cannot_undo_to_a_discarded_draft() {
    let dir = temp_dir("project-name-history");
    let mut h = app_on_a_quad(&dir);
    let original = h.state().session.doc.project.name.clone();

    open_window(&mut h);
    type_project_name(&mut h, "Discard this name");

    // Drive enough virtual frames for the text edit to record an undo point
    h.run_steps(90);
    click_in_window(&mut h, Role::Button, "Cancel");

    open_window(&mut h);
    in_window(&h, Role::TextInput, "Project name").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);

    let field = in_window(&h, Role::TextInput, "Project name");
    assert_eq!(field.accesskit_node().value().as_deref(), Some(original.as_str()));
}
