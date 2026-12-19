//! A text export of one durable transcript, written to the user's save path.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use leveler_core::{LevelerHome, SessionId};
use leveler_model::{Message, Role, TranscriptOrigin};
use leveler_storage::MessageRepository;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportRequest {
    source_id: String,
    session_id: String,
    output_path: PathBuf,
}

pub async fn export(home: &LevelerHome, params: Value) -> anyhow::Result<Value> {
    let request: ExportRequest = serde_json::from_value(params).context("导出请求无效")?;
    ensure!(
        request.output_path.is_absolute() && request.output_path.file_name().is_some(),
        "导出位置无效，请重新选择文件。"
    );
    let session = SessionId::new(request.session_id);
    let database = crate::desktop_storage::known_home_database(home, Path::new(&request.source_id))
        .await
        .map_err(|_| anyhow::anyhow!("无法打开会话记录。"))?;
    leveler_app::global_task_index::resolve_global_task_source(home, &request.source_id, &session)
        .await
        .map_err(|_| anyhow::anyhow!("无法读取会话来源。请刷新会话列表后重试。"))?;
    // One SELECT gives the export one consistent point-in-time transcript.
    let messages = MessageRepository::new(&database)
        .load(&session)
        .await
        .map_err(|_| anyhow::anyhow!("无法读取会话文本。"))?;
    tokio::task::spawn_blocking(move || write_export(&request.output_path, &session, messages))
        .await??;
    Ok(json!({"status":"exported"}))
}

fn write_export(path: &Path, session: &SessionId, messages: Vec<String>) -> anyhow::Result<()> {
    let parent = path.parent().context("导出位置无效")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| anyhow::anyhow!("无法写入所选位置。"))?;
    let mut out = BufWriter::new(temporary.as_file_mut());
    writeln!(
        out,
        "# CodeLeveler 对话文本\n\n会话 ID `{session}`\n\n导出包含当前保留的对话文本。已压缩内容可能只有摘要。\n"
    )?;
    let mut has_dialogue = false;
    for payload in messages {
        let message: Message = serde_json::from_str(&payload)
            .map_err(|_| anyhow::anyhow!("会话文本中有无法读取的记录。"))?;
        let label = match (message.role, message.origin.as_ref()) {
            (_, Some(TranscriptOrigin::CompactionSummary { .. })) => "压缩摘要",
            (Role::User, Some(TranscriptOrigin::UserInput) | None) => "用户",
            (Role::Assistant, None) => "助手",
            _ => continue,
        };
        let text = message.text_content();
        if text.trim().is_empty() {
            continue;
        }
        writeln!(out, "## {label}\n\n{}\n", text.trim())?;
        has_dialogue = true;
    }
    ensure!(has_dialogue, "此会话没有可导出的对话文本。");
    out.flush()?;
    drop(out);
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::anyhow!("导出文件已存在，请选择其他文件名。")
        } else {
            anyhow::anyhow!("无法写入所选位置。")
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_keeps_dialogue_and_refuses_to_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("conversation.md");
        let session = SessionId::new("session-test");
        let messages = [
            Message::text(Role::System, "internal context"),
            Message::user(
                "retained summary",
                TranscriptOrigin::CompactionSummary {
                    delivered_background_tasks: Vec::new(),
                },
            ),
            Message::user_input("question"),
            Message::text(Role::Assistant, "answer"),
            Message::text(Role::Tool, "internal result"),
        ]
        .iter()
        .map(|message| serde_json::to_string(message).unwrap())
        .collect::<Vec<_>>();
        write_export(&path, &session, messages.clone()).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("## 压缩摘要\n\nretained summary"));
        assert!(contents.contains("question"));
        assert!(contents.contains("answer"));
        assert!(!contents.contains("internal"));
        assert!(write_export(&path, &session, messages).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }

    #[test]
    fn unreadable_export_leaves_no_partial_output() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("conversation.md");
        let session = SessionId::new("session-test");
        let valid = serde_json::to_string(&Message::user_input("question")).unwrap();
        assert!(write_export(&path, &session, vec![valid, "invalid json".into()]).is_err());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}
