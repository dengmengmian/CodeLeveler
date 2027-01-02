//! Child process for scripts/msm_batch/resilience.py. No signal handling or
//! graceful cleanup: the parent checks a nonce + PID before sending SIGKILL.
#![cfg(feature = "test-crash-barrier")]

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    forget_memory_note, recall_memory, transition_memory_note, update_memory_fact,
};
use leveler_mindspace::model::{
    DecisionAction, EvidenceLevel, ProposalState, Source, SourceKind, SourceStatus,
};
use leveler_mindspace::promotion::propose_memory_promotion;
use leveler_mindspace::proposal::decide_proposal;
use leveler_mindspace::{
    ForgetReason, MindSpaceConfig, MindSpaceService, NodeStatus, SpaceKind, init_space,
    now_utc_rfc3339,
};
use serde_json::{Value, json};

use leveler_mindspace::memory_engine::test_barrier::{arm, child_context};
use std::{fs, path::Path};

#[test]
#[ignore = "driven by scripts/msm_batch/resilience.py"]
fn checkpoint() {
    let (home, num, phase) = child_context();
    let outcome = vault_operation(&home, num, &phase);
    assert_eq!(phase, "recovery", "missed K{num:02}");
    println!("MSM_RECOVERY {outcome}");
}

fn draft(title: &str, body: &str) -> MemoryNoteDraft {
    MemoryNoteDraft::new(MemoryScope::Global, MemoryCategory::Decisions, title, body)
}

