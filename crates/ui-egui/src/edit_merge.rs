//! Undo grouping of a control's edits: each value a pass applies, with the command's `merge` flag, so one gesture is
//! one undo step and a one-step change is its own
//!
//! A gesture's record lives in egui temp memory under its `GestureId` from its `Begin` to its `Commit` or `Cancel`, so
//! a drag whose `Begin` pass changed nothing (its first `Update` rounds back to the start) still opens its own step
//! with its first real change in a later pass, as production's per-press bit did. Gesture ids are unique within a
//! context (ui-contract runtime/edit.rs `next_gesture_id`)

use craft::behavior::{CancelReason, EditEvent, EditEvents, GestureId, GesturePhase, Mixed, Value};
use egui::{Context, Id};

/// What has been seen of one gesture
#[derive(Clone)]
struct Seen<T> {
    /// The value its `Begin` carried; `None` without a seen `Begin` or for a mixed start
    before: Option<T>,
    /// Its `Begin` was seen, so whether it has opened its step is known
    began: bool,
    /// The last value given for it
    last: Option<T>,
}

impl<T: Clone + PartialEq> Seen<T> {
    const UNSEEN: Seen<T> = Seen { before: None, began: false, last: None };

    /// The flag of `value` as the gesture's next applied value, or `None` when it changes nothing: before the first
    /// change it equals the start, after it the last value given
    fn step(&mut self, value: &T) -> Option<bool> {
        let unchanged = match &self.last {
            Some(last) => last == value,
            None => self.before.as_ref() == Some(value),
        };
        if unchanged {
            return None;
        }

        // The first change of a gesture whose `Begin` was seen opens its undo step
        let merge = !(self.began && self.last.is_none());
        self.last = Some(value.clone());
        Some(merge)
    }

    /// Whether a cancel has anything to undo: a gesture seen from its `Begin` that gave nothing changed nothing
    fn applied(&self) -> bool {
        !self.began || self.last.is_some()
    }
}

/// One gesture in a [`merged`] call: its record and whether it ended in this pass
struct Tracked<T> {
    id: GestureId,
    seen: Seen<T>,
    ended: bool,
}

/// The temp-memory key of gesture `id`'s record
fn key(id: GestureId) -> Id {
    Id::unique("edit_merge gesture").with(id)
}

/// Each value `events` apply, in event order, with the command's `merge` flag: `false` opens an undo step, `true`
/// continues the one the gesture opened
///
/// - `Begin` gives nothing; the gesture's first changed `Update` after it, in this pass or a later one, gives `false`
///   and its later changed ones `true`. An `Update` equal to the start before any change, or to the last value given,
///   gives nothing, so a gesture that changes nothing opens no step
/// - An `Update` or `Commit` of a gesture whose `Begin` was never seen gives `true`
/// - A `Commit` gives nothing when it equals the last value given, or, with none given, the value the gesture began
///   with; a click (`Begin` and `Commit` in one pass) is one step, `false`
/// - A `Cancel` gives its `before` with `true`, the edit back to where the gesture began; one whose component was
///   removed or whose value the app changed gives nothing, so the value its owner left stands. The host runs a cancel
///   only while its gesture state says it opened a step and its stored value differs from the `before`: a gesture that
///   changed nothing leaves nothing to undo
/// - A `Set` is its own step: `false`
///
/// Call it once per pass for a control's events: it keeps each running gesture's record in `ctx`'s temp memory and
/// forgets it when the gesture ends
pub(crate) fn merged<T: Value>(ctx: &Context, events: &[EditEvent<T>]) -> Vec<(T, bool)> {
    let mut tracked: Vec<Tracked<T>> = Vec::new();
    let mut out = Vec::new();
    for event in events {
        match event {
            EditEvent::Begin { id, before, .. } => {
                let gesture = gesture(ctx, &mut tracked, *id);
                gesture.seen = Seen { before: before.same().cloned(), began: true, last: None };
                gesture.ended = false;
            }
            EditEvent::Update { id, value, .. } => {
                if let Some(merge) = gesture(ctx, &mut tracked, *id).seen.step(value) {
                    out.push((value.clone(), merge));
                }
            }
            EditEvent::Commit { id, before, after, .. } => {
                let gesture = gesture(ctx, &mut tracked, *id);
                if gesture.seen.last.is_none() && !gesture.seen.began {
                    gesture.seen.before = before.same().cloned();
                }
                if let Some(merge) = gesture.seen.step(after) {
                    out.push((after.clone(), merge));
                }
                gesture.ended = true;
            }
            EditEvent::Cancel { id, reason, before, .. } => {
                let gesture = gesture(ctx, &mut tracked, *id);
                gesture.ended = true;
                let owner_value_stands = matches!(reason, CancelReason::Removed | CancelReason::HostChanged);
                if !owner_value_stands
                    && let Some(Mixed::Same(before)) = before
                    && gesture.seen.applied()
                {
                    out.push((before.clone(), true));
                }
            }
            EditEvent::Set { after, .. } => out.push((after.clone(), false)),
            _ => {}
        }
    }
    ctx.data_mut(|data| {
        for gesture in tracked {
            if gesture.ended {
                data.remove::<Seen<T>>(key(gesture.id));
            } else {
                data.insert_temp(key(gesture.id), gesture.seen);
            }
        }
    });
    out
}

