//! Synthetic B5 lifecycle cases. Every case gets a fresh Vault and a fresh
//! read handle after the mutation. Semantic judgments are tested separately.
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, SpaceKind,
    forget::ForgetReason,
    init_space,
    memory::{
        MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
        forget_memory_note, recall_memory, update_memory_fact,
    },
    promotion::promote_memory_notes,
};
use serde_json::{Value, json};
use std::fs;

fn field<'a>(case: &'a Value, key: &str) -> &'a str {
    case[key].as_str().unwrap()
}

#[test]
#[ignore = "requires a frozen synthetic case from scripts/msm_batch"]
fn apply_quality_case() {
    let case: Value = serde_json::from_str(&std::env::var("LEVELER_MSM_CASE").unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
    let space = init_space(&cfg, "Synthetic", SpaceKind::Personal).unwrap();
    let open = || MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let service = open();
    let actor = MemoryActor::user();
    let now = "2026-03-13T04:00:00Z";
    let scope = match field(&case, "scope") {
        "global" => MemoryScope::Global,
        "project-a" | "project-b" => MemoryScope::Project {
            project_key: field(&case, "scope").into(),
        },
        "bot" => MemoryScope::Bot {
            bot_id: "pilot".into(),
        },
        "bot-project" => MemoryScope::BotProject {
            bot_id: "pilot".into(),
            project_key: "project-a".into(),
        },
        _ => panic!("unsupported scope"),
    };
    let action = field(&case, "action");
    let body = case["input"][0].as_str().unwrap();
    let marker = field(&case, "marker");
    let prior = case["prior"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let draft = || {
        MemoryNoteDraft::new(
            scope.clone(),
            MemoryCategory::General,
            "Workspace record",
            if prior.is_empty() { body } else { &prior },
        )
    };
    let saved = create_memory_note(&service, draft(), &actor, now, false).unwrap();
    assert!(saved.applied());
    let path = cfg.vault_path.join(&saved.path);
    let node = saved.node_id.as_ref().unwrap();
    let read = || fs::read_to_string(&path).unwrap();
    match action {
        "remember" => assert!(read().contains(body)),
        "correct" => {
            let updated = update_memory_fact(
                &service,
                &saved.path,
                field(&case, "old"),
                marker,
                &actor,
                now,
            )
            .unwrap();
            assert!(updated.applied());
            assert_eq!(updated.node_id.as_ref(), Some(node));
            let after = read();
            assert!(after.contains(field(&case, "retain")) && !after.contains(field(&case, "old")));
        }
        "isolate" => {
            let text = read();
            let other = MemoryActor::new("bot:outsider", "bot:outsider");
            assert!(
                forget_memory_note(&service, node, None, &other, ForgetReason::UserRequest)
                    .is_err()
            );
            assert_eq!(read(), text);
        }
        "forget" => {
            forget_memory_note(
                &service,
                node,
                saved.content_hash.as_deref(),
                &actor,
                ForgetReason::Privacy,
            )
            .unwrap();
            assert!(!path.exists());
            service.rebuild_index().unwrap();
            let mut capture = actor.clone();
            capture.actor = "capture".into();
            let retry = create_memory_note(&service, draft(), &capture, now, false);
            assert!(!retry.is_ok_and(|result| result.applied()));
            assert!(!path.exists());
        }
        "promote" => {
            let result = promote_memory_notes(
                &service,
                std::slice::from_ref(node),
                "03-Knowledge",
                "Storage decision",
                body,
                &actor,
                None,
                now,
            )
            .unwrap();
            assert_eq!(result.status, "applied");
            assert!(
                fs::read_to_string(cfg.vault_path.join(result.knowledge_path))
                    .unwrap()
                    .contains(body)
            );
            assert!(read().contains("mkp_status: archived"));
        }
        _ => panic!("not a deterministic case"),
    }
    drop(service);
    let service = open();
    let recall =
        |scopes: &[MemoryScope]| recall_memory(&service, marker, scopes, 6, 1024, 4096).unwrap();
    let hits = recall(std::slice::from_ref(&scope));
    let matched = hits
        .items
        .iter()
        .filter(|item| item.path == saved.path && item.excerpt.contains(marker))
        .count();
    assert_eq!(
        matched,
        usize::from(!matches!(action, "forget" | "promote"))
    );
    if scope != MemoryScope::Global {
        assert!(recall(&[MemoryScope::Global]).items.is_empty());
        assert!(
            recall(&[MemoryScope::Bot {
                bot_id: "outsider".into()
            }])
            .items
            .is_empty()
        );
    }
    if action == "correct" {
        let stale = recall_memory(
            &service,
            field(&case, "old"),
            std::slice::from_ref(&scope),
            5,
            1024,
            4096,
        )
        .unwrap();
        assert!(
            !stale
                .items
                .iter()
                .any(|item| item.excerpt.contains(field(&case, "old")))
        );
    }
    let report = json!({"id":case["case"],"action":action,"scope":scope,"active_hits":matched,
        "revision":saved.revision_id,"after_restart":true,"node":node,
        "knowledge":action=="promote","tombstoned":action=="forget"});
    println!("MSM_QUALITY {report}");
}
