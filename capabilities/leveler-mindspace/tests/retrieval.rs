mod common;

use leveler_mindspace::memory::{MemoryScope, node_memory_info, recall_memory};

fn active(fx: &common::Fixture, path: &str, body: &str) {
    let md = format!(
        "---\nmkp_version: 1\nmkp_type: memory\nmkp_status: active\nmkp_trust: evidence_backed\n---\n{body}"
    );
    common::write_vault(fx, path, &md);
}

#[test]
fn unrelated_project_matches_cannot_consume_an_authorized_page() {
    let fx = common::fixture();
    let service = common::service(&fx);
    for i in 0..86 {
        let path = format!("06-Memory/Projects/other/Preferences/secret{i}.md");
        active(
            &fx,
            &path,
            &format!("# Submarine\nsubmarine document {i}.\n"),
        );
    }
    let path = "06-Memory/Preferences/schedule.md";
    active(
        &fx,
        path,
        "# Schedule\nThe quarterly open house for the submarine engineering team starts at six.",
    );
    service.reconcile().unwrap();
    assert_eq!(service.get_node(path).unwrap().status.as_str(), "active");
    let authorized = |node: &leveler_mindspace::model::Node| {
        node_memory_info(node).is_some_and(|info| info.scope == MemoryScope::Global)
    };
    let captured = service
        .retrieve_candidates("submarine", 2, &authorized)
        .unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].path, path);
    let recalled =
        recall_memory(&service, "submarine", &[MemoryScope::Global], 2, 512, 4096).unwrap();
    assert_eq!(recalled.items.len(), 1);
    assert_eq!(recalled.items[0].path, path);
}

#[test]
fn bounded_recall_includes_the_matched_markdown_fact() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let path = "06-Memory/Preferences/timetable.md";
    let body = format!(
        "# Timetable\n\n{}\nLate service to Auckland starts at 8pm.\n{}",
        "这是早班车路线。\n".repeat(84),
        "Check holidays first.\n".repeat(30)
    );
    active(&fx, path, &body);
    service.reconcile().unwrap();
    assert_eq!(service.get_node(path).unwrap().status.as_str(), "active");
    let recalled = recall_memory(&service, "Auckland", &[MemoryScope::Global], 1, 88, 128).unwrap();
    assert_eq!(recalled.items.len(), 1);
    let text = &recalled.items[0].excerpt;
    assert!(text.contains("Auckland starts at 8pm."), "{text}");
    assert!(text.len() <= 88);
    assert_eq!(recalled.total_bytes, text.len());
}
