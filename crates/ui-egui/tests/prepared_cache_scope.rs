//! The configured prepared-scene cache is process-wide, so this test runs in its own binary.

#![cfg(not(target_arch = "wasm32"))]

use egui_kittest::Harness;
use serde_json::json;
use texturecraft_automation::AuthorizedWorkspace;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::agents::AgentScope;
use texturecraft_ui_egui::control::{handle, handle_agent};

#[test]
fn agent_bake_meshes_do_not_use_the_desktop_prepared_cache() {
    let roots = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let mesh = roots.path().join("high.obj");
    std::fs::write(&mesh, b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
    let scope = AgentScope { workspace: AuthorizedWorkspace::new(Some(roots.path()), Some(roots.path())).unwrap() };
    let session = texturecraft_engine::sample_session(128, 32).unwrap();
    let mut harness =
        Harness::builder().with_context_setup(texturecraft_ui_egui::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
    let ctx = harness.ctx.clone();
    let app = harness.state_mut();
    let add_cache = outside.path().join("add");
    let open_cache = outside.path().join("open");
    app.ui.prefs.local_cache_directory = add_cache.to_string_lossy().into_owned();
    app.ui.prefs.apply_resource_limits();

    let added = handle_agent(app, &ctx, "bake.mesh.add", &json!({"path": "high.obj"}), &scope);
    assert_eq!(added["ok"], true, "{added}");
    let saved = handle_agent(app, &ctx, "project.save", &json!({"path": "bake"}), &scope);
    assert_eq!(saved["ok"], true, "{saved}");

    app.ui.prefs.local_cache_directory = open_cache.to_string_lossy().into_owned();
    app.ui.prefs.apply_resource_limits();
    let opened = handle_agent(app, &ctx, "project.open", &json!({"path": "bake.tcraft"}), &scope);
    assert_eq!(opened["ok"], true, "{opened}");
    assert!(app.session.doc.bake_meshes.merged_high().is_some());
    assert_eq!([add_cache.join("prepared").exists(), open_cache.join("prepared").exists()], [false, false], "agent add and open must avoid the desktop cache");

    let added = handle(app, &ctx, "command.run", &json!({"id": "bake.highPoly.add", "params": {"path": mesh.to_string_lossy()}}));
    assert_eq!(added["ok"], true, "{added}");
    assert!(open_cache.join("prepared").is_dir(), "the desktop keeps its configured cache after the agent request");
}
