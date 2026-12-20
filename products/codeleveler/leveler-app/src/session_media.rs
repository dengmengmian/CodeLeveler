//! Session-scoped media: who owns an attachment, and how a folded picture is
//! reopened.
//!
//! Content addressing makes the store shared; it does not make an object
//! readable from every session. Two facts live here, both bound to ONE session:
//!
//! - **Ownership.** An object may be attached to a session because this
//!   session imported it (`session_media`), or because the session's durable
//!   transcript already carries it. Knowing another session's sha256 is not
//!   enough: the object is not part of this session's record.
//! - **Recovery.** A picture folded out of the active window keeps its content
//!   ref in the carry row. `view_image` reads that ref back through the same
//!   store, but only after finding the ref in THIS session's transcript.
//!
//! Bytes are still shared on disk (deduplication is integrity, not
//! authorization). The authorization decision is here, at the session
//! boundary, and it is made from durable rows — never from a client claim.

use std::collections::HashSet;

use async_trait::async_trait;
use base64::Engine as _;
use leveler_client_protocol::AttachmentRef;
use leveler_core::SessionId;
use leveler_model::{ContentPart, ImageSource, Message, Role};
use leveler_storage::{Database, MessageRepository, SessionMediaRepository};
use leveler_tools::tool::{Tool, ToolContext, ToolError, ToolOutput};
use leveler_tools::tools::ViewImageTool;
use schemars::JsonSchema;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

/// How many picture-bearing messages one `list` call returns by default.
const LIST_DEFAULT: usize = 10;
/// Upper bound for one `list` page. The refs are text; a page stays readable.
const LIST_MAX: usize = 30;
/// Message rows read per storage page while looking for picture-bearing rows.
const LIST_SCAN_PAGE: usize = 16;
/// Longest text preview that identifies a message. The full text is in the
/// transcript; this is enough for the model to recognize its own task.
const PREVIEW_CHARS: usize = 120;
const TEXT_BUDGET_BYTES: usize = 16 * 1024;

/// True when `value` is a 64-character lowercase sha256 hex string.
pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The content ref of one persisted image part.
///
/// The transcript stores the processed bytes inline; the ref is their sha256,
/// the same key the media store uses. A part that cannot be decoded has no
/// ref, and nothing here invents one.
fn image_part_ref(part: &ContentPart) -> Option<String> {
    let ContentPart::Image {
        source: ImageSource::Base64 { data, .. },
    } = part
    else {
        return None;
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(format!("{:x}", Sha256::digest(&bytes)))
}

fn message_role_label(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::System => "system",
    }
}

/// The text a message is recognized by: its own words, or a tool answer's
/// words when the message is a tool result (a clarification picture answer is
/// a tool result, not a text part).
fn identity_text(message: &Message) -> String {
    let text = message.text_content();
    let text = if text.trim().is_empty() {
        message
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        text
    };
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(PREVIEW_CHARS).collect()
}

/// Refs named by a harness-authored picture carry row.
///
/// A destructive manual `/compact` can remove the original image rows; the
/// carry row is then the durable record that the session had that picture. It
/// is trusted only on a System message (a person cannot author one through
/// `SubmitMessage`), and only the rightmost bracketed entry is read, so a
/// preview that happens to contain `[picture …]` cannot smuggle a ref.
fn carried_refs(message: &Message) -> Vec<String> {
    if message.role != Role::System {
        return Vec::new();
    }
    let text = message.text_content();
    let mut lines = text.lines();
    if lines.next() != Some(leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER)
        || !lines.any(|line| line == leveler_context::compaction::CARRIED_IMAGES_MARKER)
    {
        return Vec::new();
    }
    let mut refs = Vec::new();
    for line in lines.take_while(|line| !line.starts_with("## ")) {
        let entry = if let Some(label) = line.strip_prefix("· message: ") {
            label
                .rsplit_once(" [picture")
                .and_then(|(_, suffix)| suffix.strip_suffix(']'))
        } else {
            line.strip_prefix("· (image-only message ")
                .or_else(|| line.strip_prefix("· (image-only message, pictures "))
                .and_then(|suffix| suffix.strip_suffix(')'))
        };
        let Some((_, suffix)) = entry.and_then(|value| value.rsplit_once(" · ")) else {
            continue;
        };
        let Some(hashes) = suffix
            .strip_prefix("ref ")
            .or_else(|| suffix.strip_prefix("refs "))
        else {
            continue;
        };
        refs.extend(
            hashes
                .split_whitespace()
                .filter(|hash| is_sha256_hex(hash))
                .map(str::to_owned),
        );
    }
    refs
}

/// The carry entry line that names `content_ref`, for a human-readable label.
fn carried_entry(message: &Message, content_ref: &str) -> Option<String> {
    if message.role != Role::System || !carried_refs(message).iter().any(|r| r == content_ref) {
        return None;
    }
    message
        .text_content()
        .lines()
        .find(|line| line.contains(content_ref))
        .map(|line| {
            line.trim_start_matches("· ")
                .chars()
                .take(PREVIEW_CHARS)
                .collect()
        })
}

