//! Retain the logical button through release, including outside the original viewport, and queue the commands bound
//! to mouse buttons in input order.

use super::{Bindings, Mouse, bindings, button::from_egui, route::Route};
use craft::keymap::{Active, Button, Click, Key, Lookup, Mods};
use egui::{Context, Event, Pos2, RawInput};

#[derive(Default)]
pub(super) struct Routing {
    pressed: [Option<Route>; 3],
    pub active: Option<(Mouse, Click)>,
    /// The commands of this frame's bound clicks, with the place of each click among the frame's events.
    commands: Vec<(usize, &'static str)>,
}

impl Bindings {
    /// Maps this frame's mouse presses on a viewport to the gestures they are bound to, before the frame's pass reads
    /// them: a press keeps its gesture, delivered as that gesture's default button, through its release; a press bound
    /// to a command becomes a pointer move at its place, and the command is queued ([`Self::take_clicked`]). `over_view`
    /// says whether a point is on the 3D or 2D view; `blocked` that a modal dialog or a popup holds the input.
    pub(crate) fn route_buttons(&mut self, ctx: &Context, input: &mut RawInput, blocked: bool, over_view: impl Fn(Pos2) -> bool) {
        let platform = craft::keymap::egui::platform(ctx);
        let routing = &mut self.routing;
        let (map, layout, mouse) = (&self.map, &self.layout, &self.mouse);
        routing.commands.clear();
        if routing.pressed.iter().all(Option::is_none) {
            routing.active = None;
        }
        if !input.events.iter().any(|event| matches!(event, Event::PointerButton { .. } | Event::WindowFocused(false))) {
            return;
        }
        let mut held = ctx.input(|input| input.keys_down.clone());
        for (index, event) in input.events.iter_mut().enumerate() {
            match event {
                Event::Key { key, pressed, .. } => {
                    if *pressed {
                        held.insert(*key);
                    } else {
                        held.remove(key);
                    }
                }
                Event::PointerButton { button, pressed, pos, modifiers } => {
                    let Some(slot) = routing.pressed.get_mut(*button as usize) else { continue };
                    let route = if !*pressed {
                        slot.take()
                    } else {
                        // Native integrations report modifiers as both held keys and modifier flags
                        let mut keys = held.iter().copied().filter_map(Key::from_egui);
                        let key = keys.next();
                        let single = keys.next().is_none();
                        let click = Click { mods: Mods::from_egui(modifiers, platform), key, button: from_egui(*button) };
                        let paints = click.is_plain() && click.button == Button::Primary;
                        let hit = |click: Click| match map.lookup_click(layout, click, &Active::NONE) {
                            Lookup::Run(command) => Some(command.id),
                            _ => None,
                        };

                        let route = if blocked || !over_view(*pos) {
                            None
                        } else if let Some(id) = single.then(|| hit(click)).flatten().filter(|id| Mouse::of(id).is_none() && !paints) {
                            if let Some(binding) = bindings().iter().find(|binding| binding.id == id) {
                                routing.commands.push((index, binding.id));
                            }
                            // A field editing text ends its edit before the command runs
                            if crate::framework::widget_has_keyboard(ctx) {
                                craft::ui::runtime::focus::release_keyboard(ctx);
                            }
                            Some(Route::Consume)
                        } else {
                            // Unrelated held keys still allow a click with its original modifiers
                            let gesture = |click: Click| {
                                hit(click)
                                    .and_then(|id| Mouse::of(&id))
                                    .or_else(|| (paints && click.key.is_none() && mouse[Mouse::Tool as usize].contains(&click)).then_some(Mouse::Tool))
                            };
                            let action = match (click.key, single) {
                                (None, _) => gesture(click),
                                (Some(_), true) => gesture(click).or_else(|| gesture(Click { key: None, ..click })),
                                (Some(_), false) => gesture(Click { key: None, ..click }),
                            };
                            routing.active = action.map(|action| {
                                let candidates = [click.normalized(layout), click, Click { key: None, ..click }];
                                (action, candidates.into_iter().find(|candidate| mouse[action as usize].contains(candidate)).unwrap_or(click))
                            });
                            routing.active.map(|(action, _)| Route::View(action)).or_else(|| {
                                // Keep unassigned primary/secondary buttons from still using the old tool
                                (click.mods.is_none() && matches!(click.button, Button::Primary | Button::Secondary)).then_some(Route::Consume)
                            })
                        };
                        *slot = route;
                        route
                    };
                    match route {
                        Some(Route::View(action)) => *button = action.spec(platform).2,
                        Some(Route::Consume) => *event = Event::PointerMoved(*pos),
                        None => {}
                    }
                }
                Event::WindowFocused(false) => {
                    routing.pressed.fill(None);
                    routing.active = None;
                    held.clear();
                }
                _ => {}
            }
        }
    }

    /// The commands of this frame's bound clicks, each with its click's place among the frame's events; taken once.
    pub(crate) fn take_clicked(&mut self) -> Vec<(usize, &'static str)> {
        std::mem::take(&mut self.routing.commands)
    }
}

/// The commands the key stage fired (`fired`, each with its key's place among the frame's events, `None` for a source
/// that is not a key) and the commands of the frame's bound clicks (`clicked`, with their places), in input order: a
/// click runs before the first key that came after it; the rest keep their order.
pub(crate) fn in_input_order<T>(fired: Vec<(Option<usize>, T)>, clicked: Vec<(usize, T)>) -> Vec<T> {
    let mut clicked = clicked.into_iter().peekable();
    let mut out = Vec::new();
    for (place, command) in fired {
        if let Some(place) = place {
            while let Some((_, click)) = clicked.next_if(|(at, _)| *at < place) {
                out.push(click);
            }
        }
        out.push(command);
    }
    out.extend(clicked.map(|(_, click)| click));
    out
}
