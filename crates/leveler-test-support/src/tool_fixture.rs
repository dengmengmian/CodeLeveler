//! Test-fixture translation from the retired tool spellings.
//!
//! The product has no retired-tool dispatch: `run_command`, `shell_command`
//! and `apply_patch` are gone. The behavioral test corpus predates that
//! unification and still expresses some fixtures in the old shape. This
//! helper rewrites a fixture into the unified `command` / `edit_file` /
//! `write_file` call *before* it enters the runtime, so the test exercises the
//! production tool rather than a compatibility path. New tests should spell
//! the unified tools directly.

use serde_json::{Value, json};

/// Rewrite one scripted tool call into the unified tool contract.
pub fn normalize_tool_call(name: &str, arguments: Value) -> (String, Value) {
    match name {
        "run_command" | "shell_command" => {
            let converted = if let Some(cmd) = arguments.get("cmd").and_then(Value::as_str) {
                let mut converted = json!({"command": cmd});
                for key in ["escalate"] {
                    if let Some(value) = arguments.get(key) {
                        converted[key] = value.clone();
                    }
                }
                converted
            } else if let Some(program) = arguments.get("program").and_then(Value::as_str) {
                let args = arguments
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut converted = json!({"command": crate::command_line(program, &args)});
                for key in [
                    "cwd",
                    "timeout_seconds",
                    "background",
                    "background_lifetime",
                    "escalate",
                ] {
                    if let Some(value) = arguments.get(key) {
                        converted[key] = value.clone();
                    }
                }
                converted
            } else {
                arguments
            };
            ("command".to_string(), converted)
        }
        "apply_patch" => {
            let Some(patch) = arguments.get("patch").and_then(Value::as_str) else {
                return ("edit_file".to_string(), arguments);
            };
            if let Some((path, content)) = patch_add_file(patch) {
                return (
                    "write_file".to_string(),
                    json!({"path": path, "content": content}),
                );
            }
            if let Some(path) = patch
                .lines()
                .find_map(|line| line.strip_prefix("*** Delete File: "))
            {
                return ("delete_file".to_string(), json!({"path": path.trim()}));
            }
            let path = patch
                .lines()
                .find_map(|line| {
                    line.strip_prefix("*** Update File: ")
                        .or_else(|| line.strip_prefix("*** Delete File: "))
                })
                .map(str::trim)
                .unwrap_or("src/lib.rs");
            // One update hunk: rebuild old_text from context/`-` lines and
            // new_text from context/`+` lines. An append (no `-` line) keeps
            // the context line in both sides.
            let mut context = Vec::new();
            let mut removed = Vec::new();
            let mut added = Vec::new();
            let mut in_hunk = false;
            for line in patch.lines() {
                if line == "@@" {
                    if in_hunk {
                        break;
                    }
                    in_hunk = true;
                    continue;
                }
                if !in_hunk || line.starts_with("*** ") {
                    continue;
                }
                if let Some(text) = line.strip_prefix('-') {
                    removed.push(text.to_string());
                } else if let Some(text) = line.strip_prefix('+') {
                    added.push(text.to_string());
                } else if let Some(text) = line.strip_prefix(' ') {
                    context.push(text.to_string());
                } else {
                    context.push(line.to_string());
                }
            }
            if !in_hunk {
                // Add spans parsed above; an Update without `@@` still has
                // context and +/- body lines.
                for line in patch.lines() {
                    if let Some(text) = line.strip_prefix('-') {
                        removed.push(text.to_string());
                    } else if let Some(text) = line.strip_prefix('+') {
                        added.push(text.to_string());
                    } else if let Some(text) = line.strip_prefix(' ') {
                        context.push(text.to_string());
                    }
                }
            }
            let mut old_lines = context.clone();
            old_lines.extend(removed.iter().cloned());
            let mut new_lines = context;
            new_lines.extend(added.iter().cloned());
            let old_text = old_lines.join("\n");
            let new_text = new_lines.join("\n");
            (
                "edit_file".to_string(),
                json!({
                    "path": path,
                    "old_text": old_text,
                    "new_text": new_text,
                }),
            )
        }
        _ => (name.to_string(), arguments),
    }
}

/// The path and body of an `*** Add File:` section, when the patch has one.
pub fn patch_add_file(patch: &str) -> Option<(String, String)> {
    let mut lines = patch.lines();
    while let Some(line) = lines.next() {
        let Some(path) = line.strip_prefix("*** Add File: ") else {
            continue;
        };
        let mut body = Vec::new();
        for next in lines.by_ref() {
            if next.starts_with("*** ") {
                break;
            }
            body.push(next.strip_prefix('+').unwrap_or(next).to_string());
        }
        let mut content = body.join("\n");
        if !content.is_empty() {
            content.push('\n');
        }
        return Some((path.trim().to_string(), content));
    }
    None
}
