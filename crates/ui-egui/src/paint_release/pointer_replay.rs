use std::collections::HashMap;

use egui::{Context, Event, ViewportId};

/// Track original and delivered times for queued pointer input without changing the egui clock.
#[derive(Default)]
pub(super) struct PointerReplay {
    presses: HashMap<ViewportId, (f64, f64)>,
    releases: HashMap<ViewportId, (f64, f64)>,
}

impl PointerReplay {
    /// Forgets the windows that closed.
    pub(super) fn retain_viewports(&mut self, open: impl Fn(&ViewportId) -> bool) {
        self.presses.retain(|id, _| open(id));
        self.releases.retain(|id, _| open(id));
    }

    /// How long the queued frame of `events`, which came at `time`, waits from `now` before it replays, so a replayed
    /// press is as long and a replayed click run as far apart as the user made them; `None` when it replays now.
    pub(super) fn wait(&mut self, viewport: ViewportId, time: Option<f64>, events: &[Event], now: Option<f64>, ctx: &Context) -> Option<f64> {
        let (Some(time), Some(now)) = (time, now) else { return None };
        let first_button = || {
            events.iter().find_map(|event| match event {
                Event::PointerButton { pressed, .. } => Some(*pressed),
                _ => None,
            })
        };

        // A long hold must still exceed egui's click duration when its release is delivered
        if let Some(&(original, replayed)) = self.presses.get(&viewport)
            && first_button() == Some(false)
        {
            let max_duration = ctx.options(|options| options.input_options.max_click_duration);
            let elapsed = now - replayed;
            if time - original > max_duration && elapsed <= max_duration {
                return Some(max_duration - elapsed);
            }
        }

        let &(original, replayed) = self.releases.get(&viewport)?;
        let delay = ctx.options(|options| options.input_options.max_double_click_delay);
        if now - replayed >= delay {
            self.releases.remove(&viewport);
            return None;
        }

        (time - original >= delay && first_button().is_some()).then_some(replayed + delay - now)
    }

    /// A live frame with a button or a focus loss ends the replayed press it follows.
    pub(super) fn deliver_live(&mut self, viewport: ViewportId, events: &[Event]) {
        if self.presses.contains_key(&viewport) && events.iter().any(|event| matches!(event, Event::PointerButton { .. } | Event::WindowFocused(false))) {
            self.presses.remove(&viewport);
        }
    }

    /// Notes the presses and releases of a replayed frame with the time they came and the time they replay.
    pub(super) fn deliver_queued(&mut self, viewport: ViewportId, time: Option<f64>, now: Option<f64>, events: &[Event]) {
        for event in events {
            match (event, time.zip(now)) {
                (Event::PointerButton { pressed: true, .. }, Some(times)) => {
                    self.presses.insert(viewport, times);
                }
                (Event::PointerButton { pressed: false, .. }, times) => {
                    self.presses.remove(&viewport);
                    if let Some(times) = times {
                        self.releases.insert(viewport, times);
                    }
                }
                (Event::PointerButton { .. } | Event::WindowFocused(false), _) => {
                    self.presses.remove(&viewport);
                }
                _ => {}
            }
        }
    }
}
