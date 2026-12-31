//! Thirty logical days in one vault. Only deterministic capture and Dream
//! replies are scripted. All memory state changes use the production service.
use super::*;
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, SpaceKind,
    forget::ForgetReason,
    init_space,
    memory::{
        MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
        forget_memory_note, recall_memory, transition_memory_note, update_memory_fact,
    },
    model::NodeStatus,
    promotion::promote_memory_notes,
};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
#[ignore = "child process for the month simulation"]
fn month_reader() {
    let home = PathBuf::from(std::env::var_os("MSM_MONTH_READER_HOME").unwrap());
    let cfg =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = std::env::var("MSM_MONTH_SPACE").unwrap();
    let reader = MindSpaceService::open_existing(&cfg, Some(&space)).unwrap();
    assert!(has(&reader, &MemoryScope::Global, "Evening"));
    println!("READER_READY");
    std::io::stdout().flush().unwrap();
    let mut barrier = String::new();
    std::io::stdin().read_line(&mut barrier).unwrap();
}

fn crash_reader(h: &Harness, space: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "month::month_reader", "--nocapture"])
        .env("MSM_MONTH_READER_HOME", &h.home)
        .env("MSM_MONTH_SPACE", space)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    assert!(
        output
            .lines()
            .any(|line| line.unwrap().contains("READER_READY"))
    );
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert!(!status.success());
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(9)
    );
}

fn project(key: &str) -> MemoryScope {
    MemoryScope::Project {
        project_key: key.into(),
    }
}

fn has(service: &MindSpaceService, scope: &MemoryScope, word: &str) -> bool {
    recall_memory(service, word, std::slice::from_ref(scope), 4, 512, 2048)
        .unwrap()
        .items
        .iter()
        .any(|item| item.excerpt.contains(word))
}

