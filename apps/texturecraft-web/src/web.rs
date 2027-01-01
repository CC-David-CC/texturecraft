//! The eframe web runner: canvas lookup, backend selection, the loading screen's startup steps,
//! the page's command API, browser shortcuts the app takes over, the unsaved-changes guard on
//! close, and startup errors shown in the page.

use eframe::egui;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc::{Sender, TryRecvError};

use craft::automation::{ControlChannel, ControlRequest, Dispatch};
use craft::web_api::methods::Methods;
use craft::web_api::page::{PageApi, Request};
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;

use crate::account::{self, AccountView};
use crate::account_port::AccountPort;

const CANVAS_ID: &str = "texturecraft_canvas";
const LOADING_ID: &str = "texturecraft_loading";
const STATUS_ID: &str = "texturecraft_status";
const PROGRESS_ID: &str = "texturecraft_progress";

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    capture_app_shortcuts();
    let hosted = query().trim_start_matches('?').split('&').any(|item| item == "host=webos-account");
    if !hosted {
        guard_unsaved_changes();
    }
    wasm_bindgen_futures::spawn_local(async move {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };

        let result = match document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) {
            Some(canvas) => run(canvas, hosted).await,
            None => Err(format!("the page has no <canvas id=\"{CANVAS_ID}\">")),
        };
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => {
                    log::error!("TextureCraft failed to start: {e}");
                    el.set_text_content(Some(&format!(
                        "TextureCraft failed to start: {e}. It needs a browser with WebGPU (current Chrome, Edge or Safari) or at least WebGL2."
                    )));
                }
            }
        }
    });
}

async fn run(canvas: web_sys::HtmlCanvasElement, hosted: bool) -> Result<(), String> {
    // The WebAssembly has downloaded and compiled when this runs.
    let icon_font = bundle_asset("Phosphor.ttf", include_bytes!("../../../vendor/egui-phosphor/res/Phosphor.ttf").len()).await?;
    let studio = bundle_asset("studio_small_09_512.hdr", include_bytes!("../../../assets/hdr/studio_small_09_512.hdr").len())
        .await
        .inspect_err(|error| log::warn!("{error}. Using procedural studio lighting"))
        .ok();
    texturecraft_ui_egui::web_assets::install(icon_font, studio);

    let (session, account) = if hosted {
        step(0.5, "Opening the account project…").await;
        let port = AccountPort::connect()?;
        let (session, identity) = account::open(&port).await?;
        (session, Some((port, identity)))
    } else {
        step(0.5, "Preparing the app…").await;
        (Session::closed().map_err(|e| e.to_string())?, None)
    };
    step(0.8, "Starting the renderer…").await;
    let mut options = eframe::WebOptions::default();
    if query().contains("webgl")
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
    {
        create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }
    let port = account.as_ref().map(|(port, _)| port.clone());
    let started = eframe::WebRunner::new()
        .start(
            canvas,
            options,
            Box::new(|cc| {
                texturecraft_ui_egui::framework::install_headless(&cc.egui_ctx);
                let (mut app, account) = if let Some(port) = port {
                    port.wake_on(cc.egui_ctx.clone());
                    let view = AccountView::new(port);
                    let app = TextureCraftApp::new_for_account(cc, session, view.project_service(cc.egui_ctx.clone()));
                    (app, Some(view))
                } else {
                    (TextureCraftApp::new(cc, session), None)
                };
                if let Some(rs) = &cc.wgpu_render_state {
                    let backend = rs.adapter.get_info().backend;
                    log::info!("TextureCraft: wgpu backend {backend:?}");
                    if backend == eframe::wgpu::Backend::Gl {
                        app.banner = Some(texturecraft_ui_egui::Banner::WebGl);
                    }
                }
                if account.is_none() {
                    let (requests, received) = std::sync::mpsc::channel();

                    app.control = Some(ControlChannel::new(received));
                    if let Err(e) = Rc::new(PageApi::new("texturecraft", page_methods(), page_request(requests, cc.egui_ctx.clone()))).install() {
                        log::warn!("couldn't install window.texturecraft: {e:?}");
                    }
                }
                Ok(Box::new(Editor { app, account }))
            }),
        )
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")));
    if let Some((port, identity)) = account {
        match &started {
            Ok(()) => port.publish("started", identity, None)?,
            Err(error) => port.startup_failed(error),
        }
    }
    started
}

struct Editor {
    app: TextureCraftApp,
    account: Option<AccountView>,
}

impl eframe::App for Editor {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.account.as_ref().is_some_and(AccountView::suspended) {
            raw.events.clear();
            raw.dropped_files.clear();
            return;
        }

        // The editor prepares the menu, shortcuts and theme before each egui pass
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(account) = &mut self.account {
            account.poll(&mut self.app);
            if account.suspended() {
                return;
            }
        }
        self.app.logic(ctx, frame);
        if let Some(account) = &mut self.account
            && let Err(error) = account.publish_state(&self.app)
        {
            self.app.toast(error, true);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.account.as_ref().is_some_and(AccountView::suspended) {
            return;
        }
        self.app.ui(ui, frame);
    }

    fn persist_egui_memory(&self) -> bool {
        self.app.persist_egui_memory()
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }
}

/// How often a page request looks for the app's reply, in milliseconds: the app answers between
/// frames, and a page request has no thread to block on.
const REPLY_POLL_MS: i32 = 10;