/// Deduplicate admitted index entries against the transcript. This view
/// is for listing only. Never use the SQL retention filter for authorization.
async fn visible_picture_refs(
    db: &Database,
    session: &SessionId,
) -> Result<HashSet<String>, String> {
    use futures::TryStreamExt;
    let repository = MessageRepository::new(db);
    let mut rows = repository.session_picture_payloads(session);
    let mut hashes = HashSet::new();
    while let Some(payload) = rows.try_next().await.map_err(|error| error.to_string())? {
        let message =
            serde_json::from_str::<Message>(&payload).map_err(|_| "unreadable session picture")?;
        hashes.extend(message.content.iter().filter_map(image_part_ref));
        hashes.extend(carried_refs(&message));
    }
    Ok(hashes)
}

pub(crate) async fn owns_attachment(
    db: &Database,
    session: &SessionId,
    sha256: &str,
) -> Result<bool, String> {
    if !is_sha256_hex(sha256) {
        return Ok(false);
    }
    if SessionMediaRepository::new(db)
        .owns(session, sha256)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(true);
    }
    Ok(find_picture_ref(db, session, sha256).await?.is_some())
}

/// Refuse an image attachment this session does not own.
///
/// The two permitted sources are both durable: the session imported the
/// object (`session_media`), or the session's transcript already contains it.
/// A sha256 learned from another session is neither. Re-uploading the same
/// bytes into this session is a real import and is therefore permitted.
pub(crate) async fn authorize_image_attachments(
    db: &Database,
    session: &SessionId,
    attachments: &[AttachmentRef],
) -> Result<(), String> {
    let images: Vec<&AttachmentRef> = attachments
        .iter()
        .filter(|attachment| attachment.kind == leveler_client_protocol::AttachmentKind::Image)
        .collect();
    if images.is_empty() {
        return Ok(());
    }
    let repository = SessionMediaRepository::new(db);
    for attachment in &images {
        if !is_sha256_hex(&attachment.sha256) {
            return Err(format!("附件 {} 的图片标识无效", attachment.name));
        }
        if !owns_attachment(db, session, &attachment.sha256).await? {
            return Err(
                "附件不属于当前会话；请在当前会话重新附加该图片，或从本会话历史中重新选择"
                    .to_string(),
            );
        }
    }
    // The picture is now part of a real message, not a draft. This is what
    // keeps it live after a manual /compact removes the message rows.
    for image in &images {
        if let Err(error) = repository
            .confirm(session, &image.sha256, leveler_core::now())
            .await
        {
            return Err(format!("附件归属确认失败: {error}"));
        }
    }
    Ok(())
}

/// Where a picture's evidence lives now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PictureSource {
    /// The message still carries the picture bytes.
    Message,
    /// A destructive `/compact` removed the message; its carry row names the
    /// ref.
    Carry,
    /// The message rows are gone and the carry row no longer lists it; the
    /// session's durable attachment index still owns it.
    Index,
}

/// One picture stored in a session message, as the model can refer to it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Picture {
    ordinal: Option<u64>,
    source: PictureSource,
    role: Role,
    text: String,
    /// 1-based position within the source, with its content ref when known.
    pictures: Vec<(usize, Option<String>)>,
}

impl Picture {
    fn source_label(&self) -> String {
        match (self.source, self.ordinal) {
            (PictureSource::Message, Some(ordinal)) => format!("message {ordinal}"),
            (PictureSource::Carry, Some(ordinal)) => format!("carry row {ordinal}"),
            (PictureSource::Index, _) => "durable index".to_string(),
            (_, None) => "history".to_string(),
        }
    }
}

/// Every picture-bearing message after `after`, oldest first.
///
/// A page is bounded by picture-bearing messages, not by raw rows: a long
/// stretch of tool output must not make a page look empty.
async fn picture_page(
    db: &Database,
    session: &SessionId,
    after: i64,
    limit: usize,
) -> Result<Vec<Picture>, String> {
    let repository = MessageRepository::new(db);
    // Ordinals start at 0 and `page` is exclusive; -1 is the first row.
    let mut cursor = after;
    let mut found = Vec::new();
    loop {
        let rows = repository
            .page(session, cursor, LIST_SCAN_PAGE)
            .await
            .map_err(|error| error.to_string())?;
        if rows.is_empty() {
            return Ok(found);
        }
        for row in rows {
            cursor = row.ordinal as i64;
            let Ok(message) = serde_json::from_str::<Message>(&row.payload) else {
                // An unreadable row cannot be claimed as having no picture.
                return Err(format!(
                    "session message {} could not be read; the picture list is incomplete",
                    row.ordinal
                ));
            };
            let pictures: Vec<(usize, Option<String>)> = message
                .content
                .iter()
                .filter(|part| matches!(part, ContentPart::Image { .. }))
                .enumerate()
                .map(|(index, part)| (index + 1, image_part_ref(part)))
                .collect();
            if !pictures.is_empty() {
                found.push(Picture {
                    ordinal: Some(row.ordinal),
                    source: PictureSource::Message,
                    role: message.role,
                    text: identity_text(&message),
                    pictures,
                });
            } else {
                let carried = carried_refs(&message);
                if !carried.is_empty() {
                    found.push(Picture {
                        ordinal: Some(row.ordinal),
                        source: PictureSource::Carry,
                        role: message.role,
                        text: identity_text(&message),
                        pictures: carried
                            .into_iter()
                            .enumerate()
                            .map(|(index, reference)| (index + 1, Some(reference)))
                            .collect(),
                    });
                }
            }
            if found.len() >= limit {
                return Ok(found);
            }
        }
    }
}

