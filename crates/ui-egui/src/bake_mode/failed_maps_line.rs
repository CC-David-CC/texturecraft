//! The line above the Bake button after a bake in which maps failed, read from the Baking Log, so the next clean bake or another project clears it

use craft::theme::variant::Tone;
use craft::ui::contract::Politeness;
use craft::ui::layout::Placed;
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout, NoticeOutput};
use texturecraft_engine::bake::BakeMapState;

use crate::TextureCraftApp;
use crate::docking::Panel;
use crate::i18n::{tr, trf};

/// The card above the bake bar when the last bake left failed maps, with a link that opens the Baking Log; its link
/// press leaves in `out`, for [`apply`]. `None` while a bake runs or nothing failed
pub(crate) fn failed_maps_line<'c>(app: &'c TextureCraftApp, out: &'c mut Option<NoticeOutput>) -> Option<Placed<'c>> {
    if app.bake_progress().is_some() {
        return None;
    }

    let text = failed_text(app)?;
    let card = Notice::new(Tone::Bad, text).layout(NoticeLayout::Card).announce(Politeness::Polite).action(NoticeAction::new(tr("Open the Baking Log")));
    Some(Placed::with_output("bake_failed_maps", card, out))
}

/// Opens the Baking Log when the line's link was taken
pub(crate) fn apply(app: &mut TextureCraftApp, output: &NoticeOutput) {
    if output.action == Some(0) {
        app.ui.dock.focus(Panel::BakingLog);
    }
}

/// What failed in the Baking Log's latest bake: the failed maps and the one set they belong to, or how many sets
fn failed_text(app: &TextureCraftApp) -> Option<String> {
    let mut failed = app.session.bake_log.maps.iter().filter(|row| matches!(row.state, BakeMapState::Failed(_)));
    let first = failed.next()?;
    let mut sets = vec![first.texture_set];
    sets.extend(failed.map(|row| row.texture_set));

    let maps = sets.len();
    sets.sort_unstable();
    sets.dedup();

    Some(match (maps, sets.len()) {
        (1, _) => trf("1 map of {set} failed.", &[("set", &first.set_name)]),
        (_, 1) => trf("{n} maps of {set} failed.", &[("n", &maps), ("set", &first.set_name)]),
        (_, count) => trf("{n} maps of {count} texture sets failed.", &[("n", &maps), ("count", &count)]),
    })
}
