//! User text a goal's own continuation lineage actually delivered.
//!
//! A goal outlives the window that opened it: Esc carries accepted input into
//! the next turn, a stopped goal resumes, `/goal <task>` re-enters a running
//! goal, and compaction rewrites the transcript. The words the user typed are
//! still the same authority in every window, so a scope operation in window N
//! may quote what they said in window 1. What is NOT authority is anything
//! outside this goal: another goal's messages, an unrelated Chat window,
//! pending text a model never saw, and text a cancelled turn never delivered.
//!
//! Two durable sources survive transcript compaction, and together they are
//! the complete set of user text a goal window delivered:
//!
//! - the write-ahead turn payload's initiating message (the turn's own user
//!   row, written before the turn runs);
//! - the input journal's `consumed` rows (steers and carried-forward appends,
//!   written when the transcript append commits).
//!
//! The goal row contributes its objective and its structured amendments. The
//! transcript is deliberately not read: compaction deletes earlier rows, so a
//! reader that trusted it would forget exactly the messages this exists to
//! keep.

use leveler_core::{GoalId, SessionId};
use leveler_model::TranscriptOrigin;
use leveler_storage::EngineStores;

use leveler_engine::EngineError;

/// Verbatim user messages delivered by any window of `goal_id`, oldest first.
///
/// The list is deduplicated by exact text and keeps the goal objective first.
/// Ordering is for diagnostics and prompt legibility; authority is membership.
pub(crate) async fn goal_lineage_inputs(
    stores: &EngineStores,
    session_id: &SessionId,
    goal_id: &GoalId,
) -> Result<Vec<String>, EngineError> {
    let goal = stores
        .goals
        .get(goal_id)
        .await?
        .ok_or_else(|| EngineError::Corrupt(format!("goal {goal_id} has no durable row")))?;
    let mut texts = Vec::new();
    push_unique(&mut texts, &goal.objective);
    for amendment in &goal.amendments {
        push_unique(&mut texts, amendment);
    }
    let turns = stores.turns.list_for_session(session_id).await?;
    let mut lineage_turns = Vec::new();
    for turn in &turns {
        let Some(payload) = turn.payload.as_deref() else {
            continue;
        };
        // A v1 payload predates the goal binding field; the binder upgrades
        // every turn this binary runs, so a v1 row cannot be proven to belong
        // to this goal and is not authority.
        let Ok(decoded) = leveler_engine::decode_turn_continuation(payload) else {
            continue;
        };
        if decoded.goal_id.as_ref() != Some(goal_id) {
            continue;
        }
        lineage_turns.push(leveler_core::TurnId::new(turn.id.clone()));
        if let Some(message) = decoded.initiating_message
            && message.origin == Some(TranscriptOrigin::UserInput)
        {
            push_unique(&mut texts, &message.text_content());
        }
    }
    for text in stores
        .inputs
        .delivered_inputs_for_turns(session_id, &lineage_turns)
        .await?
    {
        push_unique(&mut texts, &text);
    }
    Ok(texts)
}

