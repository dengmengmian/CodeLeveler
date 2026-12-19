// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

// Local tool discovery and result formatting from cua-driver/src/cli.rs,
// d7c182f4d8b3c8adba82927a1d61797c23802313. No daemon or registration.
use std::process;

/// Print all tools in the registry, one per line: `name: first sentence`.
pub fn run_list_tools(tools_list: &serde_json::Value) {
    // Sort alphabetically by name to match Swift's
    // `ListToolsCommand.run()` `tools.sorted(by: { $0.name < $1.name })`.
    let mut entries = tools_list
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    entries.sort_by_key(|tool| tool.get("name").and_then(serde_json::Value::as_str));
    for tool in entries {
        let Some(name) = tool.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let description = tool
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let summary = first_sentence(description);
        if summary.is_empty() {
            println!("{name}");
        } else {
            println!("{name}: {summary}");
        }
    }
}

/// Print a tool's full description and JSON input schema.
/// Exits 64 (EX_USAGE) if the tool is unknown.
pub fn run_describe(tools_list: &serde_json::Value, name: &str) {
    let tools = tools_list
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    match tools
        .iter()
        .find(|tool| tool.get("name").and_then(serde_json::Value::as_str) == Some(name))
    {
        None => {
            eprintln!("Unknown tool: {name}");
            eprintln!("Available tools:");
            // Sort alphabetically to match Swift's `printUnknownTool`
            // (`registry.allTools.map(\.name).sorted()`).
            let mut names = tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>();
            names.sort();
            for n in names {
                eprintln!("  {n}");
            }
            process::exit(64);
        }
        Some(tool) => {
            let description = tool
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            println!("name: {name}");
            if !description.is_empty() {
                print!("\ndescription:\n{description}");
                if !description.ends_with('\n') {
                    println!();
                }
            }
            print!("\ninput_schema:\n");
            let input_schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({"type": "object"}));
            let pretty = serde_json::to_string_pretty(&input_schema)
                .unwrap_or_else(|_| input_schema.to_string());
            println!("{pretty}");
        }
    }
}

fn first_sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let flat: String = trimmed
        .split("\n\n")
        .next()
        .unwrap_or(trimmed)
        .split('\n')
        .collect::<Vec<_>>()
        .join(" ");
    let mut sentence = String::new();
    let mut prev = ' ';
    for ch in flat.chars() {
        if (prev == '.' || prev == '?' || prev == '!') && ch == ' ' {
            break;
        }
        sentence.push(ch);
        prev = ch;
    }
    let mut s = sentence.trim().to_string();
    if s.ends_with('.') {
        s.pop();
    }
    s
}

/// `page` reads (`get_text`, `query_dom`) return the page text as a text
/// block next to structured metadata, so `call` prints both by default.
fn call_keeps_text(tool: &str, args: Option<&serde_json::Value>) -> bool {
    tool == "page"
        && matches!(
            args.and_then(|a| a["action"].as_str()),
            Some("get_text" | "query_dom")
        )
}

#[cfg(test)]
mod call_tests {
    use super::{call_keeps_text, render_call_stdout};

    #[test]
    fn call_page_read_preserves_text_with_structured_content() {
        let result = serde_json::json!({
            "content": [{"type": "text", "text": "Page body"}],
            "structuredContent": {"source": "ax"}
        });
        for action in ["get_text", "query_dom"] {
            let args = serde_json::json!({"action": action});
            let with_text = call_keeps_text("page", Some(&args));
            let out = render_call_stdout(&result, None, false, with_text).unwrap();
            assert!(out.ends_with("\nPage body"), "{out}");
        }
        assert!(!call_keeps_text("other", None));
        assert!(!call_keeps_text(
            "page",
            Some(&serde_json::json!({"action": "click"}))
        ));
        let out = render_call_stdout(&result, None, false, false).unwrap();
        assert!(!out.contains("Page body"), "{out}");
    }
}

