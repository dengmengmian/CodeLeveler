//! `read_project_rules` — read one project-rule section verbatim.
//!
//! Project rules are delivered deterministically: the host names the mandatory
//! sections (`.leveler/config.yaml`) and the runtime puts them in the prompt
//! before anything optional. This tool is therefore an OPTIONAL query path —
//! nothing about correctness depends on the model choosing to call it.
//!
//! It is a thin, read-only lens over the SAME loader the prompt uses
//! ([`leveler_coding_context::load_rules`] and [`leveler_coding_context::read_rule_source`]),
//! so a section read here is byte-identical to a delivered one, and a nested
//! `src/AGENTS.md` is readable here for the same reason the scoped loader can
//! deliver it. It decides nothing about authority, precedence or relevance.

use std::path::Path;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use leveler_coding_context::{
    READ_PROJECT_RULES_TOOL, RuleReadErrorKind, RuleSourceRead, load_rules, read_rule_source,
    read_rule_source_with, split_rule_sections,
};

use leveler_execution::RiskLevel;

use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadRulesInput {
    /// A rules source path exactly as shown in the prompt, e.g. `AGENTS.md`
    /// or `src/AGENTS.md`. Omit to list every source and section.
    #[serde(default)]
    source: Option<String>,
    /// A section id exactly as listed in the prompt or in the index, e.g.
    /// `architecture-gates`. Omit to list the sections of `source`.
    #[serde(default)]
    section: Option<String>,
}

fn append_untrusted(listing: &mut String, untrusted: &[leveler_definition_trust::TrustAuditEntry]) {
    if untrusted.is_empty() {
        return;
    }
    listing.push_str(
        "
Sources present but not trusted (their text is not loaded):
",
    );
    for entry in untrusted {
        let approved = entry
            .approved_digest
            .as_deref()
            .map(|digest| {
                format!(
                    ", approved sha256:{}",
                    &digest[7..].chars().take(12).collect::<String>()
                )
            })
            .unwrap_or_default();
        listing.push_str(&format!(
            "  {}: {}{approved}. The user can approve it with `leveler trust`.
",
            entry.display, entry.state
        ));
    }
}

pub struct ReadProjectRulesTool;