/// The gesture `id` as this call tracks it, read from its record on its first event
fn gesture<'a, T: Value>(ctx: &Context, tracked: &'a mut Vec<Tracked<T>>, id: GestureId) -> &'a mut Tracked<T> {
    let at = match tracked.iter().position(|gesture| gesture.id == id) {
        Some(at) => at,
        None => {
            let seen = ctx.data(|data| data.get_temp::<Seen<T>>(key(id))).unwrap_or(Seen::UNSEEN);
            tracked.push(Tracked { id, seen, ended: false });
            tracked.len() - 1
        }
    };
    &mut tracked[at]
}

/// The value and undo-merge flag of the pass's last edit in a control's `events`, by [`merged`]'s rules: the pass's
/// edit opens an undo step if any of its values does
pub(crate) fn last_edit<T: Value>(ctx: &Context, events: &EditEvents<T>) -> Option<(T, bool)> {
    merged(ctx, events.iter().as_slice()).into_iter().reduce(|(_, merge), (value, next)| (value, merge && next))
}

/// [`merged`] for a gesture that reports a [`GesturePhase`] and no `EditEvent` (the Move on model hold, the projection
/// gizmos): each step is the phase with the value the host computed for it in this pass, a `Begin` with the value at
/// the press and a `Cancel` with the value back at the press
///
/// The rules are [`merged`]'s, with a `Begin` step's value as the start the first change is compared with
pub(crate) fn merged_phases<T: Clone + PartialEq>(steps: &[(GesturePhase, T)]) -> Vec<(T, bool)> {
    let mut gesture = Seen::UNSEEN;
    let mut out = Vec::new();
    for (phase, value) in steps {
        match phase {
            GesturePhase::Begin => gesture = Seen { before: Some(value.clone()), began: true, last: None },
            GesturePhase::Update | GesturePhase::Commit => {
                if let Some(merge) = gesture.step(value) {
                    out.push((value.clone(), merge));
                }
            }
            GesturePhase::Cancel if gesture.applied() => out.push((value.clone(), true)),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::behavior::{CancelReason, EditEvent, GestureId, GesturePhase, Mixed};

    use super::{merged, merged_phases};

    fn begin(id: GestureId, before: i32) -> EditEvent<i32> {
        EditEvent::begin(id, Mixed::Same(before), Arc::from("Value"), None)
    }

    fn set(before: i32, after: i32) -> EditEvent<i32> {
        EditEvent::set(Mixed::Same(before), after, Arc::from("Value"), None)
    }

    /// Each call is one pass of the same context
    #[test]
    fn a_gesture_is_one_step_and_a_set_its_own() {
        let ctx = egui::Context::default();
        let merged = |events: &[EditEvent<i32>]| merged(&ctx, events);

        let drag = GestureId::new(1);
        let first = merged(&[begin(drag, 0), EditEvent::update(drag, 1)]);
        let later = merged(&[EditEvent::update(drag, 2), EditEvent::update(drag, 3)]);
        assert_eq!(first, vec![(1, false)], "the drag's first applied value opens its step");
        assert_eq!(later, vec![(2, true), (3, true)], "a later pass of the drag continues its step");
        let after_drag = merged(&[EditEvent::update(drag, 6), set(6, 7)]);
        assert_eq!(after_drag, vec![(6, true), (7, false)], "a set is its own step, also beside a running gesture");
        let release = merged(&[EditEvent::commit(drag, Mixed::Same(0), 4)]);
        assert_eq!(release, vec![(4, true)], "the release continues the step the drag opened");

        let click = GestureId::new(2);
        let clicked = merged(&[begin(click, 0), EditEvent::commit(click, Mixed::Same(0), 5)]);
        assert_eq!(clicked, vec![(5, false)], "a click is one step of its own");

        let equal = GestureId::new(3);
        let equal_commit = merged(&[begin(equal, 0), EditEvent::update(equal, 4), EditEvent::commit(equal, Mixed::Same(0), 4)]);
        assert_eq!(equal_commit, vec![(4, false)], "a commit equal to the last value given adds nothing");
        assert!(merged(&[EditEvent::commit(equal, Mixed::Same(2), 2)]).is_empty(), "a commit equal to its start changes nothing");
        assert!(merged(&[begin(equal, 2), EditEvent::commit(equal, Mixed::Same(2), 2)]).is_empty(), "a click that changes nothing opens no step");

        let rounded = GestureId::new(4);
        let late_change = merged(&[
            begin(rounded, 1),
            EditEvent::update(rounded, 1),
            EditEvent::update(rounded, 1),
            EditEvent::update(rounded, 2),
            EditEvent::update(rounded, 3),
        ]);
        assert_eq!(late_change, vec![(2, false), (3, true)], "the gesture's first changed value opens its step");

        let slow = GestureId::new(5);
        assert!(merged(&[begin(slow, 1), EditEvent::update(slow, 1)]).is_empty(), "a begin pass that rounds to the start applies nothing");
        assert!(merged(&[EditEvent::update(slow, 1)]).is_empty(), "a later pass still at the start applies nothing");
        let slow_change = merged(&[EditEvent::update(slow, 2)]);
        assert_eq!(slow_change, vec![(2, false)], "the first change in a later pass opens the gesture's own step");
        assert_eq!(merged(&[EditEvent::update(slow, 3)]), vec![(3, true)], "and the next pass continues it");

        let undone = merged(&[EditEvent::cancel(slow, CancelReason::Escape, Some(Mixed::Same(1)))]);
        assert_eq!(undone, vec![(1, true)], "a cancel goes back to the start within the gesture's step");
        let unchanged = GestureId::new(6);
        merged(&[begin(unchanged, 1)]);
        assert!(
            merged(&[EditEvent::cancel(unchanged, CancelReason::Escape, Some(Mixed::Same(1)))]).is_empty(),
            "a cancelled gesture that changed nothing undoes nothing"
        );
        let removed = merged(&[EditEvent::cancel(drag, CancelReason::Removed, Some(Mixed::Same(0)))]);
        assert!(removed.is_empty(), "a removed component keeps its value");
        let host = merged(&[EditEvent::cancel(drag, CancelReason::HostChanged, Some(Mixed::Same(0)))]);
        assert!(host.is_empty(), "the app's own change stands");
    }

    #[test]
    fn a_phase_gesture_merges_like_an_event_gesture() {
        assert!(merged_phases(&[(GesturePhase::Begin, 0)]).is_empty(), "a press alone applies nothing");

        let held = merged_phases(&[(GesturePhase::Begin, 0), (GesturePhase::Update, 1), (GesturePhase::Update, 2)]);
        assert_eq!(held, vec![(1, false), (2, true)], "the first move opens the step and the next continue it");

        let released = merged_phases(&[(GesturePhase::Update, 3), (GesturePhase::Commit, 3)]);
        assert_eq!(released, vec![(3, true)], "a release at the last value adds nothing");

        let cancelled = merged_phases(&[(GesturePhase::Update, 4), (GesturePhase::Cancel, 0)]);
        assert_eq!(cancelled, vec![(4, true), (0, true)], "a cancel applies the value back at the press within the step");
    }
}