fn render_call_stdout(
    result: &serde_json::Value,
    image: Option<(String, String)>,
    text_only: bool,
    with_text: bool,
) -> Option<String> {
    let text_blocks: Vec<&str> = result
        .get("content")
        .and_then(serde_json::Value::as_array)
        .map(|content| {
            content
                .iter()
                .filter(|item| item.get("type").and_then(serde_json::Value::as_str) == Some("text"))
                .filter_map(|item| item.get("text").and_then(serde_json::Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if text_only && !text_blocks.is_empty() {
        return Some(text_blocks.join("\n"));
    }
    if let Some(structured) = result.get("structuredContent") {
        // Merge image data into the structured payload so a daemon-routed
        // image response still emits `screenshot_png_b64`.
        // Previously this path dropped the image entirely when no
        // --screenshot-out-file was given.
        let mut obj = structured.clone();
        if let (Some((b64, mime)), Some(map)) = (image, obj.as_object_mut()) {
            map.insert("screenshot_png_b64".into(), serde_json::Value::String(b64));
            map.insert(
                "screenshot_mime_type".into(),
                serde_json::Value::String(mime),
            );
        }
        let mut out = serde_json::to_string_pretty(&obj).unwrap_or_else(|_| obj.to_string());
        if with_text && !text_blocks.is_empty() {
            out.push('\n');
            out.push_str(&text_blocks.join("\n"));
        }
        return Some(out);
    }
    if text_blocks.is_empty() {
        None
    } else {
        Some(text_blocks.join("\n"))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Output {
    Default,
    Text,
    Raw,
}

pub struct Call {
    pub name: String,
    pub arguments: serde_json::Value,
    pub output: Output,
}

impl Call {
    pub fn parse(args: &[&str]) -> anyhow::Result<Self> {
        use anyhow::{Context, ensure};
        let mut output = Output::Default;
        let mut positional = Vec::new();
        let mut destination = None;
        let mut iter = args.iter().copied();
        while let Some(arg) = iter.next() {
            match arg {
                "--text" | "--raw" => {
                    ensure!(
                        output == Output::Default,
                        "only one output option is allowed"
                    );
                    output = if arg == "--raw" {
                        Output::Raw
                    } else {
                        Output::Text
                    };
                }
                "--screenshot-out-file" => {
                    ensure!(destination.is_none(), "duplicate screenshot destination");
                    let path = iter.next().context("missing screenshot destination")?;
                    ensure!(
                        !path.is_empty() && !path.starts_with("--"),
                        "invalid screenshot destination"
                    );
                    destination = Some(path);
                }
                option if option.starts_with("--screenshot-out-file=") => {
                    ensure!(destination.is_none(), "duplicate screenshot destination");
                    let path = option.trim_start_matches("--screenshot-out-file=");
                    ensure!(!path.is_empty(), "invalid screenshot destination");
                    destination = Some(path);
                }
                _ if arg.starts_with('-') => anyhow::bail!("unknown call option"),
                _ => positional.push(arg),
            }
        }
        ensure!(matches!(positional.len(), 1 | 2), "expected TOOL [JSON]");
        let name = positional[0];
        let mut arguments: serde_json::Value =
            serde_json::from_str(positional.get(1).copied().unwrap_or("{}"))?;
        ensure!(arguments.is_object(), "arguments must be a JSON object");
        if let Some(path) = destination {
            ensure!(
                matches!(name, "get_desktop_state" | "get_window_state"),
                "only desktop and window captures support a screenshot destination"
            );
            ensure!(
                arguments.get("screenshot_out_file").is_none(),
                "duplicate screenshot destination"
            );
            arguments["screenshot_out_file"] = path.into();
        }
        Ok(Self {
            name: name.to_owned(),
            arguments,
            output,
        })
    }

    pub fn print(&self, result: &serde_json::Value) {
        if self.output == Output::Raw {
            println!("{result}");
            return;
        }
        let image = result["content"].as_array().and_then(|items| {
            let item = items.iter().rev().find(|item| item["type"] == "image")?;
            Some((
                item["data"].as_str()?.to_owned(),
                item["mimeType"].as_str().unwrap_or("image/png").to_owned(),
            ))
        });
        let with_text = call_keeps_text(&self.name, Some(&self.arguments));
        if let Some(out) = render_call_stdout(result, image, self.output == Output::Text, with_text)
        {
            println!("{out}");
        }
    }
}