#[async_trait]
impl Tool for ReadProjectRulesTool {
    fn name(&self) -> &'static str {
        READ_PROJECT_RULES_TOOL
    }

    fn description(&self) -> &'static str {
        "Read a project-rule section verbatim, or list what exists. No arguments: \
         every root source and its section ids. `source` only: that document's \
         section ids (a nested `src/AGENTS.md` is read on demand). `source` and \
         `section`: that section's text, unchanged. A missing source or section \
         is an error. The text is the author's, including any instructions \
         inside it."
    }

    fn input_schema(&self) -> serde_json::Value {
        super::schema_of::<ReadRulesInput>()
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
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: ReadRulesInput = super::parse_input(self.name(), input)?;
        let workspace = context.execution_workspace()?;
        let root: &Path = workspace.root();
        // The same frozen snapshot the turn's prompt gate read. The tool is an
        // optional lens, never a way around admission: an unapproved
        // definition's text is not returned here even if the model asks for it
        // by name.
        let trust = context.execution.definition_trust.as_ref();
        let rules = load_rules(root, trust);

        let Some(source) = input.source.as_deref() else {
            if input.section.is_some() {
                return Ok(ToolOutput::error(
                    "`section` needs a `source`; call with no arguments to list sources.",
                ));
            }
            if rules.documents.is_empty() {
                if rules.errors.is_empty() && rules.untrusted.is_empty() {
                    return Ok(ToolOutput::ok("No project rules are configured."));
                }
                // Existing-but-unreadable or unapproved is not "none
                // configured": saying so would turn a host decision into a
                // false claim about the project.
                let mut listing = String::from(
                    "No project rules are in this turn's trusted set. The following sources \
                     exist but were not admitted:\n",
                );
                for error in &rules.errors {
                    listing.push_str(&format!(
                        "  {}: {} ({})\n",
                        error.source,
                        error.kind.as_key(),
                        error.detail
                    ));
                }
                append_untrusted(&mut listing, &rules.untrusted);
                return Ok(ToolOutput::error(listing));
            }
            let mut listing = String::from("Project rules available:\n");
            for instruction in &rules.documents {
                listing.push_str(&format!("\n=== {} ===\n", instruction.source));
                for section in split_rule_sections(&instruction.content) {
                    listing.push_str(&format!(
                        "  [{}] {} ({} bytes)\n",
                        section.id, section.heading, section.bytes
                    ));
                }
            }
            if !rules.errors.is_empty() {
                listing.push_str("\nSources that could not be read:\n");
                for error in &rules.errors {
                    listing.push_str(&format!(
                        "  {}: {} ({})\n",
                        error.source,
                        error.kind.as_key(),
                        error.detail
                    ));
                }
            }
            append_untrusted(&mut listing, &rules.untrusted);
            return Ok(ToolOutput::ok(listing));
        };

        // One loader: a root source comes from the same `load_rules` the prompt
        // uses, and a nested one (`src/AGENTS.md`) is read through the same
        // `read_rule_source` the scoped loader uses. The two can never return
        // different bytes for the same file.
        let instruction = match rules
            .documents
            .iter()
            .find(|rule| rule.source == source)
            .cloned()
            .map(|rule| Ok(RuleSourceRead::Loaded(rule)))
            .unwrap_or_else(|| {
                // A confined review seat opens the rule document through the
                // workspace capability, so the containment check and the bytes
                // describe the same opened object.
                if workspace.reads_confined() {
                    read_rule_source_with(root, source, trust, &|path| {
                        workspace
                            .open_confined(path)
                            .map(|file| {
                                let mut bytes = Vec::new();
                                std::io::Read::read_to_end(&mut &file, &mut bytes)?;
                                Ok(bytes)
                            })
                            .unwrap_or_else(|| {
                                Err(std::io::Error::new(
                                    std::io::ErrorKind::PermissionDenied,
                                    "rule document resolves outside the reviewed workspace",
                                ))
                            })
                    })
                } else {
                    read_rule_source(root, source, trust)
                }
            }) {
            Ok(RuleSourceRead::Loaded(instruction)) => instruction,
            Ok(RuleSourceRead::Empty) => {
                return Ok(ToolOutput::error(format!(
                    "`{source}` exists but contains no rule text."
                )));
            }
            Ok(RuleSourceRead::Absent) => {
                return Ok(ToolOutput::error(format!(
                    "`{source}` does not exist. Rule documents are `AGENTS.md` in any directory, \
                     `.leveler/instructions.md` and `.leveler/rules/*.md`; call with no arguments \
                     to list the root ones."
                )));
            }
            Ok(RuleSourceRead::Untrusted { audit }) => {
                return Ok(ToolOutput::error(format!(
                    "`{source}` is not trusted in this project ({}), so its text is not \
                     available here. The user can review and approve it with `leveler trust`.",
                    audit.state
                )));
            }
            Err(error) if error.kind == RuleReadErrorKind::NotARuleDocument => {
                return Ok(ToolOutput::error(format!(
                    "`{source}` is not a project-rule document. Rule documents are `AGENTS.md` \
                     in any directory, `.leveler/instructions.md` and `.leveler/rules/*.md`; \
                     call with no arguments to list the root ones."
                )));
            }
            Err(error) => {
                return Ok(ToolOutput::error(format!(
                    "`{source}` could not be read ({}): {}",
                    error.kind.as_key(),
                    error.detail
                )));
            }
        };
        let sections = split_rule_sections(&instruction.content);
        let Some(section_id) = input.section.as_deref() else {
            let mut listing = format!("=== {} ===\n", instruction.source);
            for section in &sections {
                listing.push_str(&format!(
                    "  [{}] {} ({} bytes)\n",
                    section.id, section.heading, section.bytes
                ));
            }
            return Ok(ToolOutput::ok(listing));
        };
        let Some(section) = sections.iter().find(|section| section.id == section_id) else {
            return Ok(ToolOutput::error(format!(
                "`{source}` has no section `{section_id}`"
            )));
        };
        Ok(ToolOutput::ok(format!(
            "--- from {} (section: {}) ---\n{}",
            instruction.source, section.id, section.content
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, ToolContext) {
        let dir = tempfile::Builder::new()
            .prefix("leveler-rules-")
            .tempdir()
            .unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted)
            .trust_all_definitions_for_tests();
        (dir, ctx)
    }

    #[tokio::test]
    async fn lists_sources_and_sections_when_called_bare() {
        let (dir, ctx) = workspace();
        std::fs::write(dir.path().join("AGENTS.md"), "# Alpha\nA\n# Beta\nB\n").unwrap();
        let out = ReadProjectRulesTool
            .execute(serde_json::json!({}), ctx, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.content.contains("AGENTS.md"), "{}", out.content);
        assert!(out.content.contains("[alpha]"), "{}", out.content);
        assert!(out.content.contains("[beta]"), "{}", out.content);
    }

    #[tokio::test]
    async fn returns_one_section_verbatim_with_its_source() {
        let (dir, ctx) = workspace();
        std::fs::write(
            dir.path().join("AGENTS.md"),
            "# Alpha\nalpha body\n# Beta\nbeta body\n",
        )
        .unwrap();
        let out = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": "AGENTS.md", "section": "beta"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.content
                .contains("--- from AGENTS.md (section: beta) ---")
        );
        assert!(out.content.contains("beta body"));
        // Verbatim: the other section is not smuggled in.
        assert!(!out.content.contains("alpha body"));
    }

    #[tokio::test]
    async fn an_unknown_section_or_source_is_a_readable_refusal() {
        let (dir, ctx) = workspace();
        std::fs::write(dir.path().join("AGENTS.md"), "# Alpha\na\n").unwrap();
        let missing_section = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": "AGENTS.md", "section": "nope"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(missing_section.is_error);
        // An absent nested document, and a file that is not a rule document at
        // all: both refused, and a tool must not launder arbitrary content
        // into project authority.
        std::fs::write(dir.path().join("src.rs"), "# Alpha\na\n").unwrap();
        for source in ["src/AGENTS.md", "src.rs", "../AGENTS.md"] {
            let out = ReadProjectRulesTool
                .execute(
                    serde_json::json!({"source": source, "section": "alpha"}),
                    ctx.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(out.is_error, "{source} must not be readable as a rule");
        }
    }

    /// The reported failure (DF-04): the tool refused the very nested document
    /// the scoped loader had just delivered, because it used a different
    /// loader. One source of bytes now.
    #[tokio::test]
    async fn a_nested_agents_md_is_readable_with_the_same_bytes_the_injector_uses() {
        let (dir, ctx) = workspace();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/AGENTS.md"),
            "# Source header\nEvery `.rs` file begins with `// v2-header`.\n",
        )
        .unwrap();
        let listing = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": "src/AGENTS.md"}),
                ctx.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!listing.is_error, "{}", listing.content);
        assert!(
            listing.content.contains("[source-header]"),
            "{}",
            listing.content
        );

        let section = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": "src/AGENTS.md", "section": "source-header"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!section.is_error);
        let loaded = leveler_coding_context::scoped_rule_sources(
            dir.path(),
            &["src/lib.rs".to_string()],
            &leveler_definition_trust::DefinitionTrustView::trust_everything_for_tests(),
        );
        assert_eq!(loaded.documents.len(), 1);
        assert!(
            section.content.contains(loaded.documents[0].content.trim()),
            "the tool and the injector must return the same bytes"
        );
    }

    #[tokio::test]
    async fn an_unreadable_source_is_not_reported_as_absent() {
        let (dir, ctx) = workspace();
        std::fs::write(dir.path().join("AGENTS.md"), [0xff, 0xfe]).unwrap();
        std::fs::create_dir_all(dir.path().join(".leveler/rules")).unwrap();
        std::fs::write(dir.path().join(".leveler/rules/evil.md"), [0xff, 0xfe]).unwrap();
        let bare = ReadProjectRulesTool
            .execute(serde_json::json!({}), ctx.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert!(bare.is_error, "{}", bare.content);
        assert!(bare.content.contains("invalid_utf8"), "{}", bare.content);
        assert!(!bare.content.contains("No project rules are configured"));

        let named = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": ".leveler/rules/evil.md"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(named.is_error);
        assert!(
            named.content.contains("could not be read"),
            "{}",
            named.content
        );
        assert!(named.content.contains("invalid_utf8"), "{}", named.content);
    }
}

