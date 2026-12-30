//! Agent requests in the open window (the ArtCraft Launcher's switch): files are opened and saved
//! only in the agent folders, and the person's unsaved work and preferences stay out of reach.

use egui_kittest::Harness;
use serde_json::{Value, json};
use texturecraft_automation::AuthorizedWorkspace;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::agents::AgentScope;
use texturecraft_ui_egui::control::{handle, handle_agent};

use crate::temp_dir::TempDir;

fn harness(modified: bool) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.modified = modified;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(2);
    h
}

fn scope(folder: &std::path::Path) -> AgentScope {
    AgentScope { workspace: AuthorizedWorkspace::new(Some(folder), Some(folder)).unwrap() }
}

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn an_agent_opens_and_saves_only_in_its_folders() {
    let (folder, outside) = (TempDir::new("agent-folder"), TempDir::new("agent-outside"));
    let scope = scope(&folder);
    let mut h = harness(false);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let agent = |app: &mut TextureCraftApp, method: &str, params: Value| handle_agent(app, &ctx, method, &params, &scope);

    // Host paths are refused, through the file tools and through engine commands alike.
    let elsewhere = path_text(&outside.join("x"));
    assert_eq!(agent(app, "project.save", json!({"path": elsewhere}))["ok"], false);
    assert_eq!(agent(app, "command.run", json!({"id": "file.saveAs", "params": {"path": path_text(&outside.join("y.tcraft"))}}))["ok"], false);
    assert_eq!(agent(app, "command.run", json!({"id": "material.save", "params": {"path": path_text(&outside.join("m.tcmat"))}}))["ok"], false);
    // Menu items that write the project's own file, and preferences that name folders, are the person's.
    assert_eq!(agent(app, "ui.menu.invoke", json!({"id": "file.save"}))["ok"], false);
    let prefs = serde_json::to_value(&app.ui.prefs).unwrap();
    assert_eq!(agent(app, "ui.set", json!({"prefs": prefs}))["ok"], false);
    // UI methods that name a file on this computer (a picker answer, a drop, a PBR source) are the person's too.
    let photo = path_text(&outside.join("photo.png"));
    for (method, params) in
        [("ui.pick", json!({"files": [photo]})), ("ui.drop", json!({"paths": [photo]})), ("ui.pbr.open", json!({"path": path_text(&outside)}))]
    {
        let r = agent(app, method, params);
        assert_eq!(r["ok"], false, "{method}: {r}");
    }
    assert!(agent(app, "ui.pick", json!({"cancel": true}))["error"].as_str().is_none_or(|e| !e.contains("this computer")), "cancelling a picker names no file");
    assert!(std::fs::read_dir(&*outside).unwrap().next().is_none(), "something was written outside the agent folder");
    // The person's libraries (brush presets, export presets, templates) are files outside the folders.
    for (id, params) in [
        ("brush.preset.store", json!({"name": "Agent ink"})),
        ("brush.preset.rename", json!({"name": "Agent ink", "to": "Other"})),
        ("brush.preset.delete", json!({"name": "Agent ink"})),
        ("export.preset.save", json!({"preset": {"name": "Agent preset", "maps": []}})),
        ("export.preset.remove", json!({"name": "Agent preset"})),
        ("project.template.save", json!({"name": "Agent template"})),
    ] {
        let r = agent(app, "command.run", json!({"id": id, "params": params}));
        assert!(r["error"].as_str().is_some_and(|e| e.contains("libraries")), "{id}: {r}");
    }
    assert!(agent(app, "ui.menu.invoke", json!({"id": "brush.preset.store"}))["error"].as_str().is_some_and(|e| e.contains("libraries")));
    assert!(app.session.brush_presets.find("Agent ink").is_none());

    // Inside the folder: saved there, and the window keeps the file's real path for Save and the title.
    let saved = agent(app, "project.save", json!({"path": "made"}));
    assert_eq!(saved["ok"], true, "{saved}");
    let made = folder.join("made.tcraft");
    assert!(made.is_file());
    assert_eq!(app.session.path.as_deref(), Some(path_text(&made).as_str()));
    // Without a path: the project's own file, which is in the folder now.
    assert_eq!(agent(app, "project.save", json!({}))["ok"], true);
    // Even when the person's project had the same relative name (relative to the working folder).
    app.session.path = Some("made.tcraft".into());
    let opened = agent(app, "project.open", json!({"path": "made.tcraft"}));
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(app.session.path.as_deref(), Some(path_text(&made).as_str()));

    let folders = agent(app, "agent.folders", json!({}));
    assert_eq!(folders["result"]["write_folder"], json!(path_text(&folder)), "{folders}");
    assert_eq!(folders["result"]["confined"], true);

    // The person's own `--control` channel is not held to the agent folders.
    let mine = outside.join("mine.tcraft");
    let r = handle(app, &ctx, "command.run", &json!({"id": "file.saveAs", "params": {"path": path_text(&mine)}}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(mine.is_file());
}

#[test]
fn an_agent_keeps_the_project_with_unsaved_changes() {
    let folder = TempDir::new("agent-unsaved");
    let scope = scope(&folder);
    let mut h = harness(true);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let project = app.session.project_id;
    for (method, params) in [
        ("project.open", json!({"path": "other.tcraft"})),
        ("mesh.import", json!({"path": "other.glb"})),
        ("command.run", json!({"id": "file.close"})),
        ("command.run", json!({"id": "project.new"})),
        ("ui.menu.invoke", json!({"id": "project.new"})),
    ] {
        let r = handle_agent(app, &ctx, method, &params, &scope);
        assert_eq!(r["ok"], false, "{method} {params}: {r}");
        assert!(r["error"].as_str().unwrap_or_default().contains("unsaved"), "{r}");
    }
    assert!(app.session.project_open && app.session.project_id == project, "the person's project was replaced");
    // Once saved, the agent may move on.
    assert_eq!(handle_agent(app, &ctx, "project.save", &json!({"path": "kept"}), &scope)["ok"], true);
    assert_eq!(handle_agent(app, &ctx, "command.run", &json!({"id": "file.close"}), &scope)["ok"], true);
}

#[test]
fn an_agent_cannot_replace_the_project_while_a_bake_runs() {
    let folder = TempDir::new("agent-baking");
    let scope = scope(&folder);
    let mut h = harness(false);
    crate::close_unsaved::start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let project = app.session.project_id;

    for (method, params) in [
        ("project.open", json!({"path": "other.tcraft"})),
        ("mesh.import", json!({"path": "other.glb"})),
        ("ui.menu.invoke", json!({"id": "file.close"})),
        ("ui.menu.invoke", json!({"id": "project.new"})),
        ("ui.menu.invoke", json!({"id": "project.sample"})),
    ] {
        let r = handle_agent(app, &ctx, method, &params, &scope);
        assert!(r["error"].as_str().unwrap_or_default().contains("a bake is running"), "{method} {params}: {r}");
    }

    assert!(app.session.project_id == project && app.bake.is_some(), "the project and its bake stay");
    app.cancel_bake();
}

/// An agent can't grant or keep its own permission: the consent (`connectAgents`) and the agent
/// settings change only through Edit › Settings' OK, a person's click. Requests over the agent link
/// that open the Settings window or patch the UI state leave them, and the saved file, as they were.
#[test]
fn an_agent_cannot_turn_on_its_own_consent() {
    use texturecraft_automation::agents::{read_connect_agents, read_settings, write_settings};
    let (folder, settings_dir) = (TempDir::new("agent-consent-folder"), TempDir::new("agent-consent-settings"));
    let scope = scope(&folder);
    let mut h = harness(false);
    let ctx = h.ctx.clone();
    let saved = craft::control::agents::AgentSettings::default();
    write_settings(&settings_dir, &saved, false).unwrap();
    let save_dir = settings_dir.to_path_buf();
    let switch = craft::control::agents::AgentSwitch::fixed(false, false);
    let agents = texturecraft_ui_egui::agents::Agents::new(
        Some(settings_dir.to_path_buf()),
        "TextureCraft test".into(),
        switch,
        saved.clone(),
        false,
        Box::new(move |settings, connect| write_settings(&save_dir, settings, connect)),
    );
    h.state_mut().agents = Some(agents);

    let attempts = [
        ("ui.menu.invoke", json!({"id": "ui.settings"})),
        ("ui.set", json!({"windows": {"settings": true}})),
        ("ui.set", json!({"connectAgents": true, "agents": {"connectAgents": true, "controlPort": 7878}})),
        ("command.run", json!({"id": "ui.settings"})),
        ("project.save", json!({"path": format!("../{}/agents.json", settings_dir.file_name().unwrap().to_string_lossy())})),
    ];
    for (method, params) in attempts {
        let app = h.state_mut();
        let _ = handle_agent(app, &ctx, method, &params, &scope);
        h.run_steps(2);
    }
    let app = h.state_mut();
    let agents = app.agents.as_ref().unwrap();
    assert!(!agents.connect_agents() && !agents.allowed(), "an agent request changed the consent");
    assert!(!read_connect_agents(&settings_dir), "an agent request saved a consent");
    assert_eq!(read_settings(&settings_dir), saved, "an agent request changed the saved agent settings");
}