fn vault_operation(home: &Path, n: u8, phase: &str) -> Value {
    let cfg =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    if phase == "seed" {
        init_space(&cfg, "Recovery", SpaceKind::Personal).unwrap();
    } else if phase == "interrupted" {
        arm(home);
    }
    let s = MindSpaceService::open_existing(&cfg, None).unwrap();
    let sid = &s.space().space_id;
    let actor = MemoryActor::user();
    let now = &now_utc_rfc3339();
    let write = |draft| {
        create_memory_note(&s, draft, &actor, now, false)
            .unwrap()
            .node_id
            .unwrap()
    };
    let key = home.join("target-id");
    if phase == "seed" {
        let guard = write(draft("Control", "- unrelatedfact"));
        let guard = s.get_node(&guard).unwrap();
        fs::write(
            home.join("guard"),
            format!("{} {}", guard.node_id, guard.content_hash),
        )
        .unwrap();
        let mut original = draft("Original", "- amberfact\n- userguard");
        if matches!(n, 21..=23) {
            let source_id = leveler_mindspace::ids::new_id("src").unwrap();
            s.state()
                .insert_source(&Source {
                    schema_version: 1,
                    source_id: source_id.clone(),
                    space_id: sid.clone(),
                    kind: SourceKind::AgentSessionTurn,
                    locator: json!({"kind":"test"}),
                    content_hash: Some(leveler_mindspace::exchange::hash_bytes(b"amberfact")),
                    artifact_ref: None,
                    captured_at: now.clone(),
                    evidence_level: EvidenceLevel::Observed,
                    verification_note: None,
                    status: SourceStatus::Active,
                })
                .unwrap();
            original.source_ids.push(source_id);
        }
        let id = write(original);
        fs::write(&key, &id).unwrap();
        let file = cfg.vault_path.join(s.get_node(&id).unwrap().path);
        if n == 9 {
            transition_memory_note(&s, &id, None, NodeStatus::Archived, &actor, now).unwrap();
        }
        if n == 10 {
            assert!(s.reconcile().unwrap().index_synced);
            let text = fs::read_to_string(&file).unwrap();
            fs::write(&file, format!("{text}\n- manuallyedited\n")).unwrap();
        }
        arm(home);
        match n {
            1..=4 | 30 => {
                write(draft("New", "- crimsonfact"));
            }
            5 => {
                update_memory_fact(&s, &id, "amberfact", "crimsonfact", &actor, now).unwrap();
            }
            6 => {
                let mut replacement = draft("New", "- crimsonfact");
                replacement.supersedes = Some(id);
                write(replacement);
            }
            7 | 8 => {
                forget_memory_note(&s, &id, None, &actor, ForgetReason::UserRequest).unwrap();
            }
            9 => {
                transition_memory_note(&s, &id, None, NodeStatus::Active, &actor, now).unwrap();
            }
            10 => {
                s.try_reconcile_changed_path(&s.get_node(&id).unwrap().path)
                    .unwrap()
                    .unwrap();
            }
            21..=23 => {
                let proposal = propose_memory_promotion(
                    &s,
                    &[id],
                    "03-Knowledge",
                    "Memo",
                    "- Durableknowledge",
                    &MemoryActor::new("dream", "usr_local"),
                    now,
                )
                .unwrap()
                .unwrap();
                decide_proposal(
                    s.state(),
                    sid,
                    &proposal.proposal_id,
                    &proposal.content_hash,
                    DecisionAction::Approve,
                    "usr_local",
                    None,
                    now,
                )
                .unwrap();
                s.commit_proposal(&proposal.proposal_id).unwrap();
            }
            29 => {
                s.rebuild_index().unwrap();
            }
            _ => unreachable!(),
        }
        panic!("missed checkpoint K{n:02}");
    }
    let report = s.reconcile().unwrap();
    assert!(report.index_synced && !report.truncated, "{report:?}");
    let pending = s
        .state()
        .list_commit_intents(sid, &["prepared", "exchanged", "critical"])
        .unwrap();
    assert!(pending.is_empty(), "{pending:?}");
    let guard = fs::read_to_string(home.join("guard")).unwrap();
    let (guard_id, hash) = guard.split_once(' ').unwrap();
    let control = s.get_node(guard_id).unwrap();
    assert_eq!(s.vault().read_node_file(&control.path).unwrap().1, hash);
    let id = fs::read_to_string(&key).unwrap();
    let count = |query: &str| {
        recall_memory(&s, query, &[MemoryScope::Global], 10, 1024, 8192)
            .unwrap()
            .items
            .len()
    };
    assert_eq!(count("unrelatedfact"), 1);
    let amber = count("amberfact");
    let crimson = count("crimsonfact");
    let edited = n == 23 && std::env::var_os("MSM_EDIT_AFTER_CRASH").is_some();
    assert_eq!(amber, usize::from(edited || !matches!(n, 5 | 6 | 8 | 23)));
    assert_eq!(crimson, usize::from(matches!(n, 3..=6 | 30)));
    if n == 5 {
        assert_eq!(count("userguard"), 1);
    }
    if n == 6 {
        assert_eq!(s.get_node(&id).unwrap().status, NodeStatus::Superseded);
    }
    if n == 8 {
        assert_eq!(count("userguard"), 0);
    }
    if n == 9 {
        assert_eq!(s.get_node(&id).unwrap().status, NodeStatus::Active);
    }
    if n == 10 {
        assert_eq!(count("manuallyedited"), 1);
    }
    if n == 23 {
        assert_eq!(
            s.get_node(&id).unwrap().status,
            if edited {
                NodeStatus::Active
            } else {
                NodeStatus::Archived
            }
        );
        assert_eq!(count("manualaftercrash"), usize::from(edited));
        let target = s.get_node("03-Knowledge/Memo.md").unwrap();
        let links = s.state().list_relations(sid).unwrap();
        assert_eq!(
            links
                .iter()
                .filter(|r| r.from_node_id == target.node_id
                    && r.to_node_id == id
                    && r.relation_type == leveler_mindspace::model::RelationType::DerivedFrom)
                .count(),
            1
        );
    }
    let mut knowledge = json!(null);
    if matches!(n, 21..=23) {
        let proposals:Vec<_>=s.state().list_proposals(sid,None).unwrap().into_iter()
          .filter(|p| p.changes.iter().any(|c| {
              matches!(c,leveler_mindspace::model::Change::WriteNode {path,..} if path=="03-Knowledge/Memo.md")
          })).collect();
        assert_eq!(proposals.len(), usize::from(n > 21));
        assert_eq!(s.get_node("03-Knowledge/Memo.md").is_ok(), n == 23);
        if let Some(p) = proposals.first() {
            assert_eq!(
                p.state,
                if n == 22 {
                    ProposalState::Pending
                } else {
                    ProposalState::Applied
                }
            );
            let events = s.state().list_proposal_events(&p.proposal_id).unwrap();
            knowledge = json!({"state":p.state.as_str(),"events":events.len()});
        }
    }
    json!({"original":amber,"replacement":crimson,"control_hash":hash,"pending_intents":0,"knowledge":knowledge})
}