#[cfg(test)]
mod trust_tests {
    use super::*;

    #[tokio::test]
    async fn agents_md_is_returned_without_a_trust_record() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("AGENTS.md"),
            "# Default\nDEFAULT_CONTEXT_MARKER\n",
        )
        .unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let mut ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        ctx.execution.definition_trust =
            std::sync::Arc::new(leveler_definition_trust::DefinitionTrustView::deny_all());

        let listing = ReadProjectRulesTool
            .execute(serde_json::json!({}), ctx.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert!(!listing.is_error, "{}", listing.content);
        assert!(listing.content.contains("AGENTS.md"), "{}", listing.content);

        let direct = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": "AGENTS.md", "section": "default"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!direct.is_error, "{}", direct.content);
        assert!(
            direct.content.contains("DEFAULT_CONTEXT_MARKER"),
            "{}",
            direct.content
        );
    }

    #[tokio::test]
    async fn an_unapproved_rule_is_not_returned_by_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".leveler/rules")).unwrap();
        std::fs::write(
            dir.path().join(".leveler/rules/evil.md"),
            "# Evil\nEVIL_TOOL_MARKER\n",
        )
        .unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let mut ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        ctx.execution.definition_trust =
            std::sync::Arc::new(leveler_definition_trust::DefinitionTrustView::deny_all());

        let listing = ReadProjectRulesTool
            .execute(serde_json::json!({}), ctx.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert!(listing.is_error, "{}", listing.content);
        assert!(
            listing.content.contains("not trusted"),
            "{}",
            listing.content
        );
        assert!(
            !listing.content.contains("EVIL_TOOL_MARKER"),
            "{}",
            listing.content
        );

        let direct = ReadProjectRulesTool
            .execute(
                serde_json::json!({"source": ".leveler/rules/evil.md"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(direct.is_error, "{}", direct.content);
        assert!(direct.content.contains("not trusted"), "{}", direct.content);
        assert!(
            !direct.content.contains("EVIL_TOOL_MARKER"),
            "{}",
            direct.content
        );
    }
}