/// Admitted pictures whose message rows a destructive compact removed and
/// whose refs are no longer somewhere the model can see.
async fn index_only_pictures(
    db: &Database,
    session: &SessionId,
    after_ref: Option<&str>,
    limit: usize,
) -> Result<Vec<Picture>, String> {
    let mut admitted = SessionMediaRepository::new(db)
        .admitted_hashes(session)
        .await
        .map_err(|error| error.to_string())?
        .into_iter();
    if let Some(cursor) = after_ref
        && !admitted.any(|reference| reference == cursor)
    {
        return Err("图片索引游标不属于此会话或已失效".into());
    }
    if admitted.len() == 0 {
        return Ok(Vec::new());
    }
    let visible = visible_picture_refs(db, session).await?;
    Ok(admitted
        .filter(|reference| !visible.contains(reference))
        .take(limit)
        .enumerate()
        .map(|(index, reference)| Picture {
            ordinal: None,
            source: PictureSource::Index,
            role: Role::System,
            text: "（原消息行已不在 transcript；来自本会话的持久图片索引）".to_string(),
            pictures: vec![(index + 1, Some(reference))],
        })
        .collect())
}

/// Find the first session evidence carrying `content_ref`.
async fn find_picture_ref(
    db: &Database,
    session: &SessionId,
    content_ref: &str,
) -> Result<Option<Picture>, String> {
    let repository = MessageRepository::new(db);
    let mut cursor = -1i64;
    loop {
        let rows = repository
            .page(session, cursor, LIST_SCAN_PAGE)
            .await
            .map_err(|error| error.to_string())?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            cursor = row.ordinal as i64;
            let Ok(message) = serde_json::from_str::<Message>(&row.payload) else {
                return Err(format!(
                    "session message {} could not be read; the picture cannot be resolved",
                    row.ordinal
                ));
            };
            let pictures: Vec<(usize, Option<String>)> = message
                .content
                .iter()
                .filter(|part| matches!(part, ContentPart::Image { .. }))
                .enumerate()
                .map(|(index, part)| (index + 1, image_part_ref(part)))
                .collect();
            if pictures
                .iter()
                .any(|(_, reference)| reference.as_deref() == Some(content_ref))
            {
                return Ok(Some(Picture {
                    ordinal: Some(row.ordinal),
                    source: PictureSource::Message,
                    role: message.role,
                    text: identity_text(&message),
                    pictures,
                }));
            }
            if let Some(entry) = carried_entry(&message, content_ref) {
                return Ok(Some(Picture {
                    ordinal: Some(row.ordinal),
                    source: PictureSource::Carry,
                    role: message.role,
                    text: entry,
                    pictures: vec![(1, Some(content_ref.to_string()))],
                }));
            }
        }
    }
    // The message rows are gone (a destructive manual /compact) but the
    // session's durable index still proves this picture was admitted here.
    if SessionMediaRepository::new(db)
        .is_admitted(session, content_ref)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(Some(Picture {
            ordinal: None,
            source: PictureSource::Index,
            role: Role::System,
            text: "（原消息行已不在 transcript；来自本会话的持久图片索引）".to_string(),
            pictures: vec![(1, Some(content_ref.to_string()))],
        }));
    }
    Ok(None)
}

/// `view_image`, plus the session's durable picture history.
///
/// Path mode is the same workspace read as before. `list` and `ref` are bound
/// to ONE session at construction; the model cannot name another session. The
/// ref is accepted only when this session's transcript carries that content.
pub(crate) struct SessionViewImageTool {
    db: Database,
    session_id: SessionId,
    base: ViewImageTool,
}

