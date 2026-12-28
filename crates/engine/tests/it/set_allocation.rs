//! A texture set larger than memory is refused with a message instead of aborting the app.

use texturecraft_engine::Session;

#[test]
fn a_set_size_that_cannot_be_allocated_fails_the_edit_and_keeps_the_old_set() {
    let mut session = Session::new_project("Huge", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    let old_size = session.doc.project.texture_sets[0].size();

    // The UV buffers of this size need more bytes than any allocation can hold, so nothing is allocated
    let error = session
        .edit("Resize", |session| {
            session.doc.project.texture_set_mut(0)?.set_size(u32::MAX, u32::MAX);
            Ok(())
        })
        .unwrap_err();

    assert!(error.to_string().contains("Not enough memory"), "{error}");
    assert_eq!(session.doc.project.texture_sets[0].size(), old_size, "the edit was rolled back");
    assert_eq!(session.caches[0].size, old_size, "the old cache stays in use");
    assert!(!session.can_undo(), "the failed edit left no history step");
}
