//! Product transcript views over the shared persistence writer.

use crate::{Database, StorageError};
use leveler_core::SessionId;

/// CodeLeveler transcript operations and product-specific retention views.
pub struct MessageRepository<'a> {
    db: &'a Database,
    runtime: leveler_runtime_storage::MessageRepository<'a>,
}

impl<'a> MessageRepository<'a> {
    /// Borrow the product database and its shared transcript writer.
    pub fn new(db: &'a Database) -> Self {
        Self {
            db,
            runtime: leveler_runtime_storage::MessageRepository::new(db.runtime()),
        }
    }

    /// Canonical records that can still name a content-addressed text artifact.
    /// Keep any matching string, including carried context and archived rows.
    pub async fn artifact_reference_hashes(
        &self,
    ) -> Result<std::collections::HashSet<String>, StorageError> {
        use futures_util::TryStreamExt;
        let mut rows = sqlx::query_scalar::<_, String>(
            "SELECT payload FROM session_messages WHERE instr(payload, '.txt') > 0
             UNION ALL SELECT payload FROM events WHERE instr(payload, '.txt') > 0
             UNION ALL SELECT payload FROM turns WHERE instr(payload, '.txt') > 0
             UNION ALL SELECT content FROM session_inputs WHERE instr(content, '.txt') > 0
             UNION ALL SELECT path FROM artifacts WHERE instr(path, '.txt') > 0",
        )
        .fetch(self.db.pool());
        let mut hashes = std::collections::HashSet::new();
        while let Some(payload) = rows.try_next().await? {
            for (end, _) in payload.match_indices(".txt") {
                let Some(start) = end.checked_sub(64) else {
                    continue;
                };
                let Some(hash) = payload.get(start..end) else {
                    continue;
                };
                if hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    hashes.insert(hash.to_ascii_lowercase());
                }
            }
        }
        Ok(hashes)
    }

    /// Every durable payload that may reference a media-store object, across
    /// all sessions.
    ///
    /// This is a conservative superset built from the places an image can be
    /// persisted: transcript rows, the write-ahead turn row (which survives
    /// `/compact` and `/clear`), tool-image events (content hashes), and event
    /// payloads that inline a message such as a context snapshot. The app layer
    /// parses each payload and derives the hashes; storage stays the one owner
    /// of SQL access.
    ///
    /// The filter is deliberately textual and over-inclusive: a missed payload
    /// could make a live image look unreferenced and get it deleted, while a
    /// false positive only costs a parse. A payload that cannot be parsed must
    /// make the caller skip the sweep, never treat the object as unowned.
    /// The second field identifies candidate carry messages. Only the app
    /// interprets the marker and the typed model message inside those rows.
    pub fn media_reference_payloads(
        &self,
    ) -> impl futures_util::Stream<Item = Result<(String, bool), StorageError>> + Unpin + '_ {
        use futures_util::TryStreamExt;
        sqlx::query_as::<_, (String, bool)>(
            r#"SELECT payload, instr(payload, 'Images from earlier folded messages') > 0
               FROM session_messages
               WHERE (payload LIKE '%"base64"%' AND payload LIKE '%"image"%')
                  OR instr(payload, 'Images from earlier folded messages') > 0
             UNION ALL
             SELECT payload, 0 FROM turns
               WHERE payload LIKE '%"base64"%' AND payload LIKE '%"image"%'
             UNION ALL
             SELECT payload, 0 FROM events
               WHERE type = 'tool_call_images'
                  OR (payload LIKE '%"base64"%' AND payload LIKE '%"image"%')"#,
        )
        .fetch(self.db.pool())
        .map_err(StorageError::from)
    }

    /// Candidate transcript rows for deduplicating a session's picture list.
    /// Skip ordinary text and tool rows without materializing their payloads.
    pub fn session_picture_payloads(
        &self,
        session: &SessionId,
    ) -> impl futures_util::Stream<Item = Result<String, StorageError>> + Unpin + '_ {
        use futures_util::TryStreamExt;
        sqlx::query_scalar::<_, String>(
            r#"SELECT payload FROM session_messages WHERE session_id = ?1 AND
               (instr(payload, '"image"') > 0 OR instr(payload, 'Images from earlier folded messages') > 0)"#,
        )
        .bind(session.as_str().to_owned())
        .fetch(self.db.pool())
        .map_err(StorageError::from)
    }

    /// The payloads of this session's review-settlement notices, in order.
    ///
    /// The notice row is the durable record that a settled review's result was
    /// delivered to the conversation. The review row cannot answer that: a
    /// review written before the result-message mechanism has the same
    /// terminal fields, but no notice. The filter reads the structured origin
    /// this runtime wrote, never prose in the body.
    pub async fn review_settled_notice_payloads(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT payload FROM session_messages \
             WHERE session_id = ?1 \
               AND json_extract(payload, '$.origin.kind') = 'runtime_notice' \
               AND json_extract(payload, '$.origin.notice') = 'review_settled' \
             ORDER BY ordinal ASC",
        )
        .bind(session_id.as_str())
        .fetch_all(self.db.pool())
        .await?;
        Ok(rows.into_iter().map(|(p,)| p).collect())
    }
}

