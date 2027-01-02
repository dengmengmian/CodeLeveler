use leveler_mindspace::memory_engine::{CaptureRange, CaptureStore, MemoryScope, MemoryStorage};

#[test]
fn namespace_isolates_notes_and_resumes_capture_without_a_workspace() {
    let root = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        let memory = MemoryStorage::for_namespace(root.path(), name);
        memory.ensure_initialized().unwrap();
        let store = CaptureStore::open(memory.workspace_dir(), MemoryScope::Workspace).unwrap();
        (memory, store)
    };
    let (a, jobs) = open("../buyer");
    let (b, other) = open("buyer");
    assert_ne!(a.global_dir(), b.global_dir());
    assert!(a.global_dir().starts_with(root.path()));
    let note = a.save_remember_note("Delivery on Monday").unwrap().unwrap();
    assert!(note.starts_with(a.global_dir()));
    jobs.enqueue("order", CaptureRange::try_new(1, 2).unwrap())
        .unwrap();
    drop(jobs);
    assert!(matches!(
        other.cursors("order"),
        Err(leveler_mindspace::memory_engine::CaptureError::Invalid(_))
    ));
    assert_eq!(open("../buyer").1.cursors("order").unwrap().requested, 2);
}
