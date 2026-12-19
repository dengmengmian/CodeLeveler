//! `read_symbol` — read a symbol's definition body by name, without loading the
//! whole file. Precise via a language server; falls back to a definition scan.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_execution::RiskLevel;
use leveler_lsp::LspSessions;

use super::symbols::{extract_block, read_source, relativize, source_files};
use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

const MAX_BLOCK_LINES: usize = 200;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// The symbol name (function, type, class, ...) to read.
    symbol: String,
}

/// Constructed with the language-server sessions it uses, and nothing else.
pub struct ReadSymbolTool {
    lsp: Arc<LspSessions>,
}

impl ReadSymbolTool {
    pub fn new(lsp: Arc<LspSessions>) -> Self {
        Self { lsp }
    }
}

#[async_trait]
impl Tool for ReadSymbolTool {
    fn name(&self) -> &'static str {
        "read_symbol"
    }

    fn description(&self) -> &'static str {
        "Return the definition text of a named symbol (function, type, class, or \
         similar) and the file and line where it was found. Uses a language \
         server when one is available; otherwise scans source files. The result \
         says when no definition is found. The returned block is capped."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<Input>()
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Safe
    }

    fn supports_parallel(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: Input = super::parse_input(self.name(), input)?;
        let workspace = context.execution_workspace()?;
        let root = workspace.root().to_path_buf();

        // Precise: language-server location, then read the block from the file.
        if context.language_servers_enabled()
            && let Some(located) = self.lsp.locate(&root, &input.symbol).await
        {
            let mut body = String::new();
            for m in located.definitions.iter().take(3) {
                {
                    if context.security_control_read_denied(&m.path).is_some()
                        || context.skill_content_read_denied(&m.path).is_some()
                    {
                        continue;
                    }
                    let text = read_source(
                        &workspace,
                        std::path::Path::new(&m.path),
                        &cancellation,
                        None,
                    )
                    .await?;
                    let block = extract_block(&text, m.line as usize, MAX_BLOCK_LINES);
                    body.push_str(&format!(
                        "{}:{}\n{}\n\n",
                        relativize(&m.path, &root),
                        m.line + 1,
                        block
                    ));
                }
            }
            if !body.is_empty() {
                return Ok(ToolOutput::ok(body));
            }
        }

        // Fallback: find a defining file by scan, then extract the block there.
        let files = source_files(root.clone(), cancellation.clone()).await?;
        for rel in files {
            if context
                .skill_content_read_denied(&root.join(&rel).to_string_lossy())
                .is_some()
            {
                continue;
            }
            let text = read_source(&workspace, &root.join(&rel), &cancellation, None).await?;
            if !leveler_coding_context::defines(&text, &input.symbol) {
                continue;
            }
            if let Some(line) = definition_line(&text, &input.symbol) {
                let block = extract_block(&text, line, MAX_BLOCK_LINES);
                return Ok(ToolOutput::ok(format!("{rel}:{}\n{block}\n", line + 1)));
            }
        }

        Ok(ToolOutput::ok(format!(
            "(no definition of `{}` found)\n",
            input.symbol
        )))
    }
}

/// The line index where `symbol` is defined. Prefers a line that actually
/// *declares* it (`fn`/`struct`/`def`/`class`/…, via [`leveler_coding_context::defines`])
/// so an earlier `use`/import or a call site above the definition doesn't send
/// the reader to the wrong block. Falls back to the first whole-word mention
/// when no single line reads as a declaration.
fn definition_line(text: &str, symbol: &str) -> Option<usize> {
    if let Some(i) = text
        .lines()
        .position(|line| leveler_coding_context::defines(line, symbol))
    {
        return Some(i);
    }
    text.lines().position(|line| {
        line.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == symbol)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_line_finds_first_occurrence() {
        let text = "fn other() {}\nfn target() {}\nfn target() {}\n";
        assert_eq!(definition_line(text, "target"), Some(1));
    }

    #[test]
    fn definition_line_ignores_partial_word_matches() {
        let text = "fn targetable() {}\nfn target() {}\n";
        assert_eq!(definition_line(text, "target"), Some(1));
    }

    #[test]
    fn definition_line_returns_none_when_missing() {
        let text = "fn other() {}\n";
        assert_eq!(definition_line(text, "target"), None);
    }

    #[test]
    fn definition_line_prefers_the_declaration_over_an_earlier_use_or_call() {
        // A `use` import and a call site both mention `foo` before its real
        // definition; the reader must land on the `fn foo` line, not line 0.
        let text = "use crate::foo;\nfn bar() { foo(); }\nfn foo() {}\n";
        assert_eq!(definition_line(text, "foo"), Some(2));
    }
}