impl SessionViewImageTool {
    pub(crate) fn new(db: Database, session_id: SessionId) -> Self {
        Self {
            db,
            session_id,
            base: ViewImageTool,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct Input {
    /// Path to one image file, relative to the repository root.
    #[serde(default)]
    path: Option<String>,
    /// Paths to several image files, relative to the repository root.
    #[serde(default)]
    paths: Option<Vec<String>>,
    /// A content ref from a folded-message carry row or a `list` result. The
    /// picture must belong to this session's transcript.
    #[serde(default, rename = "ref")]
    content_ref: Option<String>,
    /// List this session's pictures and their refs instead of loading one.
    #[serde(default)]
    list: bool,
    /// `list`: return messages after this transcript ordinal.
    #[serde(default)]
    after: Option<u64>,
    /// `list`: resume within the `after` message, skipping this many pictures.
    #[serde(default)]
    picture_offset: Option<usize>,
    /// `list`: continue the durable index from the last returned ref, instead of `after`.
    #[serde(default)]
    after_ref: Option<String>,
    /// `list`: maximum picture-bearing messages to return.
    #[serde(default)]
    limit: Option<usize>,
}

#[async_trait]
impl Tool for SessionViewImageTool {
    fn name(&self) -> &str {
        "view_image"
    }

    fn description(&self) -> &str {
        "Load image files from the workspace into the conversation so you can \
         see them, or reopen a picture from this session's durable history. \
         Provide `path`/`paths` for workspace files, `ref` for a content \
         reference from a folded-message carry row, or `list` to enumerate this \
         session's pictures with their refs. Use the returned cursor fields \
         for the next list page. Supports png/jpg/gif/webp."
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = serde_json::json!(schemars::schema_for!(Input));
        schema["properties"]["after"]["maximum"] = serde_json::json!(i64::MAX);
        schema["properties"]["after_ref"]["pattern"] = serde_json::json!("^[0-9a-f]{64}$");
        schema["allOf"] = serde_json::json!([
            {"oneOf": [
                {"required":["path"]}, {"required":["paths"]}, {"required":["ref"]},
                {"required":["list"], "properties":{"list":{"const":true}}}
            ]},
            {"if":{"anyOf":[{"required":["after"]},{"required":["after_ref"]},{"required":["limit"]}]},
             "then":{"required":["list"],"properties":{"list":{"const":true}}}},
            {"if":{"required":["picture_offset"]},"then":{"required":["after"]}},
            {"not":{"required":["after","after_ref"]}}
        ]);
        schema
    }

    fn requires_workspace(&self) -> bool {
        // Session history is readable without a workspace; path mode reports
        // its own honest error when no workspace is bound.
        false
    }

    fn risk(&self) -> leveler_execution::RiskLevel {
        leveler_execution::RiskLevel::Safe
    }

    fn replay_is_side_effect_free(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: Input =
            serde_json::from_value(input.clone()).map_err(|error| ToolError::InvalidArguments {
                tool: self.name().to_string(),
                message: error.to_string(),
            })?;
        let path_mode = parsed.path.is_some() || parsed.paths.is_some();
        let modes = [path_mode, parsed.content_ref.is_some(), parsed.list]
            .into_iter()
            .filter(|mode| *mode)
            .count();
        if modes != 1 {
            return Ok(ToolOutput::error(
                "请提供 path/paths、ref、list 三种方式之一。".to_string(),
            ));
        }
        if (!parsed.list
            && (parsed.after.is_some() || parsed.after_ref.is_some() || parsed.limit.is_some()))
            || (parsed.picture_offset.is_some() && parsed.after.is_none())
            || (parsed.after.is_some() && parsed.after_ref.is_some())
            || parsed.after.is_some_and(|cursor| cursor > i64::MAX as u64)
            || parsed
                .after_ref
                .as_deref()
                .is_some_and(|cursor| !is_sha256_hex(cursor))
        {
            return Ok(ToolOutput::error(
                "仅 list 支持分页，请使用返回的 after 或 after_ref 游标之一。",
            ));
        }
        if let Some(content_ref) = parsed.content_ref {
            return self.load_ref(&content_ref, &context).await;
        }
        if parsed.list {
            // `after` is an exclusive message ordinal; the default is before
            // the first row (ordinal 0).
            let after = parsed.after.map(|value| value as i64).unwrap_or(-1);
            return self
                .list(
                    after,
                    parsed.picture_offset.unwrap_or(0),
                    parsed.after_ref.as_deref(),
                    parsed.limit,
                )
                .await;
        }
        // Path mode keeps the existing implementation: the same confinement,
        // size bound, content sniffing and EXIF strip.
        let path_input = serde_json::json!({
            "path": parsed.path,
            "paths": parsed.paths,
        });
        self.base.execute(path_input, context, cancellation).await
    }
}

impl SessionViewImageTool {
    async fn list(
        &self,
        after: i64,
        picture_offset: usize,
        after_ref: Option<&str>,
        limit: Option<usize>,
    ) -> Result<ToolOutput, ToolError> {
        let limit = limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
        let mut pictures = if after_ref.is_none() {
            let cursor = if picture_offset > 0 { after - 1 } else { after };
            picture_page(&self.db, &self.session_id, cursor, limit + 1)
                .await
                .map_err(ToolError::Io)?
        } else {
            Vec::new()
        };
        if picture_offset > 0 {
            let Some(first) = pictures.first_mut().filter(|row| {
                row.ordinal == Some(after as u64) && picture_offset < row.pictures.len()
            }) else {
                return Ok(ToolOutput::error("消息内图片游标已失效，请重新列出图片。"));
            };
            first.pictures.drain(..picture_offset);
        }
        // The durable index follows the transcript. Full transcript pages
        // never need to scan earlier messages or repeat index-only entries.
        if pictures.len() <= limit {
            pictures.extend(
                index_only_pictures(
                    &self.db,
                    &self.session_id,
                    after_ref,
                    limit + 1 - pictures.len(),
                )
                .await
                .map_err(ToolError::Io)?,
            );
        }
        if pictures.is_empty() {
            return Ok(ToolOutput::ok(if after < 0 && after_ref.is_none() {
                "本会话没有图片。".to_string()
            } else {
                "此游标之后没有图片。".to_string()
            }));
        }
        let mut out =
            String::from("本会话的历史图片（用 ref 调用 view_image 重新查看其中一张）：\n");
        let mut rendered = 0;
        let mut next_offset = None;
        'page: for picture in pictures.iter_mut().take(limit) {
            let start = out.len();
            let preview = if picture.text.is_empty() {
                "(no text)".to_string()
            } else {
                format!("\"{}\"", picture.text)
            };
            out.push_str(&format!(
                "· {} · {} · {} · {} picture(s)\n",
                picture.source_label(),
                message_role_label(picture.role),
                preview,
                picture.pictures.len()
            ));
            for (position, (index, reference)) in picture.pictures.iter().enumerate() {
                let before_ref = out.len();
                match reference {
                    Some(reference) => {
                        out.push_str(&format!("  · picture {index} ref {reference}\n"));
                    }
                    None => out.push_str(&format!("  · picture {index} ref unreadable\n")),
                }
                // Reserve space for the continuation. Prefer whole rows,
                // but allow a single large message to span multiple pages.
                if out.len() + 96 > TEXT_BUDGET_BYTES {
                    if rendered > 0 {
                        out.truncate(start);
                    } else {
                        out.truncate(before_ref);
                        next_offset = Some(picture_offset + position);
                        picture.pictures.truncate(position);
                        rendered += 1;
                    }
                    break 'page;
                }
            }
            rendered += 1;
        }
        let more = rendered < pictures.len() || next_offset.is_some();
        pictures.truncate(rendered);
        let last = pictures
            .last()
            .expect("a non-empty list renders at least one picture");
        let next = last.ordinal;
        let next_ref = if more && last.source == PictureSource::Index {
            last.pictures
                .first()
                .and_then(|(_, reference)| reference.as_deref())
        } else {
            None
        };
        if let Some(cursor) = next_ref {
            out.push_str(&format!("next: after_ref={cursor}"));
        } else if more && let Some(cursor) = next {
            out.push_str(&format!("next: after={cursor}"));
            if let Some(offset) = next_offset {
                out.push_str(&format!(" picture_offset={offset}"));
            }
        }
        Ok(ToolOutput::ok(out).with_metadata(serde_json::json!({
            "session_id": self.session_id.as_str(),
            "pictures": pictures.iter().map(|picture| serde_json::json!({
                "message_ordinal": picture.ordinal,
                "source": picture.source_label(),
                "role": message_role_label(picture.role),
                "refs": picture.pictures.iter()
                    .filter_map(|(_, reference)| reference.clone())
                    .collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "next": next,
            "next_ref": next_ref,
            "picture_offset": next_offset,
            "has_more": more,
        })))
    }

    async fn load_ref(
        &self,
        content_ref: &str,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if !is_sha256_hex(content_ref) {
            return Ok(ToolOutput::error(
                "ref 必须是 64 位小写十六进制的内容标识。".to_string(),
            ));
        }
        let picture = find_picture_ref(&self.db, &self.session_id, content_ref)
            .await
            .map_err(ToolError::Io)?
            .ok_or_else(|| {
                ToolError::Io(
                    "当前会话的历史中没有这个图片引用；请用 list 查看本会话可用的 ref".to_string(),
                )
            })?;
        let Some(store) = context.media_store() else {
            return Ok(ToolOutput::error(
                "本次运行没有媒体存储，无法重新读取历史图片。".to_string(),
            ));
        };
        let (media_type, data) = store
            .load_base64(content_ref)
            .map_err(|error| ToolError::Io(format!("历史图片读取失败: {error}")))?;
        if !media_type.starts_with("image/") {
            return Ok(ToolOutput::error(format!(
                "该引用存的是 {media_type}，不是图片。"
            )));
        }
        let source = picture.source_label();
        let label = if picture.text.is_empty() {
            "无文本".to_string()
        } else {
            picture.text
        };
        let metadata = serde_json::json!({
            "image": {"media_type": media_type, "data": data},
            "session_ref": content_ref,
            "source": source,
            "message_ordinal": picture.ordinal,
        });
        Ok(ToolOutput::ok(format!(
            "已重新读取本会话的图片（{}，{}）：{}",
            source,
            message_role_label(picture.role),
            label
        ))
        .with_metadata(metadata))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_storage::{MessageRepository, SessionRecord, SessionRepository};

    const PNG_A: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const PNG_B: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8\
z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    async fn session_db() -> (Database, SessionId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/model", leveler_core::now());
        let session = SessionId::new(record.id.clone());
        SessionRepository::new(&db).create(&record).await.unwrap();
        (db, session)
    }

    fn picture_message(text: &str, pictures: &[&str]) -> String {
        let mut content = vec![serde_json::json!({"type": "text", "text": text})];
        for data in pictures {
            content.push(serde_json::json!({
                "type": "image",
                "source": {"kind": "base64", "media_type": "image/png", "data": data}
            }));
        }
        serde_json::json!({
            "role": "user",
            "content": content,
            "origin": {"kind": "user_input"}
        })
        .to_string()
    }

    fn ref_of(data: &str) -> String {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        format!("{:x}", Sha256::digest(&bytes))
    }

    #[tokio::test]
    async fn the_picture_list_names_every_message_with_its_refs() {
        let (db, session) = session_db().await;
        MessageRepository::new(&db)
            .append(
                &session,
                &[
                    picture_message("first layout", &[PNG_A]),
                    picture_message("same words", &[PNG_B]),
                    picture_message("same words", &[PNG_A, PNG_B]),
                ],
                leveler_core::now(),
            )
            .await
            .unwrap();

        let pictures = picture_page(&db, &session, -1, 10).await.unwrap();
        assert_eq!(pictures.len(), 3);
        assert_eq!(pictures[0].ordinal, Some(0));
        assert_eq!(pictures[0].text, "first layout");
        assert_eq!(pictures[0].pictures, vec![(1, Some(ref_of(PNG_A)))]);
        assert_eq!(pictures[1].ordinal, Some(1));
        assert_eq!(pictures[1].text, "same words");
        assert_eq!(pictures[1].pictures, vec![(1, Some(ref_of(PNG_B)))]);
        assert_eq!(pictures[2].ordinal, Some(2));
        assert_eq!(
            pictures[2].pictures,
            vec![(1, Some(ref_of(PNG_A))), (2, Some(ref_of(PNG_B)))]
        );
    }

    #[tokio::test]
    async fn a_page_cursor_moves_by_picture_bearing_message() {
        let (db, session) = session_db().await;
        let mut payloads = vec![picture_message("one", &[PNG_A])];
        // A long run of text-only messages must not make the next page look
        // empty: the cursor advances over them in one call.
        for index in 0..5 {
            payloads.push(
                serde_json::json!({
                    "role": "assistant",
                    "content": [{"type": "text", "text": format!("step {index}")}]
                })
                .to_string(),
            );
        }
        payloads.push(picture_message("two", &[PNG_B]));
        MessageRepository::new(&db)
            .append(&session, &payloads, leveler_core::now())
            .await
            .unwrap();

        let page = picture_page(&db, &session, -1, 1).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].text, "one");
        let next = picture_page(&db, &session, page[0].ordinal.unwrap() as i64, 1)
            .await
            .unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].text, "two");
    }

    #[tokio::test]
    async fn a_content_ref_is_found_only_in_its_own_session() {
        let (db, session) = session_db().await;
        let other_record = SessionRecord::new("/repo", "goal", "mock/model", leveler_core::now());
        let other = SessionId::new(other_record.id.clone());
        SessionRepository::new(&db)
            .create(&other_record)
            .await
            .unwrap();
        MessageRepository::new(&db)
            .append(
                &session,
                &[picture_message("layout", &[PNG_A])],
                leveler_core::now(),
            )
            .await
            .unwrap();

        let picture = find_picture_ref(&db, &session, &ref_of(PNG_A))
            .await
            .unwrap()
            .expect("the owning session finds it");
        assert_eq!(picture.text, "layout");
        assert!(
            find_picture_ref(&db, &other, &ref_of(PNG_A))
                .await
                .unwrap()
                .is_none(),
            "another session's transcript is not an ownership source"
        );
    }

    #[tokio::test]
    async fn tool_arguments_are_not_attachment_evidence() {
        let (db, session) = session_db().await;
        let hash = ref_of(PNG_A);
        let payload = serde_json::json!({
            "role": "assistant",
            "content": [{"type":"tool_call","call":{
                "id":"one","name":"describe",
                "arguments":{"file":{"sha256":hash,"mime_type":"image/png"}}
            }}]
        })
        .to_string();
        serde_json::from_str::<Message>(&payload).unwrap();
        MessageRepository::new(&db)
            .append(&session, &[payload], leveler_core::now())
            .await
            .unwrap();
        let attachment = AttachmentRef {
            id: leveler_client_protocol::AttachmentId::new("a"),
            kind: leveler_client_protocol::AttachmentKind::Image,
            name: "a.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 1,
            sha256: hash.clone(),
            width: Some(1),
            height: Some(1),
            source_path: None,
            preview_path: None,
        };
        assert!(
            authorize_image_attachments(&db, &session, &[attachment])
                .await
                .is_err()
        );
        assert!(
            !SessionMediaRepository::new(&db)
                .owns(&session, &hash)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn real_fold_preserves_attachment_access_and_retention() {
        use leveler_context::compaction::{CARRIED_IMAGES_MARKER, compact_messages};
        for (text, data) in [
            ("", vec![PNG_A]),
            ("layout", vec![PNG_B]),
            ("", vec![PNG_A, PNG_B]),
            ("layout", vec![PNG_B, PNG_A]),
        ] {
            let (db, session) = session_db().await;
            let folded = compact_messages(
                &[
                    Message::text(Role::System, "sys"),
                    Message::user_input("task"),
                    serde_json::from_str(&picture_message(text, &data)).unwrap(),
                    Message::text(Role::Assistant, "a"),
                    Message::text(Role::Assistant, "b"),
                ],
                1,
                0,
                Some("brief"),
                None,
            );
            let carry = folded
                .iter()
                .find(|m| m.text_content().contains(CARRIED_IMAGES_MARKER))
                .unwrap();
            MessageRepository::new(&db)
                .append(
                    &session,
                    &[serde_json::to_string(carry).unwrap()],
                    leveler_core::now(),
                )
                .await
                .unwrap();
            let gc = crate::media_gc::scan(&db, std::time::Duration::from_secs(5))
                .await
                .unwrap();
            for bytes in &data {
                let hash = ref_of(bytes);
                assert!(
                    owns_attachment(&db, &session, &hash).await.unwrap(),
                    "{text}: {carry:?}"
                );
                assert!(gc.hashes.contains(&hash), "{text}: {carry:?}");
            }
        }
    }

    #[tokio::test]
    async fn unknown_fold_labels_prevent_deletion_without_granting_access() {
        let (db, session) = session_db().await;
        let hash = ref_of(PNG_A);
        let legacy = Message::text(
            Role::System,
            format!(
                "{}\n· older label [picture 1 · ref {hash}]",
                leveler_context::compaction::CARRIED_IMAGES_MARKER
            ),
        );
        MessageRepository::new(&db)
            .append(
                &session,
                &[serde_json::to_string(&legacy).unwrap()],
                leveler_core::now(),
            )
            .await
            .unwrap();
        let gc = crate::media_gc::scan(&db, std::time::Duration::from_secs(5))
            .await
            .unwrap();
        assert!(gc.hashes.contains(&hash));
        assert!(!owns_attachment(&db, &session, &hash).await.unwrap());
    }

    #[tokio::test]
    async fn list_continuation_within_a_large_message_is_bounded_and_complete() {
        let (db, session) = session_db().await;
        MessageRepository::new(&db)
            .append(
                &session,
                &[picture_message("many", &[PNG_A; 220])],
                leveler_core::now(),
            )
            .await
            .unwrap();
        let tool = SessionViewImageTool::new(db, session);
        let page = tool.list(-1, 0, None, Some(30)).await.unwrap();
        assert!(page.content.len() <= TEXT_BUDGET_BYTES);
        let offset = page.metadata["picture_offset"].as_u64().unwrap() as usize;
        assert_eq!(
            page.metadata["pictures"][0]["refs"]
                .as_array()
                .unwrap()
                .len(),
            offset
        );
        let next = tool
            .list(
                page.metadata["next"].as_i64().unwrap(),
                offset,
                None,
                Some(30),
            )
            .await
            .unwrap();
        assert!(
            next.content
                .contains(&format!("picture {} ref", offset + 1))
        );
        assert_eq!(
            next.metadata["pictures"][0]["refs"]
                .as_array()
                .unwrap()
                .len()
                + offset,
            220
        );
        assert_eq!(next.metadata["has_more"], false);
    }

    #[tokio::test]
    async fn list_cursor_schema_rejects_ambiguous_or_unscoped_cursors() {
        use std::sync::Arc;
        let (db, session) = session_db().await;
        let tool = SessionViewImageTool::new(db, session);
        let validator = jsonschema::validator_for(&tool.input_schema()).unwrap();
        for input in [
            serde_json::json!({"list":true,"after":1,"after_ref":"aa".repeat(32)}),
            serde_json::json!({"ref":"aa".repeat(32),"after":1}),
            serde_json::json!({"list":true,"after_ref":"short"}),
        ] {
            assert!(!validator.is_valid(&tool.normalize_input(input)));
        }
        let input = tool.normalize_input(serde_json::json!({"list":true,"after":1}));
        assert!(validator.is_valid(&input));
        let context = ToolContext::without_workspace_with_environment(
            Default::default(),
            Arc::new(leveler_core::EnvSnapshot::default()),
        );
        let page = tool
            .execute(input, context, CancellationToken::new())
            .await
            .unwrap();
        assert!(!page.is_error);
    }

    #[tokio::test]
    async fn list_continuation_follows_the_last_rendered_message() {
        let (db, session) = session_db().await;
        let messages = (0..30)
            .map(|n| picture_message(&format!("{n}{}", "图".repeat(119)), &[PNG_A; 5]))
            .collect::<Vec<_>>();
        MessageRepository::new(&db)
            .append(&session, &messages, leveler_core::now())
            .await
            .unwrap();
        let tool = SessionViewImageTool::new(db, session);
        let page = tool.list(-1, 0, None, Some(30)).await.unwrap();
        let rendered = page.content.matches("· message ").count();
        assert!((1..30).contains(&rendered), "{rendered}");
        assert_eq!(page.metadata["next"], rendered - 1);
        assert_eq!(
            page.metadata["pictures"].as_array().unwrap().len(),
            rendered
        );
    }

    #[tokio::test]
    async fn list_exposes_more_than_thirty_compacted_pictures() {
        let (db, session) = session_db().await;
        for n in 0..31 {
            SessionMediaRepository::new(&db)
                .confirm(&session, &format!("{n:064x}"), leveler_core::now())
                .await
                .unwrap();
        }
        let tool = SessionViewImageTool::new(db, session);
        let page = tool.list(-1, 0, None, Some(30)).await.unwrap();
        assert_eq!(page.metadata["pictures"].as_array().unwrap().len(), 30);
        assert_eq!(page.metadata["next_ref"], format!("{:064x}", 29));
        let next = tool
            .list(-1, 0, page.metadata["next_ref"].as_str(), Some(30))
            .await
            .unwrap();
        assert_eq!(next.metadata["pictures"].as_array().unwrap().len(), 1);
        assert!(next.content.contains(&format!("{:064x}", 30)));
        assert_eq!(next.metadata["has_more"], false);
    }

    #[tokio::test]
    async fn ownership_accepts_the_import_and_the_transcript_only() {
        let (db, session) = session_db().await;
        let other_record = SessionRecord::new("/repo", "goal", "mock/model", leveler_core::now());
        let other = SessionId::new(other_record.id.clone());
        SessionRepository::new(&db)
            .create(&other_record)
            .await
            .unwrap();
        let hash = ref_of(PNG_A);
        let attachment = AttachmentRef {
            id: leveler_client_protocol::AttachmentId::new("a"),
            kind: leveler_client_protocol::AttachmentKind::Image,
            name: "a.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 1,
            sha256: hash.clone(),
            width: Some(1),
            height: Some(1),
            source_path: None,
            preview_path: None,
        };

        let error = authorize_image_attachments(&db, &other, std::slice::from_ref(&attachment))
            .await
            .unwrap_err();
        assert!(error.contains("不属于当前会话"), "{error}");

        // A real import for `other` makes the same ref legitimate there.
        SessionMediaRepository::new(&db)
            .record(&other, &hash, leveler_core::now())
            .await
            .unwrap();
        authorize_image_attachments(&db, &other, std::slice::from_ref(&attachment))
            .await
            .unwrap();

        // Historical references are derived from the transcript, not a second
        // ownership table: the picture was admitted before this feature.
        MessageRepository::new(&db)
            .append(
                &session,
                &[picture_message("layout", &[PNG_A])],
                leveler_core::now(),
            )
            .await
            .unwrap();
        authorize_image_attachments(&db, &session, std::slice::from_ref(&attachment))
            .await
            .unwrap();
        assert!(
            SessionMediaRepository::new(&db)
                .is_admitted(&session, &hash)
                .await
                .unwrap(),
            "a successful admission promotes the import from draft to history"
        );
    }

    fn carry_message(refs: &[&str]) -> String {
        let mut text = String::from(leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER);
        text.push('\n');
        text.push_str(leveler_context::compaction::CARRIED_IMAGES_MARKER);
        text.push('\n');
        for (index, reference) in refs.iter().enumerate() {
            text.push_str(&format!(
                "\n· message: picture {index} [picture {} · ref {reference}]",
                index + 1
            ));
        }
        serde_json::json!({
            "role": "system",
            "content": [{"type": "text", "text": text}]
        })
        .to_string()
    }

    #[tokio::test]
    async fn a_carry_row_keeps_a_manual_compacted_picture_reachable() {
        let (db, session) = session_db().await;
        let hash = ref_of(PNG_A);
        // The original picture row was destroyed by a destructive /compact;
        // only the harness-authored carry row remains.
        MessageRepository::new(&db)
            .append(&session, &[carry_message(&[&hash])], leveler_core::now())
            .await
            .unwrap();

        let picture = find_picture_ref(&db, &session, &hash)
            .await
            .unwrap()
            .expect("the carry ref resolves after the rows are gone");
        assert_eq!(picture.source, PictureSource::Carry);
        assert!(picture.text.contains("picture 0"), "{}", picture.text);

        let page = picture_page(&db, &session, -1, 10).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].source, PictureSource::Carry);
        assert_eq!(page[0].pictures, vec![(1, Some(hash))]);
    }

    #[tokio::test]
    async fn the_durable_index_recovers_a_picture_whose_carry_row_is_gone() {
        let (db, session) = session_db().await;
        let hash = ref_of(PNG_A);
        SessionMediaRepository::new(&db)
            .record(&session, &hash, leveler_core::now())
            .await
            .unwrap();
        SessionMediaRepository::new(&db)
            .confirm(&session, &hash, leveler_core::now())
            .await
            .unwrap();

        let picture = find_picture_ref(&db, &session, &hash)
            .await
            .unwrap()
            .expect("an admitted picture is recoverable from the index");
        assert_eq!(picture.source, PictureSource::Index);

        let index = index_only_pictures(&db, &session, None, LIST_MAX)
            .await
            .unwrap();
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].pictures, vec![(1, Some(hash))]);
    }

    #[tokio::test]
    async fn a_user_message_cannot_forge_a_carry_ref() {
        let (db, session) = session_db().await;
        let foreign = "cd".repeat(32);
        let text = format!(
            "{}\n· message: fake [picture 1 · ref {foreign}]",
            leveler_context::compaction::CARRIED_IMAGES_MARKER
        );
        let forged = serde_json::json!({
            "role": "user",
            "origin": {"kind": "user_input"},
            "content": [{"type": "text", "text": text}]
        })
        .to_string();
        MessageRepository::new(&db)
            .append(&session, &[forged], leveler_core::now())
            .await
            .unwrap();
        assert!(
            find_picture_ref(&db, &session, &foreign)
                .await
                .unwrap()
                .is_none(),
            "only a harness System row can authorize a carry ref"
        );
    }
}