impl<'a> std::ops::Deref for MessageRepository<'a> {
    type Target = leveler_runtime_storage::MessageRepository<'a>;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionRecord, SessionRepository};

    #[tokio::test]
    async fn artifact_cleanup_sees_references_in_archived_messages_events_and_turns() {
        let db = Database::connect_in_memory().await.unwrap();
        let now = leveler_core::now();
        let session = SessionRecord::new("/r", "g", "m", now);
        let sessions = SessionRepository::new(&db);
        sessions.create(&session).await.unwrap();
        let id = SessionId::new(session.id);
        let hashes = ["a".repeat(64), "b".repeat(64), "c".repeat(64)];
        let payload =
            |hash: &str| serde_json::json!({"text": format!("目录/{hash}.txt")}).to_string();
        let messages = MessageRepository::new(&db);
        messages
            .append(&id, &[payload(&hashes[0])], now)
            .await
            .unwrap();
        crate::EventRepository::new(&db)
            .append(&id, None, "context_snapshot", &payload(&hashes[1]), now)
            .await
            .unwrap();
        crate::TurnRepository::new(&db)
            .start(&id, "user", Some(&payload(&hashes[2])), now)
            .await
            .unwrap();
        sessions.set_archived(&id, Some(now)).await.unwrap();
        assert_eq!(
            messages.artifact_reference_hashes().await.unwrap(),
            hashes.into_iter().collect()
        );
    }

    /// The delivery record is the structured review settlement notice, not a
    /// review row or a phrase in some other row.
    #[tokio::test]
    async fn only_review_settlement_notices_are_selected() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id.clone());
        let repo = MessageRepository::new(&db);
        let plain = r#"{"role":"user","content":[{"type":"text","text":"hello"}]}"#;
        let notice = |kind: &str| {
            serde_json::json!({
                "role": "user",
                "content": [{"type": "text", "text": format!("## Review {kind}\n\n- review_id: review-1")}],
                "origin": {"kind": "runtime_notice", "notice": format!("review_{kind}")},
            })
            .to_string()
        };
        let started = notice("started");
        let settled = notice("settled");
        let protocol_repair = r#"{"role":"user","content":[{"type":"text","text":"repair"}],"origin":{"kind":"protocol_repair","repair":"missing_tool_result"}}"#;
        repo.append(
            &id,
            &[
                plain.to_string(),
                started.to_string(),
                protocol_repair.to_string(),
                settled.to_string(),
            ],
            leveler_core::now(),
        )
        .await
        .unwrap();

        let payloads = repo.review_settled_notice_payloads(&id).await.unwrap();
        assert_eq!(payloads.len(), 1, "{payloads:?}");
        assert_eq!(payloads[0], settled);
    }

    #[tokio::test]
    async fn media_reference_payloads_cover_transcript_turn_and_event_sources() {
        let db = Database::connect_in_memory().await.unwrap();
        let session = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&session).await.unwrap();
        let id = SessionId::new(session.id);
        let image_message = r#"{"role":"user","content":[{"type":"image","source":{"kind":"base64","media_type":"image/png","data":"aGk="}}]}"#;
        let plain_message =
            r#"{"role":"assistant","content":[{"type":"text","text":"no image here"}]}"#;
        let turn_payload = r#"{"initiating_message":{"role":"user","content":[{"type":"image","source":{"kind":"base64","media_type":"image/png","data":"aGk="}}]}}"#;
        crate::TurnRepository::new(&db)
            .start(&id, "user", Some(turn_payload), leveler_core::now())
            .await
            .unwrap();
        let repo = MessageRepository::new(&db);
        repo.append(
            &id,
            &[image_message.to_string(), plain_message.to_string()],
            leveler_core::now(),
        )
        .await
        .unwrap();
        let events = crate::EventRepository::new(&db);
        events
            .append(
                &id,
                None,
                "tool_call_images",
                r#"{"payload":{"images":[{"sha256":"abababababababababababababababababababababababababababababababab","mime_type":"image/png"}]},"type":"tool_call_images"}"#,
                leveler_core::now(),
            )
            .await
            .unwrap();
        events
            .append(
                &id,
                None,
                "context_snapshot",
                r#"{"payload":{"messages":[{"role":"user","content":[{"type":"image","source":{"kind":"base64","media_type":"image/png","data":"aGk="}}]}]},"type":"context_snapshot"}"#,
                leveler_core::now(),
            )
            .await
            .unwrap();

        use futures_util::TryStreamExt;
        let payloads: Vec<String> = repo
            .media_reference_payloads()
            .map_ok(|(payload, _)| payload)
            .try_collect()
            .await
            .unwrap();
        assert_eq!(payloads.len(), 4, "{payloads:?}");
        assert_eq!(
            payloads
                .iter()
                .filter(|payload| payload.contains("\"base64\""))
                .count(),
            3
        );
        assert!(
            payloads
                .iter()
                .any(|payload| payload.contains("tool_call_images"))
        );
        assert!(
            !payloads
                .iter()
                .any(|payload| payload.contains("no image here"))
        );
    }
}