/// The control methods behind `window.texturecraft`'s functions: TextureCraft's own method names
/// (the control table in `texturecraft_ui_egui::control`), not the engine names of
/// [`Methods::default`].
fn page_methods() -> Methods {
    Methods {
        commands: Some("command.list"),
        // `execute` sends `{command, params}`, while `command.run` reads `{id, params}`: the page
        // runs commands through `request("command.run", {id, params})`.
        execute: None,
        doc_inspect: Some("session.inspect"),
        ui_inspect: Some("ui.inspect"),
        // PLAN: decision #37 has `ScreenshotParams::from_params` accept the page's `data` field.
        screenshot: Some("ui.screenshot"),
    }
}

/// The page's control requests: each goes to the app's control channel as the desktop server's
/// would, and the page awaits its reply. A call the page stops waiting for (its timeout) is given
/// up, so the app never runs it late after the page was told it failed.
fn page_request(control: Sender<ControlRequest>, ctx: eframe::egui::Context) -> Request {
    Rc::new(move |method: String, params: Value| -> Pin<Box<dyn Future<Output = Value>>> {
        let (request, reply) = ControlRequest::new(method, params);
        let abandon = GiveUpOnDrop(request.dispatch.clone());
        let sent = control.send(request).is_ok();
        // The app drains its channel between frames: wake it.
        ctx.request_repaint();
        Box::pin(async move {
            let _abandon = abandon;
            if !sent {
                return json!({"ok": false, "error": "TextureCraft is no longer running"});
            }
            loop {
                match reply.try_recv() {
                    Ok(answer) => return answer,
                    Err(TryRecvError::Disconnected) => return json!({"ok": false, "error": "TextureCraft dropped the request without an answer"}),
                    Err(TryRecvError::Empty) => wait(REPLY_POLL_MS).await,
                }
            }
        })
    })
}

/// Gives a page request up when its future goes away: a request still queued is then answered as
/// expired and never runs ([`Dispatch::give_up`]); one already running is unaffected.
struct GiveUpOnDrop(Dispatch);

impl Drop for GiveUpOnDrop {
    fn drop(&mut self) {
        let _ = self.0.give_up();
    }
}

/// Reads an asset preloaded alongside the Wasm from the packaged site's own URL prefix.
async fn bundle_asset(name: &str, expected_bytes: usize) -> Result<Vec<u8>, String> {
    use wasm_bindgen_futures::JsFuture;
    let window = web_sys::window().ok_or_else(|| "no browser window".to_owned())?;
    let error = |value: wasm_bindgen::JsValue| format!("loading {name} failed: {value:?}");
    let response = JsFuture::from(window.fetch_with_str(name)).await.map_err(error)?.dyn_into::<web_sys::Response>().map_err(error)?;
    if !response.ok() {
        return Err(format!("loading {name} returned HTTP {}", response.status()));
    }

    let buffer = JsFuture::from(response.array_buffer().map_err(error)?).await.map_err(error)?;
    let bytes = js_sys::Uint8Array::new(&buffer);
    if bytes.length() as usize != expected_bytes {
        return Err(format!("packaged {name} has {} bytes, expected {expected_bytes}", bytes.length()));
    }

    Ok(bytes.to_vec())
}

/// Show a startup step on the loading screen and let the browser paint it before the next
/// (blocking) step runs.
async fn step(progress: f32, status: &str) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    if let Some(el) = document.get_element_by_id(STATUS_ID) {
        el.set_text_content(Some(status));
    }
    if let Some(el) = document.get_element_by_id(PROGRESS_ID) {
        let _ = el.set_attribute("value", &progress.to_string());
    }
    // A timer longer than a frame lets the browser paint the step before work resumes.
    wait(20).await;
}

/// Resumes after `ms` milliseconds on a browser timer. Not `requestAnimationFrame`: it never fires
/// in a background tab, which would stall startup and page requests.
async fn wait(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// The app's shortcuts (Ctrl+S, Ctrl+O, Ctrl+D, F5…) would also trigger the browser's own
/// actions; take them first. Copy, cut and paste stay with the browser, which turns them into
/// the clipboard events egui reads. Shortcuts the browser reserves (Ctrl+N, Ctrl+T, Ctrl+W)
/// never reach the page.
fn capture_app_shortcuts() {
    let Some(window) = web_sys::window() else { return };
    let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|e: web_sys::KeyboardEvent| {
        let key = eframe::egui::Key::from_name(&e.key()).or_else(|| eframe::egui::Key::from_name(&e.code()));
        let Some(key) = key else { return };
        let mods = eframe::egui::Modifiers {
            alt: e.alt_key(),
            ctrl: e.ctrl_key(),
            shift: e.shift_key(),
            mac_cmd: e.meta_key(),
            command: e.ctrl_key() || e.meta_key(),
        };
        if texturecraft_ui_egui::keymap::captured(mods, key) {
            e.prevent_default();
        }
    });
    let options = web_sys::AddEventListenerOptions::new();
    options.set_capture(true);
    if let Err(e) = window.add_event_listener_with_callback_and_add_event_listener_options("keydown", on_key.as_ref().unchecked_ref(), &options) {
        log::warn!("couldn't take over the browser's shortcuts: {e:?}");
    }
    // The listener lives as long as the page.
    on_key.forget();
}

/// Closing or reloading the tab with unsaved changes makes the browser ask first (it shows its
/// own message; pages can't word it).
fn guard_unsaved_changes() {
    let Some(window) = web_sys::window() else { return };
    let on_unload = Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(|e: web_sys::BeforeUnloadEvent| {
        if texturecraft_ui_egui::web_files::unsaved() {
            e.prevent_default();
            // Browsers that predate `preventDefault` here read the return value.
            e.set_return_value("unsaved");
        }
    });
    if let Err(e) = window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()) {
        log::warn!("couldn't guard unsaved changes on close: {e:?}");
    }
    on_unload.forget();
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}