async fn dream(h: &Harness) {
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::RunMemoryDream {
            session_id: h.session.clone(),
            query_id: None,
            batch: false,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let RuntimeEvent::MemoryActionFinished { result, .. } = events.recv().await.unwrap()
            {
                assert!(
                    result.ok || result.message.contains("no new memory content"),
                    "{result:?}"
                );
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[test]
fn month_of_personal_memory() {
    // Finish the parent's process-wide HOME setup before spawning. The child
    // gets its own OnceLock, so its harness never shares the Dream test's DB.
    let env = isolated_env::IsolatedTestEnv::init_process("msm-memory-dream");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "month::simulate_month",
            "--nocapture",
            "--format=terse",
        ])
        .envs(env.child_environment())
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "month simulation failed ({}):\n{stdout}\n{stderr}",
        output.status
    );

    // An unmatched libtest filter also exits successfully. Require every day
    // in order and forward the exact records expected by the batch runner.
    let mut days = 0;
    println!();
    for line in stdout.lines() {
        if let Some(data) = line.strip_prefix("MSM_DAY ") {
            let record: serde_json::Value = serde_json::from_str(data).unwrap();
            days += 1;
            assert_eq!(record["id"], format!("SIM-D{days:02}"));
            println!("{line}");
        }
    }
    assert_eq!(days, 30, "incomplete month simulation:\n{stdout}\n{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "child process for the month simulation"]
async fn simulate_month() {
    let h = harness().await;
    let config = MindSpaceConfig::for_paths(h.vault_root(), h.home.join("mindspace/state"));
    let space = init_space(&config, "Monthly fixture", SpaceKind::Personal).unwrap();
    let open = || MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    let workspace = leveler_app::memory::workspace::workspace_dir_name(&h.workspace);
    open()
        .state()
        .bind_workspace(&format!("codeleveler:{workspace}"), &space.space_id)
        .unwrap();
    let global = MemoryScope::Global;
    let a = project(&leveler_app::memory::workspace::workspace_dir_name(
        &h.workspace,
    ));
    let b = project("workspace-b");
    let bot = MemoryScope::Bot {
        bot_id: "pilot".into(),
    };
    let owner = MemoryActor::user();
    let mut paths = std::collections::BTreeMap::new();
    let mut seen = 0;
    for day in 1..=30 {
        let now = format!("2026-04-{day:02}T12:00:00Z");
        let service = open();
        let add = |scope: &MemoryScope, title: &str, body: &str| {
            let note =
                MemoryNoteDraft::new(scope.clone(), MemoryCategory::Preferences, title, body);
            let result = create_memory_note(&service, note, &owner, &now, false).unwrap();
            assert!(result.applied(), "{result:?}");
            result.path
        };
        let change = |path: &str, old: &str, new: &str| {
            let updated = update_memory_fact(&service, path, old, new, &owner, &now).unwrap();
            assert!(updated.applied(), "{updated:?}");
            assert!(!has(&service, &global, old));
            assert!(has(&service, &global, new));
        };
        match day {
            1 => {
                paths.insert(
                    1,
                    add(
                        &global,
                        "Profile",
                        "- City: Greenlake\n- Occupation: Designer\n- Morning: Sunrise",
                    ),
                );
            }
            2 => {
                paths.insert(2, add(&global, "Family", "My sister's studio is Bluebell."));
            }
            3 => {
                paths.insert(3, add(&global, "Tea", "I prefer Oolong."));
            }
            4 => {
                paths.insert(
                    4,
                    add(&a, "Delivery", "Project Alpha deploys to Riverbank."),
                );
            }
            5 => {
                paths.insert(5, add(&b, "Delivery", "Project Beta deploys to Westbay."));
            }
            6 => {
                paths.insert(6, add(&a, "Decision", "We use Postgres for inventory."));
            }
            7 => {
                h.server.push(text_response("Greenlake")).await;
                let turn = h.submit(&h.session, "What city is on my Profile?").await;
                assert!(
                    h.server
                        .request_bodies()
                        .await
                        .iter()
                        .any(|r| r.contains("Greenlake")),
                    "missing profile on day seven, turn {turn:?}"
                );
            }
            8 => {
                let private = MemoryNoteDraft::new(
                    bot.clone(),
                    MemoryCategory::Profile,
                    "Routing",
                    "Route via Mapleleaf.",
                );
                let principal = MemoryActor::new("bot:pilot", "bot:pilot");
                assert!(
                    create_memory_note(&service, private, &principal, &now, false)
                        .unwrap()
                        .applied()
                );
                assert!(!has(&service, &global, "Mapleleaf"));
            }
            9 => {
                assert!(has(&service, &global, "Bluebell"));
                assert!(has(&service, &bot, "Mapleleaf"));
            }
            10 => {
                let mut plan = MemoryNoteDraft::new(
                    global.clone(),
                    MemoryCategory::Daily,
                    "Tentative",
                    "Visit Northport if dry.",
                );
                plan.status = NodeStatus::Draft;
                assert!(
                    create_memory_note(&service, plan, &owner, &now, false)
                        .unwrap()
                        .applied()
                );
                assert!(!has(&service, &global, "Northport"));
            }
            11 => {
                paths.insert(
                    11,
                    add(&global, "Long goal", "Complete the Ridgeway trail."),
                );
            }
            12 => change(&paths[&1], "Sunrise", "Midday"),
            13 => change(&paths[&1], "Designer", "Cartographer"),
            14 => change(&paths[&1], "Greenlake", "Silverlake"),
            15 => change(&paths[&3], "Oolong", "Sencha"),
            16 => {
                h.server.clear().await;
                h.server.push(text_response("Hello")).await;
                for n in 0..20 {
                    let event = h.submit(&h.session, &format!("Hello again {n}")).await;
                    assert!(
                        matches!(
                            event,
                            RuntimeEvent::TurnAnswered
                                | RuntimeEvent::TurnCompleted
                                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                        ),
                        "{event:?}"
                    );
                }
                // The mock server repeats its final response until cleared.
                h.server.clear().await;
                h.server.push(capture_response(json!([]))).await;
                h.flush().await;
                h.server.clear().await;
                assert!(!has(&service, &global, "Hello"));
            }
            17 => {
                let mut replay = MemoryNoteDraft::new(
                    global.clone(),
                    MemoryCategory::Preferences,
                    "Tea",
                    "I prefer Sencha.",
                );
                replay.node_id = Some(service.get_node(&paths[&3]).unwrap().node_id);
                let duplicate = create_memory_note(&service, replay, &owner, &now, false).unwrap();
                assert_eq!(duplicate.path, paths[&3]);
                assert_eq!(duplicate.status, "existing");
                assert_eq!(
                    recall_memory(
                        &service,
                        "Sencha",
                        std::slice::from_ref(&global),
                        5,
                        512,
                        4096
                    )
                    .unwrap()
                    .items
                    .len(),
                    1
                );
            }
            18 => {
                for input in [
                    "Use Cargo for the build.",
                    "Format the library with rustfmt.",
                ] {
                    h.server.clear().await;
                    h.server.push(text_response("Understood")).await;
                    let event = h.submit(&h.session, input).await;
                    assert!(
                        matches!(
                            event,
                            RuntimeEvent::TurnAnswered
                                | RuntimeEvent::TurnCompleted
                                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                        ),
                        "{event:?}"
                    );
                }
                h.server.clear().await;
                h.server.push(capture_response(json!([{
                    "type":"project","category":"decisions","basis":"stated","topic_hint":"Build",
                    "statement":"Use Cargo for the build.",
                    "keywords":["build"],"aliases":[],"body":null
                },{
                    "type":"project","category":"decisions","basis":"stated","topic_hint":"Format",
                    "statement":"Format the library with rustfmt.",
                    "keywords":["format"],"aliases":[],"body":null
                }]))).await;
                h.server.push(capture_response(json!([]))).await;
                let key = format!("memory-dream:{}", space.space_id);
                let lease = service
                    .state()
                    .acquire_scope_lease(
                        &key,
                        "fixture",
                        leveler_core::now().timestamp(),
                        Duration::from_secs(180),
                    )
                    .unwrap();
                h.flush().await;
                h.server.clear().await;
                service
                    .state()
                    .release_scope_lease(&key, &lease.owner, lease.generation)
                    .unwrap();
                assert!(has(&service, &a, "rustfmt"));
            }
            19 => {
                let p = config.vault_path.join(&paths[&2]);
                fs::write(
                    &p,
                    fs::read_to_string(&p)
                        .unwrap()
                        .replace("Bluebell", "Buttercup"),
                )
                .unwrap();
                service.reconcile().unwrap();
                assert!(has(&service, &global, "Buttercup"));
            }
            20 => {
                let p = config.vault_path.join(&paths[&2]);
                let new = p.with_file_name("Moved studio.md");
                let id = service.get_node(&paths[&2]).unwrap().node_id;
                fs::rename(&p, &new).unwrap();
                service.reconcile().unwrap();
                assert!(new.ends_with(service.get_node(&id).unwrap().path));
            }
            21 => {
                service.rebuild_index().unwrap();
                assert!(has(&service, &a, "Postgres"));
            }
            22 => {
                let node = service.get_node(&paths[&11]).unwrap();
                forget_memory_note(
                    &service,
                    &node.path,
                    Some(&node.content_hash),
                    &owner,
                    ForgetReason::UserRequest,
                )
                .unwrap();
                assert!(!has(&service, &global, "Ridgeway"));
            }
            23 | 24 => {
                let node = service.get_node(&paths[&3]).unwrap();
                let state = if day == 23 {
                    NodeStatus::Archived
                } else {
                    NodeStatus::Active
                };
                assert!(
                    transition_memory_note(
                        &service,
                        &node.node_id,
                        Some(&node.current_revision_id),
                        state,
                        &owner,
                        &now
                    )
                    .unwrap()
                    .applied()
                );
                assert_eq!(has(&service, &global, "Sencha"), day == 24);
                if day == 24 {
                    add(&global, "Revised goal", "Complete the Coastway trail.");
                }
            }
            25 => {
                let initial = h.request_count().await;
                h.server.push(dream_response(json!([]))).await;
                dream(&h).await;
                let before = h.request_count().await;
                assert_eq!(before, initial + 1);
                dream(&h).await;
                assert_eq!(h.request_count().await, before);
            }
            26 => {
                let id = service.get_node(&paths[&6]).unwrap().node_id;
                let outcome = promote_memory_notes(
                    &service,
                    &[id],
                    "03-Knowledge",
                    "Inventory",
                    "We use Postgres for inventory.",
                    &owner,
                    None,
                    &now,
                )
                .unwrap();
                assert_eq!(outcome.status, "applied");
                assert!(config.vault_path.join(outcome.knowledge_path).is_file());
            }
            27 => {
                let other = open();
                change(&paths[&1], "Midday", "Evening");
                other.reconcile().unwrap();
                assert!(has(&other, &global, "Evening"));
            }
            28 => {
                drop(service);
                crash_reader(&h, &space.space_id);
                fs::remove_file(config.index_db_path()).unwrap();
                let restored = open();
                restored.rebuild_index().unwrap();
                assert!(!has(&restored, &global, "Ridgeway"));
            }
            29 => {
                assert!(has(&service, &a, "Riverbank") && has(&service, &b, "Westbay"));
                assert!(!has(&service, &a, "Westbay") && !has(&service, &b, "Riverbank"));
            }
            30 => {
                for term in [
                    "Sencha",
                    "Buttercup",
                    "Silverlake",
                    "Cartographer",
                    "Coastway",
                    "Evening",
                ] {
                    assert!(has(&service, &global, term), "{term}");
                }
                for term in [
                    "Greenlake",
                    "Designer",
                    "Bluebell",
                    "Oolong",
                    "Northport",
                    "Ridgeway",
                    "Mapleleaf",
                    "Riverbank",
                    "Westbay",
                ] {
                    assert!(!has(&service, &global, term), "{term}");
                }
            }
            _ => unreachable!(),
        }
        let service = open();
        let notes = h.memory_files();
        let requests = h.server.request_bodies().await;
        let recent = &requests[seen..];
        let active = notes
            .iter()
            .filter(|(_, body)| body.contains("mkp_status: active"))
            .count();
        let candidates = recall_memory(
            &service,
            "Profile",
            std::slice::from_ref(&global),
            4,
            512,
            2048,
        )
        .unwrap();
        assert!(candidates.items.len() <= 4);
        let record = json!({
            "id": format!("SIM-D{day:02}"), "date":now,"documents":notes.len(),"active_notes":active,
            "index_bytes":fs::metadata(config.index_db_path()).unwrap().len(),"candidate_count":candidates.items.len(),
            "pending":notes.iter().filter(|(_,body)|body.contains("mkp_status: draft")).count(),
            "requests":recent.len(),"prompt_bytes":recent.iter().map(String::len).sum::<usize>(),
            "capture":recent.iter().filter(|r|r.contains("record_memory_observations")).count(),
            "dream":recent.iter().filter(|r|r.contains("record_memory_consolidations")).count(),
            "cursor":service.state().get_meta(&format!("memory_dream_cursor_v2.{}",space.space_id)).unwrap(),
            "forgotten": usize::from(day>=22),"provider":"scripted","external_requests":0
        });
        println!("MSM_DAY {record}");
        seen = requests.len();
    }
}