fn push_unique(texts: &mut Vec<String>, text: &str) {
    let text = text.trim();
    if text.is_empty() || texts.iter().any(|seen| seen == text) {
        return;
    }
    texts.push(text.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_coding_workflow::ObjectiveAnchor;
    use leveler_core::TurnId;
    use leveler_model::Message;
    use leveler_storage::{
        Database, GoalStore, OwnershipStore, SessionInputRepository, SessionRecord,
        SessionRepository, TaskStore, TurnRepository,
    };

    fn payload(text: &str, goal: Option<&GoalId>) -> String {
        serde_json::json!({
            "version": 2,
            "initiating_message": serde_json::to_value(Message::user_input(text)).unwrap(),
            "objective": serde_json::to_value(ObjectiveAnchor::from_user_message(text)).unwrap(),
            "goal_id": goal.map(GoalId::as_str),
        })
        .to_string()
    }

    /// The goal's lineage is exactly its own turns: the objective, its
    /// amendments, each bound turn's initiating message, and the journal's
    /// delivered steers. Another goal's turn, a pending steer and a cancelled
    /// one are not authority.
    #[tokio::test]
    async fn lineage_reads_only_delivered_text_of_this_goal() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id.clone());
        let task = TaskStore::ensure_for_session(&db, &session, leveler_core::now())
            .await
            .unwrap();
        let token = OwnershipStore::acquire(
            &db,
            &task,
            &leveler_core::RuntimeId::new("rt"),
            &leveler_core::BootId::new("boot"),
            leveler_core::OwnerEpoch::UNOWNED,
        )
        .await
        .unwrap();
        let goal_id = db
            .open(&token, "发布 0.2.0 并更新文档", leveler_core::now())
            .await
            .unwrap();
        db.append_amendment(&token, &goal_id, "追加：保留 0.1.0 小节")
            .await
            .unwrap();
        let other_goal = db
            .open(&token, "另一个任务", leveler_core::now())
            .await
            .unwrap();

        let turns = TurnRepository::new(&db);
        let first = turns
            .start(
                &session,
                "user",
                Some(&payload("启动发布", Some(&goal_id))),
                leveler_core::now(),
            )
            .await
            .unwrap();
        let second = turns
            .start(
                &session,
                "user",
                Some(&payload("补充：测试必须通过", Some(&goal_id))),
                leveler_core::now(),
            )
            .await
            .unwrap();
        turns
            .start(
                &session,
                "user",
                Some(&payload("无关任务", Some(&other_goal))),
                leveler_core::now(),
            )
            .await
            .unwrap();

        let inputs = SessionInputRepository::new(&db);
        let now = leveler_core::now();
        let first_turn = TurnId::new(first.id.clone());
        inputs
            .admit(
                "steer-delivered",
                &session,
                Some(&first_turn),
                "追加：写明发布通道",
                now,
            )
            .await
            .unwrap();
        inputs
            .mark_consumed(&session, "steer-delivered", Some(1), now)
            .await
            .unwrap();
        inputs
            .admit(
                "steer-pending",
                &session,
                Some(&first_turn),
                "还没送达的追加",
                now,
            )
            .await
            .unwrap();
        inputs
            .admit(
                "steer-cancelled",
                &session,
                Some(&first_turn),
                "被撤回的追加",
                now,
            )
            .await
            .unwrap();
        inputs
            .cancel(&session, "steer-cancelled", "withdrawn", now)
            .await
            .unwrap();
        // A row consumed by the second window still belongs to the goal
        // through its admission binding.
        let second_turn = TurnId::new(second.id.clone());
        inputs
            .admit(
                "carried",
                &session,
                Some(&first_turn),
                "追加：保留发布说明",
                now,
            )
            .await
            .unwrap();
        inputs
            .bind_turn(&session, "carried", &second_turn)
            .await
            .unwrap();
        inputs
            .mark_consumed(&session, "carried", Some(2), now)
            .await
            .unwrap();

        let texts = goal_lineage_inputs(&EngineStores::from_database(&db), &session, &goal_id)
            .await
            .unwrap();
        assert_eq!(
            texts.first().map(String::as_str),
            Some("发布 0.2.0 并更新文档")
        );
        for expected in [
            "追加：保留 0.1.0 小节",
            "启动发布",
            "补充：测试必须通过",
            "追加：写明发布通道",
            "追加：保留发布说明",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}: {texts:?}"
            );
        }
        for excluded in ["无关任务", "还没送达的追加", "被撤回的追加"] {
            assert!(
                !texts.iter().any(|text| text == excluded),
                "unexpected authority {excluded}: {texts:?}"
            );
        }
        // Deduplicated by exact text and bounded to what was delivered.
        assert_eq!(texts.len(), 6);
    }
}
