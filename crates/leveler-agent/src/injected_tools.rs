//! Definitions of the executor-injected tools (request_user_input,
//! update_goal, request_permissions, spawn_agent) advertised to the model.
//!
//! `ask_user` has no definition: it is a parser alias only, see
//! [`is_user_input_tool`].

use leveler_model::{ToolCall, ToolDefinition};

/// Primary name for mid-turn clarification.
pub(crate) const REQUEST_USER_INPUT_TOOL: &str = "request_user_input";

/// Legacy alias kept for older prompts / transcripts; same Clarifier path.
pub(crate) const ASK_USER_TOOL: &str = "ask_user";

/// The first command word of an `effect` target when it names a tool the
/// runtime itself executes.
///
/// An `effect` is proved by a recorded command execution. A host tool is not a
/// command, so an effect target naming one can never be satisfied: the goal
/// would end blocked with the business work complete and no legal completion
/// path. Refuse the declaration where the model can still fix it, instead of
/// letting the completion gate manufacture a dead end.
pub(crate) fn control_tool_effect_target(target: &str) -> Option<&str> {
    let word = target.split_whitespace().next()?;
    let is_host_tool = leveler_tools::MODEL_SURFACE_TOOLS.contains(&word)
        || matches!(
            word,
            "update_plan"
                | "capability"
                | "list_agents"
                | "save_agent"
                | "delete_agent"
                | "save_skill"
                | "delete_skill"
                | UPDATE_GOAL_TOOL
                | COMMIT_TASK_TOOL
                | DECLARE_SCOPE_TOOL
                | DECLARE_INTENT_TOOL
                | GET_GOAL_SCOPE_TOOL
                | REQUEST_USER_INPUT_TOOL
                | ASK_USER_TOOL
                | SPAWN_AGENT_TOOL
                | CLAIM_WRITE_SCOPE_TOOL
                | REPORT_FINDING_TOOL
                | ADJUDICATE_FINDING_TOOL
                | REPORT_REVIEW_TOOL
                | REPORT_INVESTIGATION_TOOL
                | REQUEST_PERMISSIONS_TOOL
        );
    is_host_tool.then_some(word)
}

/// The refusal for an `effect` requirement whose target is a host tool.
pub(crate) fn control_tool_effect_refusal(field: &str, tool: &str) -> String {
    format!(
        "`{field}` names `{tool}`, a runtime control tool, not a command. The completion gate \
         proves an `effect` only from a recorded command execution, so this requirement could \
         never be satisfied. Fix: register the instruction as `named` (model judgement), or set \
         the target to the exact shell command the user asked to run."
    )
}

/// Refuse an `effect` target that names a workspace file or directory which
/// cannot be executed.
///
/// An effect is proved by a recorded command execution. A target such as
/// `internal/modules/learn/service/review.go` names a file, not an action, so
/// the declaration can never be satisfied and the goal dead-ends at
/// completion. The model can still choose `artifact`/`content`/`named`, or the
/// exact command line (`sh record-once.sh`), from the declaration refusal.
///
/// Only a target that is a single word (a path, not a command line) is
/// inspected. An executable file (`./record-once.sh`) is a legal effect.
pub(crate) fn unprovable_effect_target(
    target: &str,
    workspace_root: &std::path::Path,
) -> Option<String> {
    let target = target.trim();
    if target.is_empty() || target.split_whitespace().count() > 1 {
        return None;
    }
    let relative = target.strip_prefix("./").unwrap_or(target);
    let path = workspace_root.join(relative);
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.is_dir() {
        return Some(effect_target_refusal(target, "a directory"));
    }
    if metadata.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Some(effect_target_refusal(
                    target,
                    "a file that is not executable",
                ));
            }
        }
    }
    None
}

fn effect_target_refusal(target: &str, what: &str) -> String {
    format!(
        "`{target}` is {what}, not an executable action. The completion gate proves an `effect` \
         only from a recorded command execution, so this requirement could never be satisfied. \
         Fix: for a file the user asked to produce, use `artifact` or `content`; for a judged \
         deliverable, use `named`; or set the target to the exact command line that performs the \
         one-time action (for example `sh {target}`)."
    )
}

/// Shared schema for `request_user_input` and `ask_user`.
///
/// `questions` is the multi-question form: one interaction the user answers
/// as a set, shown as tabs. `question`/`options` remain the single-question
/// form so a model that asks one thing keeps working unchanged.
fn user_input_input_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "question": {
                "type": "string",
                "description": "The question to ask. With `questions`, use it as the interaction's one-line headline."
            },
            "options": {
                "type": "array",
                "items": { "type": "string" },
                "description": "2-4 mutually exclusive choices, one short line each. Omit for a free-text answer."
            },
            "questions": {
                "type": "array",
                "description": "Several questions answered in one interaction, one tab each.",
                "minItems": 1,
                "maxItems": 16,
                "items": {
                    "type": "object",
                    "properties": {
                        "header": {
                            "type": "string",
                            "description": "Short tab label (2-6 characters), e.g. 数据策略."
                        },
                        "question": {
                            "type": "string",
                            "description": "The full question, one short sentence."
                        },
                        "kind": {
                            "type": "string",
                            "enum": ["single", "multi", "text"],
                            "description": "single = exactly one of `options`; multi = any number of `options`; text = the user types the answer."
                        },
                        "options": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "2-4 mutually exclusive choices for single or multi, one short line each."
                        },
                        "allow_other": {
                            "type": "boolean",
                            "description": "Adds a free-text entry after the options."
                        },
                        "min_choices": {
                            "type": "integer",
                            "description": "multi only: fewest picks the user must make (default 0)."
                        },
                        "max_choices": {
                            "type": "integer",
                            "description": "multi only: most picks the user may make (default: all options)."
                        }
                    },
                    "required": ["question", "kind"]
                }
            }
        },
        "required": []
    })
}

fn user_input_description() -> String {
    format!(
        "Ask the user a question and wait for the answer (`{REQUEST_USER_INPUT_TOOL}`). \
         The turn pauses until the user responds or the request is cancelled. \
         Assistant prose does not pause the turn.\n\n\
         Use it when progress needs a decision, a policy, an approval, or \
         information only the user can provide — including decisions you must \
         not make on the user's behalf (financial, accounting, billing, \
         funding, destructive or irreversible choices). Ask instead of \
         assuming or inventing an answer, and do not end the goal as blocked \
         for a question you never asked.\n\n\
         Single question: `question`, plus optional `options` (2–4 mutually \
         exclusive choices, one short line each). Omit `options` for a free-text \
         answer such as a credential, a name, or a path.\n\n\
         Several questions in one interaction: `questions`. Each item requires \
         `question` and `kind` (`single`, `multi`, or `text`). `single` and \
         `multi` take `options`. Optional fields: `header` (short tab label), \
         `allow_other`, `min_choices`, `max_choices`. Optional `question` on the \
         call is the interaction's one-line headline."
    )
}

/// Whether `name` is a clarification tool (primary or legacy).
pub(crate) fn is_user_input_tool(name: &str) -> bool {
    name == REQUEST_USER_INPUT_TOOL || name == ASK_USER_TOOL
}

/// Primary clarification tool definition.
///
/// The legacy `ask_user` name is a parser alias only
/// ([`is_user_input_tool`]): the model-visible surface never advertises it, so
/// no definition is built for it.
pub(crate) fn request_user_input_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: REQUEST_USER_INPUT_TOOL.to_string(),
        description: user_input_description(),
        input_schema: user_input_input_schema(),
    }
}

/// The name of the injected goal-resolution tool (goal mode only). The run does
/// not end when the model goes quiet — it ends only when the model calls this to
/// mark the objective `complete` (done and truthfully reported) or `blocked`
/// (truly stuck).
pub const UPDATE_GOAL_TOOL: &str = "update_goal";

/// Whether `name` is a lifecycle-injected tool rather than a catalog tool.
///
/// These tools are not members of a capability pack. A turn that does not
/// advertise one must refuse it with the real lifecycle reason even when the
/// capability catalog itself is unavailable.
pub(crate) fn is_lifecycle_tool(name: &str) -> bool {
    matches!(
        name,
        UPDATE_GOAL_TOOL | "commit_task" | REQUEST_USER_INPUT_TOOL | ASK_USER_TOOL
    )
}

/// Why a tool call was not admitted on this request.
///
/// This is the structured input to [`unavailable_tool_message`]. The facts are
/// the host's own capability/permission/lifecycle state, never a reading of
/// the model's prose: a lifecycle tool is unavailable because there is no
/// active Goal, not because a word in the task matched a rule.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToolSurfaceFacts {
    pub goal_mode: bool,
    pub depth: u32,
    pub has_task_store: bool,
    pub read_only: bool,
    pub host_input: bool,
    pub review_seat: bool,
    pub capability: Option<crate::capability::CapabilityId>,
    pub capability_available: bool,
    pub capability_permitted: bool,
    pub capability_exposed: bool,
}

/// The model-facing reason a non-advertised tool was refused.
///
/// A lifecycle tool (`update_goal`, `commit_task`, `request_user_input`) is
/// not a capability-pack member. Telling the model to "discover and enable its
/// capability" sends it hunting for a control that does not exist, spends a
/// round on `capability(enable)`, and leaks internal mechanics into the user's
/// transcript. Only a tool that actually belongs to a pack may receive that
/// guidance; every other cause is stated as what it is.
pub(crate) fn unavailable_tool_message(name: &str, facts: &ToolSurfaceFacts) -> String {
    // A delegated child has no Goal of its own. Its work belongs to the
    // parent's objective, so the lifecycle reason it needs is that boundary —
    // not a claim that "the previous Goal has ended", which is false there.
    if name == UPDATE_GOAL_TOOL && facts.depth > 0 {
        return "A delegated sub-agent cannot resolve the parent Goal; report the result to \
                the parent instead."
            .to_string();
    }
    if name == UPDATE_GOAL_TOOL && !facts.goal_mode {
        return "There is no active Goal in this turn: the previous Goal has ended, so \
                `update_goal` is not available. Answer the user's request directly. Do not \
                enable a capability for it, and do not mention this internal tool in the \
                user-facing reply."
            .to_string();
    }
    if name == "commit_task" {
        if facts.depth > 0 {
            return "A delegated sub-agent cannot declare a task.".to_string();
        }
        if facts.goal_mode {
            return "A Goal is already active in this turn; `commit_task` is only for \
                    delegating a task from a Chat turn. Resolve the active Goal with \
                    `update_goal`."
                .to_string();
        }
        if !facts.has_task_store {
            return "This execution has no durable task store, so `commit_task` is \
                    unavailable."
                .to_string();
        }
        if facts.read_only {
            return "This turn is read-only, so `commit_task` is unavailable.".to_string();
        }
    }
    if name == "request_user_input" || name == ASK_USER_TOOL {
        if facts.review_seat {
            return "A read-only review seat cannot ask the user.".to_string();
        }
        if !facts.host_input {
            return "This execution has no host-input channel, so asking the user is \
                    unavailable."
                .to_string();
        }
    }
    if let Some(id) = facts.capability {
        if !facts.capability_permitted {
            return format!(
                "The `{}` capability is not permitted by this session's permission profile; \
                 enabling it cannot help.",
                id.as_str()
            );
        }
        if !facts.capability_available {
            return format!(
                "The `{}` capability is not available on this host; enabling it cannot help.",
                id.as_str()
            );
        }
        if !facts.capability_exposed {
            return format!(
                "The `{}` capability is not enabled for this request. Use \
                 `capability(action=\"enable\", id=\"{}\")` if the task needs it.",
                id.as_str(),
                id.as_str()
            );
        }
        // The capability is exposed NOW but this call is still refused: the
        // enable landed after this request's tool surface was composed. The
        // next request carries the tool; retrying in this round cannot.
        return format!(
            "`{name}` is not on this request's tool surface; the `{}` capability was \
             enabled after this request was composed and will be available on the \
             following request. Do not call it again in this round.",
            id.as_str()
        );
    }
    format!("Tool `{name}` is not available on this request.")
}

/// Resolve the current objective. Verification is evidence, not a universal
/// completion gate: the description asks for a truthful claim about the
/// current workspace state, not for a named proof tool. Completion semantics,
/// the objective-as-stated rule, and the tool's shape are unchanged. A plan is
/// a declaration the model may update freely; the description does not require
/// a terminal Plan refresh.
pub(crate) fn update_goal_tool_definition() -> ToolDefinition {
    let description = String::from(
        "Resolve the current objective. Call this ONLY to end the task or this work window. \
            `complete` when every requirement is done against the current workspace state; \
            `blocked` when you are genuinely and repeatedly stuck (if only the user can decide \
            or inform, use `request_user_input` when advertised and wait instead); `yield` \
            when the objective is not done and nothing obstructs it, but this window must end — \
            the runtime opens the next window with the same objective, plan and history. Never \
            yield to abandon work you could finish now. Going silent does NOT end the task. \
            Do not mark complete on unproven or indirect evidence, and do not redefine success \
            down to what already exists: `complete` means the objective AS THE USER STATED IT. \
            If it conflicts with something you must not change (a test pinning the opposite \
            behavior, a frozen interface, an explicit prohibition), do NOT narrow it into a \
            weaker task — that is a false completion. Report `blocked`, name the exact conflict, \
            and first revert edits that served only the abandoned attempt. Partial conflicts are the \
            same rule: when only PART is satisfiable, delivering that part while exempting the \
            rest is the same false completion; block naming what cannot be satisfied and why. \
            Goal-wide evidence when the goal has NO recorded requirement set: `verification` = \
            `passed` with one execution citation per line in `detail` (checked against the \
            execution record, after your last change), or `not_applicable` with the reason. A \
            command's name is never classified; a completion that changed the workspace with no \
            citation is unverified, never verified. Cite a still-valid passing run; do not rerun \
            only to mint a citation. A run from before the related change is stale. \
            With a recorded requirement set, the runtime checks each active deliverable against \
            its own execution and workspace record: `requirements` is optional and needed only \
            for a `named` requirement without a registered check, or to report a requirement \
            `not_done` or `unverifiable`. `verification` is not used for that goal. \
            A requirement with a path, literal or declared command \
            is checked against the workspace or recorded executions (a `tests` command must have \
            a passing run). An `effect` is a one-time action: its recorded successful execution \
            is the evidence even after later edits, so never rerun it just to refresh a \
            citation; a stale execution you cannot re-establish is an `unverifiable` boundary, \
            not a reason to repeat an irreversible action. A resident service is proven by a \
            finite probe, never by the service process. A `named` requirement is model \
            judgement; a registered check must pass and is cited in `check_call_id`. \
            `unverifiable` is an explicit boundary, not an exemption from an observed fact.",
    );
    ToolDefinition {
        name: UPDATE_GOAL_TOOL.to_string(),
        description,
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "enum": ["complete", "blocked", "yield"],
                    "description": "Required. `complete`, `blocked`, or `yield`; the meaning of each is defined by the tool description above."
                },
                "blocked_kind": {
                    "type": "string",
                    "enum": ["external", "user_decision"],
                    "description": "Only meaningful with status=blocked. `user_decision` when progress needs a decision or information only the user can provide; `external` (default) otherwise. A user_decision block without a request in this turn is repaired once; a second identical declaration is accepted as an explicit degradation."
                },
                "summary": {
                    "type": "string",
                    "description": "Required. Non-empty terminal account shown to the user. Concise goal summary shown by the TUI as a recap, not the user's answer. Keep ≤12 words for complete; longer only when blocked. For yield: what this window accomplished and what remains. Do not restate the user question or list files you read."
                },
                "deliver_answer": {
                    "type": "boolean",
                    "description": "Set true when the visible text you wrote in this SAME response is your complete final answer to the user, ready to be delivered verbatim. No later round only to repeat it. It may also be the last text you wrote before a bookkeeping-only round (`update_plan`) with no work tool in between. Omit it when the text only announces a next step or reports progress, or before a needed citation is recorded. Once you have offered an answer, setting this again does not replace it. A citation repair does not replace an answer already written: cite `call_id:<id>` or the exact command, and leave the answer text as it stands."
                },
                "revise_answer": {
                    "type": "boolean",
                    "description": "Set true only when the visible text of this response REPLACES the answer you already offered because new evidence changed your conclusion. It implies `deliver_answer`. Omit it when you are only repairing verification citations or reporting progress for an answer that is still correct; the answer already written remains the delivery."
                },
                "next_step": {
                    "type": "string",
                    "description": "Optional concrete follow-up for the user. Omit this field when no genuine next step remains; never copy or paraphrase the conversation merely to fill it."
                },
                "verification": {
                    "type": "object",
                    "description": "Only for a goal with no recorded requirement set: the \
                                    executions you cite as evidence. With a requirement set, the \
                                    runtime checks each requirement against its own record and \
                                    this field is not used.",
                    "properties": {
                        "status": {
                            "type": "string",
                            "enum": ["passed", "not_applicable"]
                        },
                        "detail": {
                            "type": "string",
                            "description": "One citation per line: `call_id:<id>` or the exact command (a trailing result note is ignored). For not_applicable: why no executable check exists."
                        }
                    },
                    "required": ["status", "detail"]
                },
                "requirements": {
                    "type": "array",
                    // No fixed `maxItems`: the cap is the number of active
                    // deliverables in THIS goal, which the schema cannot know
                    // when the tool is defined. `parse_accounting` enforces the
                    // real cap and names it in the refusal.
                    "description": "Optional. Omit when every active deliverable is mechanically \
                                    checkable: the runtime accounts those from its own execution \
                                    and workspace record. Add an entry only for a model-judgement \
                                    `named` requirement, or to report `not_done` / `unverifiable`. \
                                    Keyed by id, not by restating the requirement text.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {
                                "type": "string",
                                "description": "The requirement's stable id, for example \"R1\"."
                            },
                            "status": {
                                "type": "string",
                                "enum": ["done", "not_done", "unverifiable"]
                            },
                            "evidence": {
                                "type": "string",
                                "description": "Optional. What proves it; the runtime records its own execution or workspace fact when omitted."
                            },
                            "check_call_id": {
                                "type": "string",
                                "description": "Optional. The runtime binds the newest matching passing run of the registered check. Set this only to name another run; an older run is refused."
                            }
                        },
                        "required": ["id", "status"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["status", "summary"]
        }),
    }
}

/// The tool result the model reads when a Goal resolution was accepted.
///
/// An accepted completion can still carry boundaries the runtime could not
/// verify: a requirement the user stated that no command, file or record can
/// prove. Those boundaries are already shown to the user, and before this they
/// existed only there — the model wrote the delivery without them and could
/// claim more than the record held. This states the runtime's own facts on the
/// acceptance, which is not extra work and costs nothing when there is no
/// boundary.
pub(crate) fn completion_receipt(resolution: &str, warnings: &[String]) -> String {
    let mut receipt = format!("{resolution}.");
    if warnings.is_empty() {
        return receipt;
    }
    receipt.push_str(
        "\nUnverified boundaries of this completion — the runtime could not check these \
         mechanically, so they rest on your account, not on evidence:",
    );
    for warning in warnings.iter().take(6) {
        receipt.push_str("\n- ");
        receipt.push_str(warning);
    }
    if warnings.len() > 6 {
        receipt.push_str(&format!("\n- …and {} more", warnings.len() - 6));
    }
    receipt.push_str(
        "\nYour answer must not present these as verified. Say which parts you verified and \
         which parts you did not.",
    );
    receipt
}

/// The name of the injected task-commitment tool (Chat turns only).
///
/// This is the goal-commitment entry, not a delegation entry: the model
/// declares that the user's request is work to be carried to completion, and
/// the running turn binds itself to a durable goal. No sub-agent is created —
/// `spawn_agent` is the only tool that delegates. It is not inferred from the
/// user's words.
pub const COMMIT_TASK_TOOL: &str = "commit_task";

/// The structured `GoalIntercepted` kind the executor emits when it refuses a
/// `commit_task` declaration. The declaration is what leaves the work
/// unregistered, whatever field the refusal names.
///
/// This is the durable registration fact: clients must not infer that state
/// from the terminal's warning list — a plain Chat answer can carry an
/// unrelated review warning without ever attempting a declaration. This wire
/// value is retained for replay of records written before
/// [`COMMIT_INVALID_DECLARATION_KIND`] existed; new refusals use the accurate
/// kind below.
pub const COMMIT_REFUSED_KIND: &str = "acceptance_narrowed";

/// The structured kind for a `commit_task` whose arguments are not a valid
/// declaration at all: a missing or mistyped field, a value over its limit, a
/// requirement that cannot be anchored, or an acceptance check that does not
/// exist. Naming this "acceptance_narrowed" stated a cause the refusal never
/// established. The gate itself is unchanged — the declaration is still
/// refused and the work remains unregistered.
pub const COMMIT_INVALID_DECLARATION_KIND: &str = "invalid_declaration";

/// Whether this `GoalIntercepted` kind is a refused `commit_task` declaration.
/// Both values mean the same durable fact; one is the legacy wire value.
pub fn is_commit_refusal_kind(kind: &str) -> bool {
    kind == COMMIT_REFUSED_KIND || kind == COMMIT_INVALID_DECLARATION_KIND
}

/// Commit the current Chat turn to the Goal lifecycle.
///
/// The Chat guidance states when a durable goal contract is worth binding.
/// This tool states what a requirement records. The runtime never classifies
/// the user's text: no keyword, length, tool count or round count decides
/// this — the model reads the request's meaning and expected result.
/// The name of the read-only effective-scope tool.
pub(crate) const GET_GOAL_SCOPE_TOOL: &str = "get_goal_scope";

/// Read-only projection of the goal's recorded requirement set and history.
pub(crate) fn get_goal_scope_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: GET_GOAL_SCOPE_TOOL.to_string(),
        description: "Read this goal's recorded requirement set and, on request, its ordered \
            change history. Every requirement carries a stable id, kind, state, the verbatim \
            user span it was declared from, and the acceptance check the model associated with \
            it. The runtime never re-derives this set from prose, so this is the exact set the \
            completion gate reads. Read-only; it never registers or changes a goal."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Zero-based index of the first requirement to return (default 0)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 50,
                    "description": "Maximum requirements (and history events) to return (default 20)."
                },
                "history": {
                    "type": "boolean",
                    "description": "Also list the ordered requirement-change events with the turn that authorized each one."
                }
            },
            "additionalProperties": false
        }),
    }
}

/// The structured requirement-scope tool.
pub(crate) const DECLARE_SCOPE_TOOL: &str = "declare_scope";

/// The `kind` enum the model sees, from the runtime's own kind list.
fn requirement_kind_enum() -> serde_json::Value {
    serde_json::json!(
        leveler_lifecycle::RequirementKind::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>()
    )
}

/// The conditional `target` contract, generated from the runtime's own
/// `requires_target` truth. A schema cannot conditionally require a field
/// without an `if`/`then` construct that not every provider accepts, so the
/// contract is stated in the field descriptions and enforced by validation.
/// Generating the kind list keeps the model's copy and the runtime from
/// drifting apart.
fn requirement_target_contract() -> String {
    let kinds = leveler_lifecycle::RequirementKind::ALL
        .iter()
        .filter(|kind| kind.requires_target())
        .map(|kind| format!("`{}`", kind.as_str()))
        .collect::<Vec<_>>();
    format!(
        "{} need `target` (path, file or exact command). Kind: behavior the user wants \
         working is `tests`, with ONE exact runnable command (split suites; `cargo test and \
         pnpm test` is a sentence, not a command); a one-time action is `effect`; a judged \
         deliverable is `named`. A `command`/`tests` target must be \
         a FINITE command that exits 0; a resident service never exits, so prove it with a \
         finite probe (`curl -sf .../health`, an e2e suite) or a `named` registered check. \
         `wait_task(until: match)` readiness is an observation, not a terminal result. \
         `effect` is a one-time action (append, migration, external submit): its successful \
         execution is the evidence and is not re-run after later changes; also declare \
         `artifact`/`content` when the resulting state matters.",
        kinds.join(", ")
    )
}

/// A non-blocking advisory for a `tests`/`command` target that joins two
/// commands with prose (`cargo test and pnpm test`).
///
/// The declaration is still recorded: the runtime does not re-interpret the
/// target, and refusing a string it cannot parse as shell syntax would be a
/// guess. But the model learns at declaration time, not at settlement, that
/// the gate will look for THIS exact line and find no such execution.
pub(crate) fn descriptive_multi_command_hint(target: &str) -> Option<String> {
    let words: Vec<&str> = target.split_whitespace().collect();
    let index = words.iter().position(|word| *word == "and")?;
    // `echo rock and roll` is one command; require a command-like phrase on
    // BOTH sides before calling the target descriptive. This stays a
    // conservative string shape, not a shell parse.
    if index < 2 || index + 2 >= words.len() {
        return None;
    }
    Some(format!(
        "`{target}` looks like two commands joined by the word \"and\". `tests`/`command` takes \
         ONE exact command line: declare one requirement per suite, or join them with `&&` when \
         both must pass. The completion gate matches the declared line literally, so a sentence \
         will have no execution record."
    ))
}

fn requirement_verification_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "Executable check for a named deliverable; exits nonzero when its outcome is absent.",
        "properties": {
            "tool": {"type": "string", "enum": ["command"]},
            "arguments": {
                "type": "object",
                "description": "`command` is the complete command line; `cwd` is optional.",
                "properties": {
                    "command": {"type": "string"},
                    "cwd": {"type": "string"}
                },
                "required": ["command"],
                "additionalProperties": false
            }
        },
        "required": ["tool", "arguments"],
        "additionalProperties": false
    })
}

/// Parse a model-facing definition without retaining its command arguments.
pub(crate) fn parse_requirement_verification(
    value: &serde_json::Value,
    registered_by: &str,
) -> Result<leveler_lifecycle::RequirementVerification, &'static str> {
    let shape_error = "expected a verification object with tool and arguments";
    let input = value
        .as_object()
        .filter(|fields| fields.len() == 2)
        .ok_or(shape_error)?;
    let tool = input
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .ok_or(shape_error)?;
    let arguments = input.get("arguments").ok_or(shape_error)?;
    let fields = arguments
        .as_object()
        .ok_or("verification arguments must be an object")?;
    let allowed = match tool {
        "command" => ["command", "cwd"].as_slice(),
        // Historical declarations keep their recorded contract; the model is
        // only offered the unified form.
        "run_command" => ["program", "args", "cwd"].as_slice(),
        "shell_command" => ["cmd", "cwd"].as_slice(),
        _ => return Err("verification tool must be command"),
    };
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("verification arguments contain a field unsupported by the registered tool");
    }
    if arguments.to_string().len() > 16_384 {
        return Err("verification arguments may not exceed 16384 bytes");
    }
    let fingerprint = match crate::executor::goal_verification::command_invocation(tool, arguments)
    {
        Some(fingerprint) => fingerprint,
        None if tool == "run_command"
            && fields
                .get("program")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|program| program.trim().is_empty()) =>
        {
            return Err(
                "run_command verification needs a non-empty `arguments.program` (the executable \
                 to run); put its arguments in `arguments.args`",
            );
        }
        None if tool == "shell_command"
            && fields
                .get("cmd")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|cmd| cmd.trim().is_empty()) =>
        {
            return Err(
                "shell_command verification needs a non-empty `arguments.cmd` (the shell line \
                 to run)",
            );
        }
        None if tool == "command"
            && fields
                .get("command")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|command| command.trim().is_empty()) =>
        {
            return Err(
                "command verification needs a non-empty `arguments.command` (the complete \
                 command line to run)",
            );
        }
        None => {
            return Err(
                "verification arguments must describe a command with valid program or cmd, args, \
                 and cwd",
            );
        }
    };
    Ok(leveler_lifecycle::RequirementVerification {
        fingerprint,
        registered_by: registered_by.to_string(),
    })
}

/// Declare what the user's messages in this turn change about the goal's
/// requirements.
///
/// The runtime validates that each operation's `source_quote` occurs in a user
/// message delivered in this turn, that referenced requirement ids exist in
/// this goal, and that the operation sequence is legal over the recorded
/// history. It never interprets the text: the model supplies the reading, the
/// runtime supplies identity, order and durability.
pub(crate) fn declare_scope_tool_definition() -> ToolDefinition {
    let description = String::from(
        "Change this goal's recorded requirements when a user message adds, amends, replaces, \
            waives or restores something. Add the requirements a user message states with \
            `requirements`; change already recorded ones with `operations`. Changes use \
            requirement ids from commit_task or get_goal_scope. Do not waive a check because it failed, or an \
            obligation the user still owes. Every declaration is anchored to a user message in \
            this turn, an earlier message of this same goal, or their answer to your question: \
            each requirement and operation needs `source_quote` or `source_span`, and the runtime \
            checks the quote really occurs there (a span is extracted from the message itself), \
            so never paraphrase or invent one. `amend` changes fields of an active requirement \
            but cannot change a mechanical `target`; `replace` retires an active requirement and mints a new id carrying the \
            replacement, and a replacement that does not strictly strengthen an owed \
            requirement must quote user words other than the ones that declared it; `waive` \
            marks an active requirement no longer owed without deleting its history and also \
            needs different user words than the declaration; `restore` revives a waived \
            requirement. Constraints use the same kinds as deliverables. Do not waive or replace \
            an unrelated requirement the user did not mention: every operation must quote the \
            user's own words for that change.",
    );
    let kind_enum = requirement_kind_enum();
    let target_contract = requirement_target_contract();
    let mechanical_kinds = serde_json::json!([
        "artifact",
        "artifact_absent",
        "command",
        "effect",
        "content",
        "tests"
    ]);
    let non_mechanical_kinds = serde_json::json!([
        "named",
        "forbidden",
        "baseline",
        "preparation",
        "constraint"
    ]);
    // One of the two source forms is required. Providers do not always
    // enforce nested conditionals, so the parser still checks this.
    let source_rule = serde_json::json!([
        {"required": ["source_quote"], "properties": {"source_quote": {"type": "string"}}},
        {"required": ["source_span"]}
    ]);
    let source_quote = serde_json::json!({
        "type": ["string", "null"],
        "description": "Verbatim span of a user message in this turn, an earlier message of this \
                        same goal, or their answer to your question that states this change. \
                        Whitespace differences are tolerated; paraphrases are not. Required: \
                        write the quote, or `null` only when you use `source_span`."
    });
    let source_span = serde_json::json!({
        "type": "object",
        "description": "1-based inclusive line range of a user message that states this change: \
                        the newest one, an earlier message of this same goal, or their answer. \
                        Count only the text the user typed: a host-pinned objective block or any \
                        other runtime notice is a separate message, not part of it. The runtime \
                        extracts the original text itself, so punctuation width and line wrapping \
                        cannot refuse a real user statement. The range is read from the newest \
                        user message that has those lines; if you mean an older message whose \
                        lines the newest one also covers, pass `source_quote` instead. Lines are \
                        separated by newlines; a final trailing newline adds no line. Give either \
                        `source_span` or `source_quote`, not both. Prefer this when exact \
                        punctuation is easy to mistype.",
        "properties": {
            "start_line": {"type": "integer", "minimum": 1},
            "end_line": {"type": "integer", "minimum": 1}
        },
        "required": ["start_line", "end_line"],
        "additionalProperties": false
    });
    let requirement_item = serde_json::json!({
        "type": "object",
        "properties": {
            "kind": {
                "type": "string",
                "enum": kind_enum,
                "description": format!(
                    "Required. artifact = must exist; artifact_absent = must be gone; \
                     command = exact command that checks the current state; effect = one-time \
                     action the user asked to perform; named = outcome with an optional \
                     registered verification; content = literal line in `target`; tests = suite \
                     run by `target`; others not owed. {target_contract}"
                )
            },
            "text": {
                "type": "string",
                "description": "Required. The user's requirement. For content, the exact line the target must contain."
            },
            "target": {
                "type": "string",
                "description": "The path, file or exact command named by `kind`; required for artifact, artifact_absent, command, effect, content and tests."
            },
            "cwd": {
                "type": "string",
                "description": "Workspace-relative directory for a `tests`/`command` target; omit for the root. Part of the check identity."
            },
            "check": {
                "type": "string",
                "description": "An acceptance check covering it, copied exactly. Omit when none covers it."
            },
            "verification": requirement_verification_schema(),
            "source_quote": {
                "type": ["string", "null"],
                "description": "Verbatim user span that states this requirement; `null` only when you use `source_span`. The exact rule is on `operations[].source_quote`."
            },
            "source_span": {
                "type": "object",
                "description": "1-based line range of the user's message; the runtime extracts the text itself. Count only what the user typed. The exact rule is on `operations[].source_span`.",
                "properties": {
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1}
                },
                "required": ["start_line", "end_line"],
                "additionalProperties": false
            }
        },
        // A mechanical kind carries the identity of its check: without a
        // target the runtime has nothing to match. The two variants make that
        // fact part of the shape the model generates, not only prose. The
        // source rule stays at the item's `oneOf`: providers that honor only
        // `required` still see the nullable `source_quote` key.
        "required": ["kind", "text", "source_quote"],
        "oneOf": source_rule,
        "allOf": [{
            "oneOf": [
                {
                    "required": ["kind", "text", "target", "source_quote"],
                    "properties": {"kind": {"enum": mechanical_kinds}}
                },
                {
                    "required": ["kind", "text", "source_quote"],
                    "properties": {"kind": {"enum": non_mechanical_kinds}}
                }
            ]
        }],
        "additionalProperties": false
    });
    let operation_item = serde_json::json!({
        "type": "object",
        "properties": {
            "op": {
                "type": "string",
                "enum": ["amend", "replace", "waive", "restore"],
                "description": "Required. `op` is the change to an existing requirement; `kind` is the requirement kind, not the operation. Add new requirements with `requirements`."
            },
            "requirement_id": {
                "type": "string",
                "description": "The existing requirement this operation targets. Required for amend, replace, waive and restore."
            },
            "kind": {
                "type": "string",
                "enum": kind_enum,
                "description": "Required for replace; optional for amend. Same kinds and target contract as `requirements`."
            },
            "text": {
                "type": "string",
                "description": "The requirement text, as in `requirements[].text`. Required for replace; optional for amend."
            },
            "target": {
                "type": "string",
                "description": "The target named by `kind`, as in `requirements[].target`. For `amend`, set it only when changing `kind` to a strictly stronger mechanical kind; an existing target is fixed in place."
            },
            "cwd": {
                "type": "string",
                "description": "As in `requirements[].cwd`; fixed in place once evidence exists."
            },
            "source_quote": source_quote,
            "source_span": source_span,
            "check": {
                "type": "string",
                "description": "An acceptance check covering it, copied exactly. Omit when none covers it."
            },
            "verification": requirement_verification_schema(),
            "reason": {
                "type": "string",
                "description": "Optional short note, especially for waive or replace: why the requirement changed."
            }
        },
        "required": ["op", "source_quote"],
        "oneOf": source_rule,
        "allOf": [{
            "oneOf": [
                {
                    "required": ["op", "requirement_id", "source_quote"],
                    "properties": {"op": {"const": "amend"}}
                },
                {
                    "required": ["op", "requirement_id", "kind", "text", "source_quote"],
                    "properties": {"op": {"const": "replace"}}
                },
                {
                    "required": ["op", "requirement_id", "source_quote"],
                    "properties": {"op": {"const": "waive"}}
                },
                {
                    "required": ["op", "requirement_id", "source_quote"],
                    "properties": {"op": {"const": "restore"}}
                }
            ]
        }],
        "additionalProperties": false
    });
    ToolDefinition {
        name: DECLARE_SCOPE_TOOL.to_string(),
        description,
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "requirements": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 40,
                    "description": "Add the requirements this user message states (preferred for an initial declaration). `requirements` and `operations` count together toward one 40-item declaration per call.",
                    "examples": [[{
                        "kind": "artifact",
                        "text": "the file the user asked for",
                        "target": "report.json",
                        "source_quote": "write the report to report.json"
                    }]],
                    "items": requirement_item
                },
                "operations": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 40,
                    "description": "Change a recorded requirement, or add one alongside another change. `requirements` and `operations` count together toward one 40-item declaration per call.",
                    "examples": [[{
                        "op": "replace",
                        "requirement_id": "R1",
                        "kind": "content",
                        "text": "the corrected line",
                        "target": "report.json",
                        "source_quote": "replace it with this line"
                    }]],
                    "items": operation_item
                }
            },
            "anyOf": [
                {"required": ["requirements"]},
                {"required": ["operations"]}
            ],
            "additionalProperties": false
        }),
    }
}

/// The name of the structured user-intent tool.
pub(crate) const DECLARE_INTENT_TOOL: &str = "declare_intent";

/// Translate the user's newest message into the lifecycle transition it means.
///
/// This is the only entry point through which a user message can continue,
/// pause, re-bound, amend or cancel a goal. The runtime never reads the
/// message's words: it validates that `source_quote` really occurs in the
/// newest user input, that every named plan step exists in the model's own
/// declared plan, and that the operation sequence is a legal transition over
/// the durable goal state. Every language, length and phrasing is equally
/// valid — the model supplies the meaning, the runtime supplies the mechanics.
pub(crate) fn declare_intent_tool_definition() -> ToolDefinition {
    let description = String::from(
        "State what the user's messages in this turn mean for the task lifecycle. Call this \
            BEFORE continuing, pausing, changing or cancelling an existing goal, from any \
            language or phrasing. `source_quote` or `source_span` must name the part of the \
            user message in this turn that carries the instruction — the runtime checks the quote \
            really occurs there (a span is extracted from the message itself), so never \
            paraphrase or invent one. Put the operations in the order the \
            user meant them: `continue_task` releases a pause, `pause_task` stops at a \
            boundary, `set_pause_boundary` / `replace_pause_boundary` move a future boundary \
            without releasing a current pause, `amend_current_task` records a refinement of \
            the same goal, `cancel_task` ends it, `start_independent_task` says the request is \
            unrelated to any running goal, `answer_only` says the user asked a question and \
            no new goal drive is authorized. It does not waive, cancel or complete an obligation \
            an existing goal still owes. Compose them for a compound instruction such as \
            \"continue, but pause after stage three\": continue_task, then \
            set_pause_boundary. A boundary names a `step_id` from your own plan, so call \
            update_plan with stable `id` values first. Only a declaration of this tool can \
            release a pause or cancel a goal; your own prose cannot. If the user's message \
            does not change the lifecycle, do not call this.",
    );
    ToolDefinition {
        name: DECLARE_INTENT_TOOL.to_string(),
        description,
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "source_quote": {
                    "type": ["string", "null"],
                    "description": "Verbatim span of a user message in this turn that this declaration interprets. Whitespace differences are tolerated; paraphrases are not. Required: write the quote, or `null` only when you use `source_span`."
                },
                "source_span": {
                    "type": "object",
                    "description": "1-based inclusive line range of the user's newest message that this declaration interprets. Count only the text the user typed: a host-pinned objective block or any other runtime notice is a separate message, not part of it. The runtime extracts the original text itself, so punctuation width and line wrapping cannot refuse a real instruction. Lines are separated by newlines; a final trailing newline adds no line. Give either `source_span` or `source_quote`, not both. Prefer this when exact punctuation is easy to mistype.",
                    "properties": {
                        "start_line": {"type": "integer", "minimum": 1},
                        "end_line": {"type": "integer", "minimum": 1}
                    },
                    "required": ["start_line", "end_line"],
                    "additionalProperties": false
                },
                "goal_id": {
                    "type": "string",
                    "description": "The running goal this applies to. Omit when exactly one running goal exists for this task; the runtime refuses to guess among several."
                },
                "operations": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 8,
                    "description": "At most 8 operations per call. Split a larger declaration into multiple calls.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": [
                                    "continue_task",
                                    "pause_task",
                                    "set_pause_boundary",
                                    "replace_pause_boundary",
                                    "amend_current_task",
                                    "start_independent_task",
                                    "cancel_task",
                                    "answer_only"
                                ]
                            },
                            "boundary": {
                                "type": "object",
                                "description": "Required for pause_task, set_pause_boundary and replace_pause_boundary.",
                                "properties": {
                                    "kind": {
                                        "type": "string",
                                        "enum": ["now", "after_any_step", "after_step"]
                                    },
                                    "step": {
                                        "type": "object",
                                        "description": "Required when kind is after_step.",
                                        "properties": {
                                            "step_id": {"type": "string"},
                                            "label": {"type": "string"}
                                        },
                                        "required": ["step_id"],
                                        "additionalProperties": false
                                    }
                                },
                                "required": ["kind"],
                                "additionalProperties": false
                            }
                        },
                        "required": ["kind"],
                        "additionalProperties": false
                    },
                    "description": "Ordered operations. Applied in this order. At most 8 operations per call; split a larger declaration into multiple calls."
                }
            },
            "required": ["operations", "source_quote"],
            "oneOf": [
                {"required": ["source_quote"], "properties": {"source_quote": {"type": "string"}}},
                {"required": ["source_span"]}
            ],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn commit_task_tool_definition() -> ToolDefinition {
    let description = String::from(
        "Bind this Chat turn to a durable goal. Chat can already do the work without this call. \
         The session stays Chat, and this does not commit files to Git. The task persists until \
         update_goal(complete|blocked). requirements are the owed outcomes and constraints, the \
         smallest set that states the user's request. A plan step or a file read is not one, and \
         a plan is not copied in. Do not merge two outcomes the user stated separately. A design's \
         future implementation is not a current obligation. Do not register verification, content \
         or artifact for a function, API or file the user did not ask to create now. Use named or \
         constraint for a written result. Register verification only for a finite check of the \
         current result, before running it. content is an exact line the user required, not a \
         stand-in for behavior. Anchor each entry to the user's words. Do not waive a check the \
         user still owes, or because it failed.",
    );
    let kind_enum = requirement_kind_enum();
    let target_contract = requirement_target_contract();
    ToolDefinition {
        name: COMMIT_TASK_TOOL.to_string(),
        description,
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "objective": {
                    "type": "string",
                    "description": "The user's requested end state. Used only when this turn carries no user text; otherwise the user's message is the objective and this value is ignored. Do not add, narrow or rewrite requirements."
                },
                "acceptance": {
                    "type": "array",
                    "items": {"type": "string"},
                    "minItems": 1,
                    "maxItems": 20,
                    "description": "The model's concrete checks of the owed outcomes. Cover every deliverable; one check may name several related deliverables. Not a copy of the execution plan."
                },
                "requirements": {
                    "type": "array",
                    "maxItems": 40,
                    "description": "Owed outcomes and constraints, not plan steps. Anchor each with source_quote or source_span.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": kind_enum,
                                "description": format!(
                                    "artifact = must exist; artifact_absent = must be gone; \
                                     command = exact command that checks the current state; \
                                     effect = one-time action the user asked to perform; \
                                     named = outcome with an optional registered verification; \
                                     content = literal in target; tests = suite run by `target`; \
                                     others not owed. {target_contract}"
                                )
                            },
                            "text": {
                                "type": "string",
                                "description": "The user's requirement. For content, the exact line the target must contain."
                            },
                            "target": {
                                "type": "string",
                                "description": "The path, file or exact command named by `kind`."
                            },
                            "cwd": {
                                "type": "string",
                                "description": "Workspace-relative directory the `tests`/`command` target runs in; omit for the root. Part of the check identity; refused for other kinds."
                            },
                            "source_quote": {
                                "type": ["string", "null"],
                                "description": "Verbatim span of a user message in this turn or of their answer to your question that states it; the runtime checks it occurs there. Required: write the quote, or `null` only when you use `source_span`."
                            },
                            "source_span": {
                                "type": "object",
                                "description": "1-based inclusive line range in the user's newest message; the runtime cuts that text itself. Count only the text the user typed: a host-pinned objective block or any other runtime notice is a separate message, not part of it. Use instead of `source_quote`, not both.",
                                "properties": {
                                    "start_line": {"type": "integer", "minimum": 1},
                                    "end_line": {"type": "integer", "minimum": 1}
                                },
                                "required": ["start_line", "end_line"],
                                "additionalProperties": false
                            },
                            "check": {
                                "type": "string",
                                "description": "One `acceptance` entry covering it, copied exactly."
                            },
                            "verification": requirement_verification_schema()
                        },
                        "required": ["kind", "text", "source_quote"],
                        "oneOf": [
                            {"required": ["source_quote"], "properties": {"source_quote": {"type": "string"}}},
                            {"required": ["source_span"]}
                        ],
                        "additionalProperties": false
                    }
                },
                "task_relation": {
                    "type": "string",
                    "enum": ["continue", "new"],
                    "description": "When a goal is already running and the objective differs, use continue to extend it or new for independent work."
                }
            },
            "required": ["acceptance"],
            "additionalProperties": false
        }),
    }
}

/// The Chat commitment rule. It is a product contract, not a classifier:
/// the model declares the commitment with `commit_task`, and every behavior
/// change follows that durable fact. Kept as a constant so its prompt cost is
/// measured, not guessed.
///
/// It is named COMMITMENT, not delegation, because the two are different
/// actions: committing keeps this turn working toward a goal, while delegation
/// (`spawn_agent`) starts another agent. One word for both made the model's own
/// summary of its work claim it had delegated a task it had only committed.
pub(crate) const TASK_COMMIT_GUIDANCE: &str = "TASK COMMITMENT: Chat already investigates, reads and edits \
     files, runs commands, uses a plan, calls tools, tests and delivers. `commit_task` does not unlock \
     any of that. It binds a durable goal: the owed outcomes, the completion gate, and continuity past \
     this window. Call it when that contract is what the work needs. Do not call it for a question, an \
     explanation, a status or verification check, a discussion, a small change, because a plan exists, \
     or because tools will run; if unsure, do not call it. You may call it later in the same turn, once \
     the work shows it needs that contract; do not restart finished work or widen the user's request. \
     Do not call it again when a legal goal for this work already exists. Once committed, the \
     runtime keeps the turn until update_goal resolves the task.";

/// The name of the injected request-permissions tool.
pub(crate) const REQUEST_PERMISSIONS_TOOL: &str = "request_permissions";

/// The name of the injected sub-agent spawn tool.
pub(crate) const SPAWN_AGENT_TOOL: &str = "spawn_agent";

/// The review seat's restricted spawn surface. It reuses the spawn tool's
/// name and lifecycle, but advertises only what a Lead Reviewer may decide:
/// one self-contained investigation objective. Role, agent definition, write
/// scope and background mode are fixed by host admission, never by this call.
pub(crate) fn review_investigation_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: SPAWN_AGENT_TOOL.to_string(),
        description: "Start an independent read-only investigation child. The child starts a \
            new conversation: it does not see this one, so `task` must be complete on its own. \
            It holds the same review object, read-only tools and permission boundary as this \
            review; it cannot write, run commands, change scope, or delegate further. Calls in \
            one assistant message run concurrently. `run_in_background` defaults to true: the \
            call returns the child's id immediately and the runtime reports its structured \
            investigation when it settles; false waits for that result before returning. Use \
            `task` to state the objective, the business question, the scope and the evidence \
            you need; you remain responsible for synthesising the final review.\n\n\
            This is an independent investigation, not a verdict. The child reports observed \
            facts, constraints, examined scope, unresolved questions and candidate defects; \
            read them as evidence, including when it finds no defect."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short display name for the investigation, roughly 3–8 words."
                },
                "task": {
                    "type": "string",
                    "description": "The complete, self-contained investigation objective: what to establish, where to look, and what evidence to return."
                },
                "run_in_background": {
                    "type": "boolean",
                    "description": "Defaults to true: the call returns the child's id immediately and the runtime reports settlement later. false: wait for the result before this call returns."
                }
            },
            "required": ["task", "title"],
            "additionalProperties": false
        }),
    }
}

/// The tool the model calls to run a focused sub-agent on a self-contained
/// subtask, getting back only its final result. Emitting several calls in one
/// turn runs the sub-agents CONCURRENTLY.
pub(crate) fn spawn_agent_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: SPAWN_AGENT_TOOL.to_string(),
        description: "Start a child agent on a subtask. The child uses this model \
            and workspace and starts a new conversation: it does not see this one. \
            `task` is the child's whole instruction. `title` is the short display \
            name and stays fixed for that child's lifetime.\n\n\
            Calls in one assistant message run concurrently. Calls in a later \
            message run after those return. The runtime caps the number of child \
            agents one task may start; when the cap is reached, a further call is \
            refused and the remaining work must be done directly. \
            `run_in_background` defaults to true: \
            the call returns the child's id immediately, and the runtime reports \
            the child's result, including partial work, when the child settles. \
            false waits for that result before this call returns.\n\n\
            The child can read immediately. A write requires claim_write_scope. \
            The ownership fence denies overlapping claims and refuses this \
            agent's writes, by editor or by shell, to a path a running child owns.\n\n\
            `agent` names a declarative agent (project `.leveler/agents/<name>/`, \
            user-level, or built-in). That definition fixes capability, tools, \
            write bounds, model, and instructions. A different `role` or `profile` \
            on the same call is refused. `profile` and `role` are aliases: \
            explorer is read-only, worker is a scoped writer and requires `files`, \
            default claims its own write scope. Reviewer cannot be requested. An \
            unknown agent or role is refused."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short display name for the delegated task, roughly 3–8 words. Not a copy of `task`. Fixed for the child's lifetime."
                },
                "task": { "type": "string", "description": "The complete, self-contained instruction for the sub-agent." },
                "profile": {
                    "type": "string",
                    "enum": ["default", "explorer", "worker"],
                    "description": "Optional capability contract: explorer = read-only investigation; worker = scoped writer (requires `files`); default = claims its own write scope. Omit for the default child. Reviewer is harness-launched and cannot be requested here. Alias of `role` when both agree; conflicting values are refused."
                },
                "role": {
                    "type": "string",
                    "enum": ["default", "explorer", "worker"],
                    "description": "Optional. Historical alias of `profile`. explorer = read-only investigation; worker = legacy pre-scoped writer (requires `files`); default = normal child that claims its own write scope."
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Legacy, for role='worker' only: pre-claimed exclusive paths. Normal children omit this and claim their own scope after reading the code."
                },
                "agent": {
                    "type": "string",
                    "description": "Name of an available agent (project `.leveler/agents/<name>/`, user-level, or built-in). Its definition sets the capability; an unknown or invalid name is refused."
                },
                "run_in_background": {
                    "type": "boolean",
                    "description": "Defaults to true: the call returns the child's id immediately and the runtime reports settlement later. false: this call waits for the child's result."
                }
            },
            "required": ["task", "title"]
        }),
    }
}

/// The tool a CHILD calls to acquire exclusive write authority over the paths
/// it actually needs, after reading enough code to know them (late-bound
/// ownership: SPAWN != WRITE AUTHORITY).
pub(crate) const CLAIM_WRITE_SCOPE_TOOL: &str = "claim_write_scope";

pub(crate) fn claim_write_scope_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: CLAIM_WRITE_SCOPE_TOOL.to_string(),
        description: "Claim exclusive write authority over the listed files or \
            directories. Before the first successful claim, mutations are refused. \
            The grant is exclusive and atomic: every path or none. An overlapping \
            claim is denied while another child holds it. The grant is released \
            when this child finishes. A denial does not change the workspace. A \
            later call can add paths."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Relative files or directories to own exclusively (a directory covers its whole subtree, e.g. 'src/output/'). Claim the smallest scope that covers your work — never the repository root."
                }
            },
            "required": ["paths"]
        }),
    }
}

/// Runtime default resolution for `run_in_background`: an omitted parameter
/// means background. The model relies on the advertised default; it does not
/// have to reproduce it on every call.
pub(crate) fn resolve_run_in_background(arguments: &serde_json::Value) -> bool {
    arguments
        .get("run_in_background")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// The tool a CHILD calls to report one typed finding as it is confirmed.
pub(crate) const REPORT_FINDING_TOOL: &str = "report_finding";

pub(crate) fn report_finding_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: REPORT_FINDING_TOOL.to_string(),
        description: "Record one finding. Each call stores one finding and the \
            parent receives the stored findings with this child's result, including \
            when the run stops early.\n\n\
            Arguments: `kind` (required: relevant_file, relevant_symbol, \
            dependency, callsite, risk, test, config, observation, correctness), \
            `summary` (required text), optional `file`, optional `symbol`. \
            Reviewers may also supply `title`, `dimension`, `severity`, \
            `confidence`, `line`, `evidence`, `impact`, `recommendation` and \
            `reproduced`; ordinary explorers/workers can omit them."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": [
                        "relevant_file", "relevant_symbol", "dependency",
                        "callsite", "risk", "test", "config", "observation",
                        "correctness"
                    ],
                    "description": "What kind of thing this finding is."
                },
                "summary": {
                    "type": "string",
                    "description": "One specific, evidence-backed sentence."
                },
                "file": { "type": "string", "description": "The file it concerns, if any." },
                "symbol": { "type": "string", "description": "The symbol it concerns, if any." },
                "title": {
                    "type": "string",
                    "description": "Review only: a one-line title. Defaults to summary."
                },
                "dimension": {
                    "type": "string",
                    "enum": ["code", "business", "security", "architecture", "test", "delivery", "session"],
                    "description": "Review only: which review lens found this."
                },
                "severity": {
                    "type": "string",
                    "enum": ["p0", "p1", "p2", "p3"],
                    "description": "Review only: impact if real. p0 is critical."
                },
                "confidence": {
                    "type": "string",
                    "enum": ["high", "medium", "low"],
                    "description": "Review only: confidence that the finding is real."
                },
                "line": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Review only: 1-based line in `file`."
                },
                "evidence": {
                    "type": "string",
                    "description": "Review only: the concrete code path, output or test that shows it."
                },
                "impact": {
                    "type": "string",
                    "description": "Review only: what goes wrong, for whom, under which input/timing."
                },
                "recommendation": {
                    "type": "string",
                    "description": "Review only: the direction of a fix."
                },
                "reproduced": {
                    "type": "boolean",
                    "description": "Review only: whether the reviewer actually reproduced it."
                }
            },
            "required": ["kind", "summary"]
        }),
    }
}

/// The tool a Lead Reviewer calls to adjudicate one candidate finding.
///
/// Investigator findings arrive as CANDIDATES. This tool is the only way a
/// candidate becomes a formal finding, is rejected, is merged into a duplicate
/// root cause, or is explicitly left unresolved.
pub(crate) const ADJUDICATE_FINDING_TOOL: &str = "adjudicate_finding";

pub(crate) fn adjudicate_finding_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: ADJUDICATE_FINDING_TOOL.to_string(),
        description: "Decide what happens to one CANDIDATE finding reported by an \
            independent investigator. Investigator findings are evidence, not defects: \
            they do not count as this review's findings until you adopt them here. The \
            finding ids are listed in the settlement notice (for example \
            `Structured findings adopted: f-4, f-5`; `f-4` is the id you use).\n\n\
            `disposition`:\n\
            - `adopted`: you verified it and it is a formal finding of this review.\n\
            - `rejected`: you found evidence against it; it stays in the record but \
            never counts as a defect.\n\
            - `duplicate`: it is the same root cause as `duplicate_of`; name the \
            surviving finding.\n\
            - `unresolved`: still unverified; it stays a pending candidate.\n\n\
            You may adjust `severity`, `confidence` or `title` when adopting. Unmentioned \
            candidates remain unresolved; they are never adopted or rejected implicitly. \
            Call this once per candidate you decide."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "finding_id": {
                    "type": "string",
                    "description": "The candidate id from the settlement notice, e.g. `f-4`."
                },
                "disposition": {
                    "type": "string",
                    "enum": ["adopted", "rejected", "unresolved", "duplicate"],
                    "description": "The Lead Reviewer's decision for this candidate."
                },
                "reason": {
                    "type": "string",
                    "description": "The evidence-based reason for the decision."
                },
                "evidence_refs": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "File:line, symbol or test references supporting the decision."
                },
                "severity": {
                    "type": "string",
                    "enum": ["p0", "p1", "p2", "p3"],
                    "description": "Adoption only: override the candidate's severity."
                },
                "confidence": {
                    "type": "string",
                    "enum": ["high", "medium", "low"],
                    "description": "Adoption only: override the candidate's confidence."
                },
                "title": {
                    "type": "string",
                    "description": "Adoption only: a one-line formal title."
                },
                "duplicate_of": {
                    "type": "string",
                    "description": "Required for `duplicate`: the id of the surviving finding."
                }
            },
            "required": ["finding_id", "disposition"]
        }),
    }
}

/// The tool a REVIEWER calls to declare its coverage, limitations and
/// conclusion as data.
pub(crate) const REPORT_REVIEW_TOOL: &str = "report_review";

pub(crate) fn report_review_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: REPORT_REVIEW_TOOL.to_string(),
        description: "Submit the review's formal report and structured result. Call it \
            after the investigation, before the final message. `report` is the COMPLETE, \
            standalone report body (Markdown); it is the report of record, shown to the \
            user and persisted, and your final chat message is never substituted for it. \
            If you submit again, the new call replaces the earlier report as a new \
            revision. If new investigation evidence arrives after your submission, \
            adjudicate it and submit a revised complete report; otherwise the runtime \
            will mark the earlier report as not covering the latest evidence.\n\n\
            `formal_findings` is the exact set of durable formal finding ids this report \
            presents: your own `report_finding` records and the candidates you explicitly \
            adopted with `adjudicate_finding`. List their real ids (for example `f-4`), \
            never a re-numbered sequence; a missing or extra id is refused. Candidate, \
            rejected and duplicate ids are NOT formal findings and may not be cited in \
            `formal_findings` or in the report body; the runtime renders those records \
            from structured data.\n\n\
            `conclusion` is your verdict: issues_found, no_issues_found or \
            inconclusive. It is independent of the execution status: a completed \
            review may be inconclusive, and a review with no findings is not \
            automatically no_issues_found.\n\n\
            `coverage` lists one entry per dimension you actually examined. Omit \
            dimensions outside the requested scope; do not claim `reviewed` for a \
            dimension you only skimmed. When the brief lists acceptance checks or \
            requirement IDs, name them in `scope` or `evidence_refs`; a check the \
            development agent declared is not a user requirement. `limitations` \
            states what you could not establish and why (`environment`, \
            `permission`, `tool_capability`, `scope`, `other`)."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "report": {
                    "type": "string",
                    "description": "The complete formal report body, in Markdown. It must \
                        stand alone: scope, what was found and why it matters, coverage, \
                        limitations and conclusion. Cite formal finding ids only; ids of \
                        candidates, duplicates or rejected findings are not identities."
                },
                "formal_findings": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "The durable ids of this report's formal findings, \
                        exactly as recorded by `report_finding` / `adjudicate_finding` \
                        (empty when there are none). The runtime refuses a set that does \
                        not match the review's formal records."
                },
                "conclusion": {
                    "type": "string",
                    "enum": ["issues_found", "no_issues_found", "inconclusive"],
                    "description": "The reviewer's verdict for this declared scope."
                },
                "coverage": {
                    "type": "array",
                    "description": "One entry per dimension actually examined.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "dimension": {
                                "type": "string",
                                "enum": ["code", "business", "security", "architecture", "test", "delivery", "session"]
                            },
                            "status": {
                                "type": "string",
                                "enum": ["not_applicable", "not_reviewed", "partial", "reviewed"]
                            },
                            "scope": {
                                "type": "string",
                                "description": "The concrete area or files this dimension covered."
                            },
                            "evidence_refs": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "File:line, event sequence or command evidence you used."
                            },
                            "limitations": {
                                "type": "string",
                                "description": "What this dimension could not cover."
                            }
                        },
                        "required": ["dimension", "status"]
                    }
                },
                "limitations": {
                    "type": "array",
                    "description": "Review-wide limits on what could be established.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": ["environment", "permission", "tool_capability", "scope", "other"]
                            },
                            "detail": { "type": "string" }
                        },
                        "required": ["kind", "detail"]
                    }
                }
            },
            "required": ["report", "formal_findings", "conclusion"]
        }),
    }
}

/// The tool an independent investigator calls to declare what it established
/// as structured evidence for the Lead Reviewer.
pub(crate) const REPORT_INVESTIGATION_TOOL: &str = "report_investigation";

pub(crate) fn report_investigation_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: REPORT_INVESTIGATION_TOOL.to_string(),
        description: "Record the structured result of this independent investigation. Call it \
            once, before the final message. The Lead Reviewer receives it with this child's \
            result, including when the run stops early. It is evidence, not a verdict: report \
            what you actually established, the business rules you confirmed or treat as \
            candidate invariants, the scope you examined, what remains unresolved, and what \
            limited you. Candidate defects belong in `report_finding`; this tool carries the \
            facts that let the parent combine investigations. Do not fill every field when \
            the investigation did not need it, but an empty result is not useful.\n\n\
            `observed_facts` are implementation facts backed by real evidence (each may carry \
            `evidence_refs`). `business_constraints` are confirmed rules or explicitly marked \
            candidate invariants. `evidence_refs` are concrete file:line, symbol, commit or \
            event identities. Never state a guess as an observed fact."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "objective": {
                    "type": "string",
                    "description": "The investigation objective, in your own words."
                },
                "observed_facts": {
                    "type": "array",
                    "description": "Implementation facts you established from real evidence.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "statement": { "type": "string" },
                            "evidence_refs": {
                                "type": "array",
                                "items": { "type": "string" }
                            }
                        },
                        "required": ["statement"],
                        "additionalProperties": false
                    }
                },
                "business_constraints": {
                    "type": "array",
                    "description": "Confirmed business rules, or candidate invariants you mark as candidates.",
                    "items": { "type": "string" }
                },
                "examined_scope": {
                    "type": "array",
                    "description": "What you actually examined (files, modules, symbols, commits, events).",
                    "items": { "type": "string" }
                },
                "unresolved_questions": {
                    "type": "array",
                    "description": "Questions that still need evidence, and why.",
                    "items": { "type": "string" }
                },
                "limitations": {
                    "type": "array",
                    "description": "What limited this investigation (tools, time, environment, scope, permissions).",
                    "items": { "type": "string" }
                },
                "evidence_refs": {
                    "type": "array",
                    "description": "Global concrete references used by this investigation.",
                    "items": { "type": "string" }
                }
            },
            "required": ["objective"],
            "additionalProperties": false
        }),
    }
}

/// Turn-scoped elevations from an approved `request_permissions` call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TurnPermissionGrants {
    pub network: bool,
    /// Allow writes to the current workspace's Git metadata while preserving
    /// the workspace boundary.
    pub repository_git: bool,
    /// Drop OS write confinement for run_command/shell_command this turn.
    pub unrestricted_fs: bool,
}

impl TurnPermissionGrants {
    pub fn is_empty(self) -> bool {
        !self.network && !self.repository_git && !self.unrestricted_fs
    }

    /// Whether everything `requested` asks for is already granted.
    pub fn covers(self, requested: Self) -> bool {
        (self.network || !requested.network)
            && (self.repository_git || self.unrestricted_fs || !requested.repository_git)
            && (self.unrestricted_fs || !requested.unrestricted_fs)
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            network: self.network || other.network,
            repository_git: self.repository_git || other.repository_git,
            unrestricted_fs: self.unrestricted_fs || other.unrestricted_fs,
        }
    }
}

/// Parse model arguments for `request_permissions` (current fields plus legacy aliases).
///
/// - `network` (bool): request network for the rest of the turn
/// - `filesystem`: `"workspace"` (default) | `"git"` | `"unrestricted"` — Git
///   permits current-repository metadata writes; unrestricted clears confinement
/// - `full_access` (bool): shorthand for network + unrestricted filesystem
/// - If none of the above are set, defaults to **network only** (legacy behavior)
pub(crate) fn parse_permission_request(
    args: &serde_json::Value,
) -> (String, String, TurnPermissionGrants) {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("(未说明)")
        .to_string();
    let reason = args
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let (mut grants, named) = parse_grant_axes(args);
    if !named {
        // Legacy: only action/reason → network elevation.
        grants.network = true;
    }
    (action, reason, grants)
}

/// The command tools whose calls may carry an `escalate` retry.
const ESCALATABLE_TOOLS: [&str; 3] = ["command", "shell_command", "run_command"];

/// Read the grant axes (`network` / `filesystem` / `full_access`) shared by
/// `request_permissions` and a command's `escalate`. Returns the grants plus
/// whether any axis was actually named — the two callers disagree on what an
/// unnamed axis means, so that judgement stays with them.
fn parse_grant_axes(args: &serde_json::Value) -> (TurnPermissionGrants, bool) {
    let full_access = args
        .get("full_access")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let network = args.get("network").and_then(|v| v.as_bool());
    let filesystem = args
        .get("filesystem")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if full_access {
        return (
            TurnPermissionGrants {
                network: true,
                repository_git: false,
                unrestricted_fs: true,
            },
            true,
        );
    }
    let named = network.is_some() || !filesystem.is_empty();
    (
        TurnPermissionGrants {
            network: network.unwrap_or(false),
            repository_git: filesystem == "git",
            unrestricted_fs: matches!(
                filesystem,
                "unrestricted" | "full" | "full_access" | "danger-full-access"
            ),
        },
        named,
    )
}

/// Whether a tool's calls may carry `escalate`.
pub(crate) fn is_escalatable_tool(name: &str) -> bool {
    ESCALATABLE_TOOLS.contains(&name)
}

/// Parse a command call's `escalate` retry into its reason and grants.
///
/// `None` means the call is an ordinary one. Unlike `request_permissions`,
/// an `escalate` naming no axis yields EMPTY grants rather than the legacy
/// network default: this argument exists to answer a denial the model just
/// saw, so it must name the axis that denial was about. The caller turns
/// empty grants into a refusal.
pub(crate) fn parse_escalation(args: &serde_json::Value) -> Option<(String, TurnPermissionGrants)> {
    let escalate = args.get("escalate")?;
    if !escalate.is_object() {
        return None;
    }
    let reason = escalate
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (grants, _) = parse_grant_axes(escalate);
    Some((reason, grants))
}

/// The command line an `escalate` prompt shows the user. The command IS the
/// action here — unlike `request_permissions`, the model does not restate it.
pub(crate) fn escalation_action(call: &ToolCall) -> String {
    if let Some(cmd) = call
        .arguments
        .get("cmd")
        .or_else(|| call.arguments.get("command"))
        .and_then(|v| v.as_str())
    {
        return cmd.to_string();
    }
    let program = call
        .arguments
        .get("program")
        .and_then(|v| v.as_str())
        .unwrap_or(call.name.as_str());
    let args: Vec<&str> = call
        .arguments
        .get("args")
        .and_then(|v| v.as_array())
        .map(|args| args.iter().filter_map(|arg| arg.as_str()).collect())
        .unwrap_or_default();
    format!("{program} {}", args.join(" ")).trim().to_string()
}

/// An `escalate` that names no axis. Refused without a prompt: there is
/// nothing concrete to ask the user to approve.
pub(crate) fn escalation_missing_axis_message() -> String {
    "escalate named no permission: set `network: true`, `filesystem: \"git\"` or `filesystem: \"unrestricted\"`, \
     or `full_access: true` on it, matching the access the sandbox actually denied. \
     The command was NOT run."
        .to_string()
}

/// The `escalate` property added to each command tool's published schema.
fn escalation_property() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "Retry this EXACT command with elevated permission after the \
            sandbox denied it. The approval prompt this raises is how the user consents \
            — do not ask in prose first, and do not call request_permissions for it. \
            Ground it in a denial you just saw: never escalate speculatively. Ask only for \
            what that denial showed: a network failure needs `network`, not `filesystem`. \
            The user chooses whether the grant covers this call or the rest of the turn. \
            If the user denies, that answer is final.",
        "properties": {
            "reason": {
                "type": "string",
                "description": "One sentence for the user: why this exact command needs the wider access."
            },
            "network": {
                "type": "boolean",
                "description": "This call needs network access."
            },
            "filesystem": {
                "type": "string",
                "enum": ["workspace", "git", "unrestricted"],
                "description": "git = allow current-repository Git metadata writes while keeping workspace confinement; unrestricted = drop workspace confinement. Request the narrowest axis matching the observed denial."
            },
            "full_access": {
                "type": "boolean",
                "description": "Shorthand for network=true and filesystem=unrestricted."
            }
        },
        "required": ["reason"]
    })
}

/// Publish `escalate` on the command tools.
///
/// Mounted only while the profile actually confines something — under
/// 完全访问 there is nothing to escalate to, so the argument would only invite
/// a pointless prompt (same reason `request_permissions` is withheld there).
pub(crate) fn advertise_escalation(tools: &mut [ToolDefinition]) {
    for tool in tools
        .iter_mut()
        .filter(|tool| is_escalatable_tool(&tool.name))
    {
        if let Some(properties) = tool
            .input_schema
            .get_mut("properties")
            .and_then(|p| p.as_object_mut())
        {
            properties.insert("escalate".to_string(), escalation_property());
        }
    }
}

/// Offer the explicit effect binding on the unified command tool.
///
/// The binding is a Goal fact, so a plain Chat surface does not carry it. It
/// is optional: a command that exactly matches an effect target still counts
/// without it, and the completion gate keeps that historical rule.
pub(crate) fn advertise_effect_binding(tools: &mut [ToolDefinition]) {
    for tool in tools.iter_mut().filter(|tool| tool.name == "command") {
        if let Some(properties) = tool
            .input_schema
            .get_mut("properties")
            .and_then(|properties| properties.as_object_mut())
        {
            properties.insert(
                "effect_id".to_string(),
                serde_json::json!({
                    "type": "string",
                    "minLength": 1,
                    "description": "Only when this execution is the evidence for a one-time \
                        `effect` requirement in the current goal: pass that requirement's id \
                        (for example R4). The command line must be the requirement's declared \
                        target, either alone or as a member of a line joined only by `&&`. The \
                        runtime binds the successful execution to the requirement. `;`, `||`, \
                        a pipeline, a redirect, a background start or an environment assignment \
                        cannot prove the member ran and is refused before execution."
                }),
            );
        }
    }
}

/// How long an approved elevation lasts. `request_permissions` holds for the
/// rest of the turn, and its prompt says so. A command's `escalate` lasts as
/// long as the option the user picks — this call ("仅允许本次") or the turn
/// ("本轮对话内允许") — so its description claims neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantScope {
    Turn,
    SingleCall,
}

impl GrantScope {
    fn fs_note(self) -> &'static str {
        match self {
            Self::Turn => "本轮写不受工作区沙箱限制",
            Self::SingleCall => "写不受工作区沙箱限制",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Turn => "本轮需要",
            Self::SingleCall => "需要",
        }
    }
}

/// What the user reads at the moment they decide.
///
/// It used to glue three machine fields with colons and nest them in
/// parentheses — "命令请求网络:curl -sS …(原因:用户要求…)" — inside the
/// parentheses the client adds of its own. One sentence, one separator.
pub(crate) fn permission_request_description(
    action: &str,
    reason: &str,
    grants: TurnPermissionGrants,
    scope: GrantScope,
) -> String {
    let mut parts = Vec::new();
    if grants.network {
        parts.push("网络");
    }
    if grants.repository_git {
        parts.push("当前仓库 Git 元数据写入");
    }
    if grants.unrestricted_fs {
        parts.push(scope.fs_note());
    }
    let what = if parts.is_empty() {
        "权限".to_string()
    } else {
        parts.join(" + ")
    };
    let prefix = scope.prefix();
    let mut text = format!("{prefix}{what}");
    if !action.trim().is_empty() {
        text.push_str(" · ");
        text.push_str(action.trim());
    }
    if !reason.trim().is_empty() {
        text.push_str(" · 原因：");
        text.push_str(reason.trim());
    }
    text
}

pub(crate) fn permission_grant_message(granted: bool, grants: TurnPermissionGrants) -> String {
    if granted {
        permission_granted_message(grants)
    } else {
        permission_denied_by_user_message()
    }
}

fn permission_granted_message(grants: TurnPermissionGrants) -> String {
    let mut parts = Vec::new();
    if grants.network {
        parts.push("网络访问");
    }
    if grants.repository_git {
        parts.push("当前仓库 Git 元数据写入");
    }
    if grants.unrestricted_fs {
        parts.push("本轮无限制写(命令不再套工作区写沙箱)");
    }
    if parts.is_empty() {
        "已获授权。".to_string()
    } else {
        format!("已获授权:本轮允许{}。", parts.join("、"))
    }
}

/// Model-facing result when a person clicked Deny. English is protocol
/// guidance for the model, not TUI copy.
pub(crate) fn permission_denied_by_user_message() -> String {
    "The user explicitly denied this permission request. \
     Continue only with capabilities already available. \
     Do not request the same or broader permission again for this task \
     unless the user explicitly changes their decision. \
     If you now need the user to perform an action or provide information, \
     use request_user_input. \
     If the task cannot proceed without the denied capability, \
     report the task as blocked rather than repeatedly retrying."
        .to_string()
}

pub(crate) fn permission_already_denied_message() -> String {
    "The user already denied this permission for the current task. \
     Do not request it again. Continue only with capabilities already available, \
     or use request_user_input if you need the user to act."
        .to_string()
}

pub(crate) fn permission_denied_unattended_message() -> String {
    "Permission was not granted (no human was available to approve). \
     Continue only with capabilities already available. \
     Do not treat this as a user refusal."
        .to_string()
}

/// Outcome of `request_permissions`. Human Deny is not the same fact as
/// a headless auto-deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PermissionRequestOutcome {
    Granted {
        grants: TurnPermissionGrants,
        /// The user chose to allow it for the rest of this turn, not just
        /// what was asked. Only a single-call escalation reads it; a
        /// `request_permissions` grant already lasts the turn.
        for_turn: bool,
        message: String,
    },
    DeniedByUser {
        requested: TurnPermissionGrants,
        message: String,
    },
    DeniedUnattended {
        requested: TurnPermissionGrants,
        message: String,
    },
    Invalid {
        message: String,
    },
}

impl PermissionRequestOutcome {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Granted { message, .. }
            | Self::DeniedByUser { message, .. }
            | Self::DeniedUnattended { message, .. }
            | Self::Invalid { message } => message,
        }
    }

    pub(crate) fn is_error(&self) -> bool {
        !matches!(self, Self::Granted { .. })
    }
}

/// Apply turn grants onto a tool context (network + optional unrestricted FS).
pub(crate) fn apply_turn_grants(
    mut ctx: leveler_tools::ToolContext,
    grants: TurnPermissionGrants,
) -> leveler_tools::ToolContext {
    if grants.network {
        ctx.policy.grant_network();
    }
    if grants.repository_git {
        ctx.policy.grant_repository_git();
    }
    if grants.unrestricted_fs {
        ctx.policy.grant_unrestricted_fs();
    }
    ctx
}

/// The tool the model calls to ask for elevated permission (network / filesystem).
pub(crate) fn request_permissions_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: REQUEST_PERMISSIONS_TOOL.to_string(),
        description: "Ask for a permission grant that lasts the rest of this turn. \
            Arguments: `action` (required), optional `reason`, `network` (bool), \
            `filesystem` (`workspace`, `git`, or `unrestricted`), `full_access` \
            (bool: network plus unrestricted filesystem). A call that names none \
            of those three requests network only. `git` allows current-repository \
            Git metadata writes. `unrestricted` drops command write confinement. \
            Approval applies the named grant until the turn ends. Denial grants \
            nothing. This tool is not offered when the mode is already full access."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "description": "What you want to do that needs permission." },
                "reason": { "type": "string", "description": "Why it is necessary." },
                "network": { "type": "boolean", "description": "Request network access for this turn." },
                "filesystem": {
                    "type": "string",
                    "enum": ["workspace", "git", "unrestricted"],
                    "description": "workspace = keep write sandbox (default); git = allow current-repository Git metadata writes; unrestricted = no write confinement for commands this turn."
                },
                "full_access": {
                    "type": "boolean",
                    "description": "Shorthand for network=true and filesystem=unrestricted."
                }
            },
            "required": ["action"]
        }),
    }
}

/// Agent plan synchronization contract. The plan is the user's live view of
/// the work and the seed a resumed turn reads. The runtime records and shows it
/// but never enforces it: it does not infer statuses, does not require a
/// terminal refresh, and does not require every step to be completed.
#[cfg(test)]
mod plan_sync_contract_tests {
    const BASE_PROMPT: &str = include_str!("../prompts/base.md");

    fn plan_section() -> &'static str {
        let start = BASE_PROMPT
            .find("## Plan")
            .expect("base prompt must carry a plan section");
        let rest = &BASE_PROMPT[start + 2..];
        &BASE_PROMPT[start..start + 2 + rest.find("\n## ").unwrap_or(rest.len())]
    }

    #[test]
    fn base_prompt_says_the_plan_is_a_declaration() {
        let section = plan_section();
        for needle in [
            "update_plan",
            "declared intent",
            "not verification evidence",
        ] {
            assert!(
                section.contains(needle),
                "plan section lost `{needle}`:\n{section}"
            );
        }
    }

    /// A completed step is an observed outcome. The prompt does not script
    /// when to retry or how to rewrite the list.
    #[test]
    fn completed_means_an_observed_outcome() {
        let section = plan_section();
        assert!(
            section.contains("Only observed outcomes justify `completed`"),
            "COMPLETE lost:\n{section}"
        );
    }

    #[test]
    fn a_failed_action_is_not_reported_completed() {
        let section = plan_section();
        assert!(
            section.contains(
                "failed, denied, abandoned or unfinished work must not be reported as completed"
            ),
            "FAILURE lost:\n{section}"
        );
        assert!(
            !section.contains("stays `in_progress`"),
            "the plan contract must not tell the model to retry:\n{section}"
        );
    }

    #[test]
    fn an_abandoned_step_is_not_marked_completed() {
        let section = plan_section();
        assert!(
            section.contains("abandoned"),
            "abandoned work must not be reported completed:\n{section}"
        );
        assert!(
            !section.contains("rewrite that step"),
            "rewriting the plan is the model's decision:\n{section}"
        );
    }

    /// Timing rules for when the plan must move are strategy.
    #[test]
    fn the_plan_section_does_not_schedule_updates() {
        let section = plan_section();
        for banned in [
            "may trail",
            "already left behind",
            "Converge:",
            "- Close:",
            "before `update_goal`",
            "same response as the first tool call",
        ] {
            assert!(
                !section.contains(banned),
                "plan section must not schedule updates (`{banned}`):\n{section}"
            );
        }
    }

    /// Terminal reconciliation is freshness, never an instruction to turn all
    /// rows green. Both ordinary closeout and goal closeout state the same
    /// contract where the model reads it.
    #[test]
    fn plan_completion_gate_is_removed_but_plan_truth_remains() {
        let section = plan_section();
        assert!(
            !section.contains("- Close:") && !section.contains("before `update_goal`"),
            "the mandatory terminal Plan ceremony must be gone:\n{section}"
        );
        assert!(
            section.contains("Only observed outcomes justify `completed`")
                && section.contains("must not be reported as completed"),
            "plan truthfulness rules must remain:\n{section}"
        );
        let def = super::update_goal_tool_definition();
        assert!(
            !def.description.contains("update_plan"),
            "the goal tool must not mandate a terminal Plan refresh: {}",
            def.description
        );
        for needle in ["AS THE USER STATED IT", "false completion", "`blocked`"] {
            assert!(
                def.description.contains(needle),
                "completion semantics lost `{needle}`"
            );
        }
    }

    /// Two audit calls omitted `status` even though the schema required it;
    /// two more exceeded the 8-operation cap. Keep the field-level contract
    /// explicit, not only in the long tool description or `maxItems`.
    #[test]
    fn the_required_fields_state_their_contract_in_the_property() {
        let goal = super::update_goal_tool_definition();
        let status = goal.input_schema["properties"]["status"]["description"]
            .as_str()
            .expect("status description");
        assert!(status.contains("Required"), "{status}");
        assert!(status.contains("complete"), "{status}");
        let summary = goal.input_schema["properties"]["summary"]["description"]
            .as_str()
            .expect("summary description");
        assert!(summary.contains("Required"), "{summary}");
        assert!(summary.contains("Non-empty"), "{summary}");
        // The runtime uses the turn's user text as the objective and ignores
        // the model's copy; only a turn with no user text needs it. The schema
        // must not require a field the runtime discards.
        assert_eq!(
            super::commit_task_tool_definition().input_schema["required"],
            serde_json::json!(["acceptance"])
        );
        let scope_operations =
            super::declare_scope_tool_definition().input_schema["properties"]["operations"]
                ["description"]
                .as_str()
                .expect("scope operations description")
                .to_string();
        assert!(
            scope_operations.contains("count together toward one 40-item declaration"),
            "{scope_operations}"
        );
        let intent_def = super::declare_intent_tool_definition();
        let intent_operations = intent_def.input_schema["properties"]["operations"]["description"]
            .as_str()
            .expect("intent operations description");
        assert!(
            intent_operations.contains("At most 8 operations"),
            "{intent_operations}"
        );
    }

    /// Initial declarations use the same shape as `commit_task`: an array of
    /// requirements whose `kind` and `text` are required by the schema. Scope
    /// mutation stays available through `operations`.
    #[test]
    fn declare_scope_offers_a_strict_initial_requirements_shape() {
        let def = super::declare_scope_tool_definition();
        let schema = &def.input_schema;
        let requirements = &schema["properties"]["requirements"];
        assert_eq!(requirements["type"], "array", "{schema}");
        // The cap matches the set `commit_task` accepts; ten requirements are
        // one real user request, not two declarations.
        assert_eq!(requirements["maxItems"], 40, "{schema}");
        assert_eq!(
            schema["properties"]["operations"]["maxItems"], 40,
            "{schema}"
        );
        let item = &requirements["items"];
        let serialized = item.to_string();
        assert!(
            serialized.contains("\"required\":[\"kind\",\"text\""),
            "a requirement item requires kind and text: {serialized}"
        );
        assert!(
            serialized.contains("tests") && serialized.contains("target"),
            "the mechanical kinds and target contract are stated: {serialized}"
        );
        let any_of = schema["anyOf"]
            .as_array()
            .expect("at least one declaration form is required");
        assert!(
            any_of
                .iter()
                .any(|variant| variant["required"] == serde_json::json!(["requirements"])),
            "requirements alone are a complete declaration: {schema}"
        );
    }

    /// The operation discriminator carries its own required fields. A model
    /// that writes `{"op":"add"}` without `text` is refused by the shape, not
    /// only by a sentence in the description.
    #[test]
    fn declare_scope_operations_require_their_own_fields() {
        let def = super::declare_scope_tool_definition();
        let operations = &def.input_schema["properties"]["operations"];
        let variants = operations["items"]["allOf"][0]["oneOf"]
            .as_array()
            .expect("each operation kind has a variant");
        let required_for = |op: &str| -> Vec<String> {
            variants
                .iter()
                .find(|variant| variant["properties"]["op"]["const"] == serde_json::json!(op))
                .map(|variant| {
                    variant["required"]
                        .as_array()
                        .expect("required array")
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            required_for("add").is_empty(),
            "add is not an operation: new requirements use `requirements`"
        );
        assert!(required_for("amend").contains(&"requirement_id".to_string()));
        assert!(required_for("replace").contains(&"requirement_id".to_string()));
        assert!(required_for("replace").contains(&"kind".to_string()));
        assert!(required_for("replace").contains(&"text".to_string()));
        assert!(required_for("waive").contains(&"requirement_id".to_string()));
        assert!(required_for("restore").contains(&"requirement_id".to_string()));
    }

    /// The runtime owns mechanical accounting. The model-facing schema must
    /// not require the id/evidence/call-id echo that produced the repeated
    /// closeout rounds in the 20-sample A/B.
    #[test]
    fn update_goal_does_not_require_repeated_evidence_bookkeeping() {
        let def = super::update_goal_tool_definition();
        let items = &def.input_schema["properties"]["requirements"]["items"];
        assert_eq!(
            items["required"],
            serde_json::json!(["id", "status"]),
            "evidence is optional: the runtime records its own fact"
        );
        let evidence = items["properties"]["evidence"]["description"]
            .as_str()
            .expect("evidence description");
        assert!(evidence.contains("Optional"), "{evidence}");
        let check = items["properties"]["check_call_id"]["description"]
            .as_str()
            .expect("check_call_id description");
        assert!(
            check.contains("newest matching passing run"),
            "the runtime binds the latest run: {check}"
        );
        let requirements = def.input_schema["properties"]["requirements"]["description"]
            .as_str()
            .expect("requirements description");
        assert!(requirements.contains("Omit"), "{requirements}");
    }

    /// The conditional `target` contract is one fact. Repeating the same
    /// paragraph in both `kind` and `target` descriptions spends fixed context
    /// on every Goal request for no additional information.
    #[test]
    fn declare_scope_states_the_target_contract_once() {
        let def = super::declare_scope_tool_definition();
        let serialized = def.input_schema.to_string();
        assert_eq!(
            serialized
                .matches("need `target` (path, file or exact command)")
                .count(),
            1,
            "{serialized}"
        );
    }

    /// Kind selection happens before the model knows the final command. State
    /// the decision rule where the model chooses, and name the real B02
    /// mistake as the counter-example.
    #[test]
    fn the_kind_decision_is_stated_where_the_model_declares() {
        let serialized = super::declare_scope_tool_definition()
            .input_schema
            .to_string();
        assert!(serialized.contains("Kind: behavior"), "{serialized}");
        assert!(
            serialized.contains("cargo test and pnpm test"),
            "{serialized}"
        );
    }

    /// A descriptive two-command target is warned about at declaration time,
    /// not at settlement. The check is deliberately narrow: real shell
    /// operators and ordinary sentences are not re-interpreted.
    #[test]
    fn a_descriptive_two_command_target_gets_a_split_hint() {
        assert!(super::descriptive_multi_command_hint("cargo test and pnpm test").is_some());
        assert!(super::descriptive_multi_command_hint("cargo test && pnpm test").is_none());
        assert!(super::descriptive_multi_command_hint("echo rock and roll").is_none());
        assert!(super::descriptive_multi_command_hint("cargo test --lib").is_none());
    }

    /// GLM omitted the operation discriminator on the first `declare_scope`
    /// call in every real sample even though it was required. The schema now
    /// carries a complete example, so the model sees the whole operation
    /// object instead of inferring it from the property list. The required
    /// fields and the one-of source rule are unchanged; the runtime keeps
    /// enforcing them.
    #[test]
    fn declare_scope_shows_the_operation_shape_explicitly() {
        let def = super::declare_scope_tool_definition();
        let operations = &def.input_schema["properties"]["operations"];
        let examples = operations["examples"]
            .as_array()
            .expect("operations carries a complete example");
        assert!(!examples.is_empty(), "at least one example");
        for example in examples {
            for operation in example
                .as_array()
                .expect("an example is an operation array")
            {
                assert!(
                    operation.get("op").is_some(),
                    "the example must show the operation discriminator: {operation}"
                );
                assert!(
                    operation.get("kind").is_some(),
                    "the example must show the requirement kind: {operation}"
                );
                assert!(
                    operation.get("source_quote").is_some(),
                    "the example must show the source field: {operation}"
                );
            }
        }
        let variants = operations["items"]["allOf"][0]["oneOf"]
            .as_array()
            .expect("operation variants");
        assert!(
            variants.iter().any(|variant| {
                variant["required"]
                    .as_array()
                    .is_some_and(|required| required.iter().any(|value| value == "op"))
            }),
            "the discriminator stays required: {variants:?}"
        );
        assert!(
            operations["items"].get("oneOf").is_some(),
            "the source rule stays in the item schema"
        );
    }

    /// The plan is the agent's declared progress. The runtime records, persists
    /// and shows it; it does not observe whether the work is really at the
    /// declared step. The declaration framing lives in the prompt section the
    /// model reads; the tool contract states that the runtime advances nothing
    /// on its own. Neither text may present the plan as the live state of the
    /// work.
    #[test]
    fn the_plan_is_described_as_declared_progress() {
        let def = crate::update_plan::UpdatePlanTool;
        let description = leveler_tools::Tool::description(&def);
        let section = plan_section();
        assert!(
            section.contains("declared intent"),
            "plan section must frame the plan as a declaration:\n{section}"
        );
        assert!(
            description.contains("nothing else advances"),
            "the tool contract says the runtime advances nothing:\n{description}"
        );
        for text in [section, description] {
            assert!(
                !text.contains("state of the work"),
                "plan must not be framed as the live state of the work:\n{text}"
            );
        }
    }

    /// Order is the model's decision: the contract records the list it is sent
    /// and makes no later step conditional on an earlier one.
    #[test]
    fn the_plan_contract_imposes_no_order_rule() {
        let def = crate::update_plan::UpdatePlanTool;
        let description = leveler_tools::Tool::description(&def);
        for banned in [
            "intended order",
            "completed in order",
            "sequentially",
            "one at a time",
        ] {
            assert!(
                !description.contains(banned),
                "update_plan imposes an order rule (`{banned}`):\n{description}"
            );
        }
    }

    #[test]
    fn plan_sync_is_described_without_a_completion_mandate() {
        let section = plan_section();
        assert!(
            !section.contains("freshness requirement")
                && !section.contains("Close:")
                && !section.contains("before `update_goal`"),
            "the terminal Plan mandate must be gone:\n{section}"
        );
        assert!(
            section.contains("declared intent and status"),
            "the plan stays a declaration:\n{section}"
        );
    }
}

#[cfg(test)]
mod scope_fidelity_tests {
    /// ICG-6R: the completion contract must keep saying, in so many words,
    /// that an unsatisfiable objective is `blocked` — never reinterpreted into
    /// a weaker task and completed. A wording regression here re-opens the
    /// scope-substitution false-completion path.
    #[test]
    fn update_goal_contract_forbids_scope_substitution() {
        let def = super::update_goal_tool_definition();
        for needle in [
            "AS THE USER STATED IT",
            "Partial conflicts",
            "do NOT",
            "false completion",
            "revert edits",
        ] {
            assert!(
                def.description.contains(needle),
                "completion contract lost `{needle}`"
            );
        }
    }

    /// The completion gate is mechanical and command-shaped, not a named
    /// proof tool: the model chooses what verifies its objective, and the
    /// runtime only checks that the cited command ran and passed after the
    /// last change. No specific tool name is mandated, and no wording may
    /// pretend the harness itself knows the work is good.
    #[test]
    fn update_goal_does_not_mandate_a_named_proof_tool() {
        let def = super::update_goal_tool_definition();
        for banned in [
            "PROVEN",
            "since your last edit",
            "build/tests",
            "build and tests",
        ] {
            assert!(
                !def.description.contains(banned),
                "verification must stay evidence, not a named proof tool: `{banned}`"
            );
        }
        for needle in [
            "AS THE USER STATED IT",
            "false completion",
            "`blocked`",
            "against the current workspace state",
            "verification",
            "execution record",
        ] {
            assert!(
                def.description.contains(needle),
                "completion semantics lost `{needle}`"
            );
        }
    }

    /// With production semantics finalized, there is no Plan close-coaching
    /// seam left to ablate: the tool description never mandates a terminal
    /// Plan refresh and always keeps the completion contract.
    #[test]
    fn update_goal_never_mandates_a_terminal_plan_refresh() {
        let def = super::update_goal_tool_definition();
        for banned in [
            "first call update_plan",
            "You may call update_plan then update_goal",
            "unfinished steps stay pending",
            "PROVEN",
        ] {
            assert!(
                !def.description.contains(banned),
                "production must not carry `{banned}`: {}",
                def.description
            );
        }
        for needle in ["AS THE USER STATED IT", "false completion", "`blocked`"] {
            assert!(
                def.description.contains(needle),
                "completion contract lost `{needle}`"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verification object is the executable check a `named` requirement
    /// registers. The model gets one command contract; the legacy names stay
    /// parseable for declarations recorded before the merge.
    #[test]
    fn the_verification_schema_names_the_unified_command_tool() {
        let schema = requirement_verification_schema();
        assert_eq!(
            schema["properties"]["tool"]["enum"],
            serde_json::json!(["command"])
        );
        let text = schema["properties"]["arguments"]["description"]
            .as_str()
            .expect("arguments description");
        assert!(text.contains("command"), "{text}");
        assert_eq!(
            schema["properties"]["arguments"]["required"],
            serde_json::json!(["command"])
        );
    }

    #[test]
    fn a_command_verification_without_command_names_the_missing_field() {
        let error = parse_requirement_verification(
            &serde_json::json!({
                "tool": "command",
                "arguments": {"cwd": "."}
            }),
            "call-commit",
        )
        .expect_err("a check without a command line is not runnable");
        assert!(error.contains("command"), "{error}");
    }

    #[test]
    fn a_command_verification_records_only_its_identity() {
        let input = serde_json::json!({
            "tool": "command",
            "arguments": {"command": "./verify-release 'release 17'", "cwd": "backend"}
        });
        let check = parse_requirement_verification(&input, "call-commit").unwrap();
        assert_eq!(check.registered_by, "call-commit");
        let durable = serde_json::to_string(&check).unwrap();
        assert!(!durable.contains("verify-release"));
        assert!(!durable.contains("release 17"));
    }

    /// The refusal is the only feedback the model gets. It must name the
    /// missing field instead of asking for "valid program or cmd".
    #[test]
    fn a_run_command_verification_without_program_names_the_missing_field() {
        let error = parse_requirement_verification(
            &serde_json::json!({
                "tool": "run_command",
                "arguments": {"args": ["test", "./..."], "cwd": "."}
            }),
            "call-commit",
        )
        .expect_err("a command without program is not a runnable check");
        assert!(error.contains("run_command"), "{error}");
        assert!(error.contains("program"), "{error}");
    }

    #[test]
    fn a_shell_command_verification_without_cmd_names_the_missing_field() {
        let error = parse_requirement_verification(
            &serde_json::json!({
                "tool": "shell_command",
                "arguments": {"cwd": "."}
            }),
            "call-commit",
        )
        .expect_err("a shell check without cmd is not a runnable check");
        assert!(error.contains("shell_command"), "{error}");
        assert!(error.contains("cmd"), "{error}");
    }

    #[test]
    fn registered_acceptance_input_produces_only_a_durable_identity() {
        let input = serde_json::json!({
            "tool": "run_command",
            "arguments": {"program": "./verify-release", "args": ["release 17"], "cwd": "backend"}
        });
        let check = parse_requirement_verification(&input, "call-commit").unwrap();
        assert_eq!(check.registered_by, "call-commit");
        let durable = serde_json::to_string(&check).unwrap();
        assert!(!durable.contains("verify-release"));
        assert!(!durable.contains("release 17"));
        assert!(
            parse_requirement_verification(&serde_json::to_value(check).unwrap(), "model").is_err()
        );
        assert!(
            parse_requirement_verification(
                &serde_json::json!({
                    "tool": "shell_command",
                    "arguments": {"cmd": "test -f RELEASE", "program": "true"}
                }),
                "call-commit",
            )
            .is_err()
        );
    }

    /// A requirement kind is tied to `target` in prose only when one clause
    /// names the kind and the field together.
    fn schema_states_target_for(description: &str, kind: &str) -> bool {
        description
            .split([';', '.', '\n'])
            .any(|clause| clause.contains(&format!("`{kind}`")) && clause.contains("`target`"))
    }

    /// The model reads the schema; the runtime enforces it. Both requirement
    /// declarations must state the same conditional `target` contract, derived
    /// from the runtime's own `requires_target` truth. The first Goal
    /// submission in real sessions omitted `target` on `artifact` because the
    /// schema said only `content`/`command`/`tests` needed one.
    #[test]
    fn requirement_schemas_state_the_runtime_target_contract() {
        use leveler_lifecycle::RequirementKind;

        const ALL_KINDS: [&str; 11] = [
            "artifact",
            "artifact_absent",
            "command",
            "effect",
            "named",
            "content",
            "tests",
            "forbidden",
            "baseline",
            "preparation",
            "constraint",
        ];
        for (tool_name, items) in [
            (
                COMMIT_TASK_TOOL,
                commit_task_tool_definition().input_schema["properties"]["requirements"]["items"]
                    .clone(),
            ),
            (
                DECLARE_SCOPE_TOOL,
                declare_scope_tool_definition().input_schema["properties"]["requirements"]["items"]
                    .clone(),
            ),
        ] {
            let declared: Vec<&str> = items["properties"]["kind"]["enum"]
                .as_array()
                .expect("kind enum")
                .iter()
                .map(|value| value.as_str().expect("kind name"))
                .collect();
            assert_eq!(
                declared, ALL_KINDS,
                "{tool_name} must expose every requirement kind"
            );
            let kind_description = items["properties"]["kind"]["description"]
                .as_str()
                .expect("kind description");
            let target_description = items["properties"]["target"]["description"]
                .as_str()
                .expect("target description");
            for name in ALL_KINDS {
                let requires_target = RequirementKind::parse(name)
                    .expect("a schema kind parses")
                    .requires_target();
                let stated = schema_states_target_for(kind_description, name)
                    || schema_states_target_for(target_description, name);
                assert_eq!(
                    stated, requires_target,
                    "{tool_name}: the schema must state the target contract for `{name}` \
                     (requires_target={requires_target}). kind: {kind_description}\n\
                     target: {target_description}"
                );
            }
            // The scope-mutation form points at the same contract rather than
            // repeating it. The model reads both halves of one tool schema.
            let operations =
                declare_scope_tool_definition().input_schema["properties"]["operations"]["items"]
                    .clone();
            let operations_kind = operations["properties"]["kind"]["description"]
                .as_str()
                .expect("operations kind description");
            assert!(
                operations_kind.contains("Same kinds and target contract as `requirements`"),
                "the operations kind points at the one target contract: {operations_kind}"
            );
        }
    }

    /// Every declaration entry that needs provenance advertises both forms:
    /// a verbatim quote, or a line span the runtime cuts itself. The runtime
    /// enforces exactly one; the schema must not imply that copying is the
    /// only accepted form, because that is what made punctuation width decide
    /// whether a real requirement could be recorded.
    ///
    /// The source key is in `required` and nullable. The observed first calls
    /// followed the required list (`kind`/`text` present) while omitting the
    /// item-level `oneOf` source entirely; the nullable type keeps a span-only
    /// declaration schema-valid without asking the model to reproduce text.
    #[test]
    fn source_references_offer_quote_or_span_in_every_declaration_schema() {
        for (tool_name, entry) in [
            (
                COMMIT_TASK_TOOL,
                commit_task_tool_definition().input_schema["properties"]["requirements"]["items"]
                    .clone(),
            ),
            (
                DECLARE_SCOPE_TOOL,
                declare_scope_tool_definition().input_schema["properties"]["operations"]["items"]
                    .clone(),
            ),
            (
                DECLARE_INTENT_TOOL,
                declare_intent_tool_definition().input_schema.clone(),
            ),
        ] {
            let span = &entry["properties"]["source_span"];
            assert_eq!(
                span["type"], "object",
                "{tool_name} must advertise `source_span`"
            );
            for field in ["start_line", "end_line"] {
                assert_eq!(
                    span["properties"][field]["type"], "integer",
                    "{tool_name}.source_span.{field} must be an integer"
                );
                assert_eq!(
                    span["properties"][field]["minimum"], 1,
                    "{tool_name}.source_span.{field} is 1-based"
                );
            }
            assert_eq!(
                span["required"],
                serde_json::json!(["start_line", "end_line"]),
                "{tool_name}: a span needs both ends"
            );
            let quote_description = entry["properties"]["source_quote"]["description"]
                .as_str()
                .expect("quote description");
            let span_description = span["description"].as_str().expect("span description");
            assert!(
                quote_description.contains("source_span") && span_description.contains("not both"),
                "{tool_name} must advertise both source forms and state the exactly-one rule: \
                 quote={quote_description} span={span_description}"
            );
            assert!(
                span_description.contains("host-pinned"),
                "{tool_name}: a rendered objective pin is not part of the user's message, and the \
                 model counts lines from what it sees: {span_description}"
            );
            let required = entry["required"]
                .as_array()
                .expect("required list")
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>();
            assert!(
                required.contains(&"source_quote"),
                "{tool_name}: providers that honor `required` but not `oneOf` only see the \
                 required list. A DeepSeek first declaration omitted the source from every \
                 requirement while the item-level `oneOf` already required it. The key must be \
                 present so the provider can see the obligation: {required:?}"
            );
            assert_eq!(
                entry["properties"]["source_quote"]["type"],
                serde_json::json!(["string", "null"]),
                "{tool_name}: requiring the key must not require copying; `null` is the \
                 schema-valid marker for a span-only declaration"
            );
            let exactly_one = entry["oneOf"]
                .as_array()
                .unwrap_or_else(|| panic!("{tool_name} must express the exactly-one dependency"));
            let required_sets = exactly_one
                .iter()
                .map(|branch| {
                    branch["required"]
                        .as_array()
                        .expect("each branch names a required field")
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                required_sets,
                vec![vec!["source_quote"], vec!["source_span"]],
                "{tool_name}: exactly one source form must be expressed in the schema, \
                 otherwise the model can omit both and pay a full retry"
            );
            assert_eq!(
                exactly_one[0]["properties"]["source_quote"]["type"], "string",
                "{tool_name}: a null `source_quote` must fail the quote branch, so a \
                 span-only declaration matches exactly one branch"
            );
        }
    }

    /// The Chat delegation surface is a fixed cost on every ordinary turn.
    /// Keep it small and make the number visible to the performance record.
    ///
    /// The budget includes the structured `requirements` declaration: the
    /// alternative is a second `declare_scope` round after the commit, which
    /// costs one full model request (thousands of cached tokens and a round
    /// trip) instead of ~300 definition tokens.
    ///
    /// It also includes the `source_span` alternative to a verbatim quote.
    /// That alternative prevents a refused first declaration when the model
    /// copies punctuation in a different width or normalization; the retry is
    /// another full model request, while the field itself is a bounded fixed
    /// cost. The ceiling leaves room for that one declared field, not for a
    /// second schema-sized surface.
    ///
    /// The source key is also a nullable `required` member: providers that
    /// follow only a required list used to omit the source entirely, and the
    /// marker plus its oneOf type restriction costs ~25 tokens. The ceiling
    /// grew by that bounded amount; it still rejects a new field-sized
    /// addition (the next smallest surface is hundreds of tokens).
    ///
    /// The C1/C2 fields are the next bounded addition: one `cwd` property
    /// (part of a command's execution identity, so a subdirectory run is
    /// matchable instead of forcing a 29s rerun) and one kind-decision
    /// sentence (so effect/tests is chosen before the work, not repaired at
    /// settlement). Together they cost ~80 tokens once per turn and remove
    /// whole refused requests; the ceiling moves by less than one field.
    #[test]
    fn commit_task_surface_stays_small() {
        let tool = commit_task_tool_definition();
        let tokens = leveler_model::estimate_text(&tool.description)
            + leveler_model::estimate_text(&tool.input_schema.to_string());
        let guidance = leveler_model::estimate_text(TASK_COMMIT_GUIDANCE);
        println!("commit_task schema tokens: {tokens}; guidance tokens: {guidance}");
        assert!(tokens < 1300, "commit_task surface grew to {tokens} tokens");
        assert!(guidance < 300, "task guidance grew to {guidance} tokens");
    }

    /// The acceptance list stays a bounded payload; scale is handled by
    /// grouping related deliverables under one check, never by letting the
    /// declaration grow with a possibly inflated extraction set.
    #[test]
    fn commit_task_acceptance_capacity_stays_bounded_and_grouping_is_required() {
        let tool = commit_task_tool_definition();
        let acceptance = &tool.input_schema["properties"]["acceptance"];
        assert_eq!(acceptance["maxItems"], 20);
        assert!(
            acceptance["description"].as_str().is_some_and(
                |text| text.contains("one check may name several related deliverables")
            ),
            "the schema must state the grouping contract: {acceptance}"
        );
    }

    /// The completion account has the same dynamic cap as the commit
    /// declaration. A fixed `maxItems` in the schema would reject a legitimate
    /// long task before `parse_accounting` could apply the real bound.
    #[test]
    fn update_goal_accounting_has_no_fixed_schema_cap() {
        let tool = update_goal_tool_definition();
        let requirements = &tool.input_schema["properties"]["requirements"];
        assert!(
            requirements.get("maxItems").is_none(),
            "the accounting cap is the extracted requirement set, not a schema constant"
        );
    }

    /// Binding a goal is a contract about owed outcomes, not a step count.
    /// Chat already has the tool surface. A question, a status check and an
    /// explanation stay excluded by name, and no counting rule may appear as
    /// the trigger.
    #[test]
    fn the_task_upgrade_needs_evidence_and_never_counts_words() {
        let def = commit_task_tool_definition();
        let rule = format!("{} {}", def.description, TASK_COMMIT_GUIDANCE);
        for required in [
            "does not unlock",
            "durable goal",
            "owed outcomes",
            "question",
            "status or verification check",
            "explanation",
            "because a plan exists",
            "if unsure, do not",
            "later in the same turn",
            "already exists",
            "not a current obligation",
            "exact line",
            "because it failed",
            "smallest set",
        ] {
            assert!(
                rule.contains(required),
                "the commitment contract must state {required:?}: {rule}"
            );
        }
        for forbidden in [
            "before the first edit",
            "several distinct deliverables",
            "several steps",
            "two or more",
            "at least three",
            "characters",
            "tokens",
            "tool calls",
            "number of",
        ] {
            assert!(
                !rule.to_lowercase().contains(forbidden),
                "the commitment contract must not use a mechanical trigger ({forbidden:?}): {rule}"
            );
        }
    }

    #[test]
    fn worker_scope_advertises_directory_grants() {
        // Ergonomics (MA-WA1): at decision time Main often knows the module,
        // not every file. Directory scope has always been enforced (allowlist
        // + overlap both use directory-prefix semantics) — the schema must say
        // so, or the model believes it needs perfect file knowledge to spawn.
        let def = spawn_agent_tool_definition();
        let files_desc = def.input_schema["properties"]["files"]["description"]
            .as_str()
            .unwrap();
        assert!(
            files_desc.contains("Legacy") && files_desc.contains("claim"),
            "files must read as the legacy path, pointing at claim_write_scope: {files_desc}"
        );
        // Late-bound ownership: the claim tool advertises directory grants.
        let claim = claim_write_scope_tool_definition();
        let claim_desc = claim.input_schema["properties"]["paths"]["description"]
            .as_str()
            .unwrap();
        assert!(
            claim_desc.contains("director"),
            "claim paths must advertise directory grants: {claim_desc}"
        );
    }

    /// V2 four-point background contract, tool-description + parameter points:
    /// the advertised default is background, the call returns immediately with
    /// the child's id, settlement is promised, and the foreground escape is
    /// scoped to "next action depends on it". Runtime point is
    /// `resolve_run_in_background`; prompt point is the steer hint (tested in
    /// sub_agent.rs).
    #[test]
    fn spawn_agent_advertises_the_background_first_contract() {
        let def = spawn_agent_tool_definition();
        let d = def.description.to_ascii_lowercase();
        assert!(d.contains("defaults to true"), "{}", def.description);
        assert!(
            d.contains("returns the child's id immediately") || d.contains("returns immediately"),
            "{}",
            def.description
        );
        assert!(d.contains("settle"), "{}", def.description);
        assert!(
            d.contains("claim_write_scope") || (d.contains("claim") && d.contains("write")),
            "the late-bound claim protocol must be model-visible: {}",
            def.description
        );
        assert!(
            !d.contains("keep the work yourself"),
            "delegation choice is not a tool instruction: {}",
            def.description
        );
        assert!(
            !d.contains("when the user asks for parallel/multi-agent work"),
            "{}",
            def.description
        );
        assert!(!d.contains("always spawn"), "{}", def.description);

        let param = def.input_schema["properties"]["run_in_background"]["description"]
            .as_str()
            .unwrap()
            .to_ascii_lowercase();
        assert!(param.contains("defaults to true"), "{param}");
        assert!(param.contains("waits for the child's result"), "{param}");
        assert!(!param.contains("next action depends"), "{param}");
    }

    /// The child's short task title is spawn-time identity, separate from the
    /// full `task` instructions. The schema has to require it and say how it
    /// differs, or the UI has only the instructions to show.
    #[test]
    fn spawn_agent_requires_a_separate_short_task_title() {
        let def = spawn_agent_tool_definition();
        assert_eq!(
            def.input_schema["required"],
            serde_json::json!(["task", "title"]),
            "title is part of the spawn contract"
        );
        let title = def.input_schema["properties"]["title"]["description"]
            .as_str()
            .unwrap();
        assert!(
            title.to_ascii_lowercase().contains("not a copy of `task`"),
            "{title}"
        );
        assert!(title.contains("3–8 words"), "{title}");
        assert!(
            def.description.contains("short display name"),
            "{}",
            def.description
        );
    }

    #[test]
    fn run_in_background_default_is_runtime_resolved_not_model_remembered() {
        assert!(resolve_run_in_background(&serde_json::json!({"task": "x"})));
        assert!(resolve_run_in_background(
            &serde_json::json!({"task": "x", "run_in_background": true})
        ));
        assert!(!resolve_run_in_background(
            &serde_json::json!({"task": "x", "run_in_background": false})
        ));
        // Malformed value degrades to the advertised default, never to a
        // silent foreground surprise.
        assert!(resolve_run_in_background(
            &serde_json::json!({"task": "x", "run_in_background": "yes"})
        ));
    }

    #[test]
    fn legacy_action_only_requests_network() {
        let (_, _, g) = parse_permission_request(&serde_json::json!({"action": "curl"}));
        assert_eq!(
            g,
            TurnPermissionGrants {
                network: true,
                repository_git: false,
                unrestricted_fs: false
            }
        );
    }

    #[test]
    fn full_access_shorthand_sets_both() {
        let (_, _, g) =
            parse_permission_request(&serde_json::json!({"action": "x", "full_access": true}));
        assert!(g.network && g.unrestricted_fs);
    }

    #[test]
    fn filesystem_unrestricted_without_network() {
        let (_, _, g) = parse_permission_request(&serde_json::json!({
            "action": "write outside",
            "network": false,
            "filesystem": "unrestricted"
        }));
        assert!(!g.network && g.unrestricted_fs);
    }

    #[test]
    fn repository_git_permission_is_narrower_than_unrestricted_filesystem() {
        let (_, _, g) = parse_permission_request(&serde_json::json!({
            "action": "git commit",
            "filesystem": "git"
        }));
        assert!(!g.network);
        assert!(g.repository_git);
        assert!(!g.unrestricted_fs);

        let unrestricted = TurnPermissionGrants {
            network: false,
            repository_git: false,
            unrestricted_fs: true,
        };
        assert!(unrestricted.covers(g));
    }

    #[test]
    fn repository_git_grant_keeps_workspace_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let ws = leveler_execution::Workspace::new(dir.path()).unwrap();
        let ctx =
            leveler_tools::ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let elevated = apply_turn_grants(
            ctx,
            TurnPermissionGrants {
                network: false,
                repository_git: true,
                unrestricted_fs: false,
            },
        );
        assert_eq!(
            elevated.write_scope(),
            leveler_execution::WriteScope::WorkspaceWithGit {
                root: dir.path().canonicalize().unwrap()
            }
        );
    }

    #[test]
    fn apply_turn_grants_sets_network_and_fs_flags() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-grant-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx =
            leveler_tools::ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted)
                .with_sandbox(true);
        assert!(ctx.policy.network_denied());
        assert!(!ctx.policy.unrestricted_fs());
        let elevated = apply_turn_grants(
            ctx,
            TurnPermissionGrants {
                network: true,
                repository_git: false,
                unrestricted_fs: true,
            },
        );
        assert!(!elevated.policy.network_denied());
        assert!(elevated.policy.unrestricted_fs());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn human_denial_message_is_not_a_bare_false() {
        let msg = permission_denied_by_user_message();
        assert!(msg.contains("explicitly denied"));
        assert!(msg.contains("request_user_input"));
        assert!(!msg.contains("用户未批准"));
        let unattended = permission_denied_unattended_message();
        assert!(!unattended.contains("explicitly denied"));
        assert!(unattended.contains("no human"));
    }

    #[test]
    fn request_permissions_schema_advertises_filesystem_fields() {
        let tool = request_permissions_tool_definition();
        let props = tool.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("network"));
        assert!(props.contains_key("filesystem"));
        assert!(props.contains_key("full_access"));
    }

    #[test]
    fn update_goal_exposes_optional_structured_next_step() {
        let tool = update_goal_tool_definition();
        let properties = tool.input_schema["properties"].as_object().unwrap();
        assert!(properties.contains_key("next_step"));
        assert!(
            !properties.contains_key("override_incomplete_todos"),
            "the plan is not a completion gate, so there is nothing to override"
        );
        let required = tool.input_schema["required"].as_array().unwrap();
        assert!(
            !required.iter().any(|field| field == "next_step"),
            "next_step must be omitted when there is no genuine follow-up"
        );
    }

    #[test]
    fn request_user_input_advertises_multi_question_shape() {
        let tool = request_user_input_tool_definition();
        let questions = &tool.input_schema["properties"]["questions"];
        assert_eq!(questions["type"], "array");
        let item = &questions["items"];
        for field in [
            "header",
            "question",
            "kind",
            "options",
            "allow_other",
            "min_choices",
            "max_choices",
        ] {
            assert!(
                item["properties"].get(field).is_some(),
                "the question schema must carry `{field}`: {item}"
            );
        }
        let kinds = item["properties"]["kind"]["enum"].as_array().unwrap();
        assert_eq!(
            kinds.iter().filter_map(|k| k.as_str()).collect::<Vec<_>>(),
            vec!["single", "multi", "text"]
        );
        // Neither form may be forced on the model: a single-question call
        // omits `questions`, and a multi-question call may omit the headline.
        assert!(
            !tool.input_schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "questions" || f == "question"),
            "both shapes must stay optional: {}",
            tool.input_schema
        );
    }

    #[test]
    fn request_user_input_is_primary_with_ask_user_alias() {
        assert!(is_user_input_tool(REQUEST_USER_INPUT_TOOL));
        assert!(is_user_input_tool(ASK_USER_TOOL));
        assert!(!is_user_input_tool("request_permissions"));

        let primary = request_user_input_tool_definition();
        assert_eq!(primary.name, "request_user_input");
        assert!(
            !primary.description.contains("ask_user"),
            "the legacy name is accepted by the parser and is not advertised"
        );
        assert!(primary.input_schema["properties"].get("question").is_some());
        assert!(
            primary.description.contains("mutually exclusive")
                || primary.description.contains("2–4")
                || primary.description.contains("2-4"),
            "tool description must state the choice shape: {}",
            primary.description
        );
        assert!(
            primary.description.contains("does not pause"),
            "prose must not be described as a wait: {}",
            primary.description
        );
    }

    /// The prompt is the user's only view of what they are approving, and it
    /// is read at the moment a security decision is made. It used to be three
    /// machine fields glued with colons and nested parentheses:
    /// "命令请求网络:curl -sS …(原因:用户要求确认…)" — and the client wraps it
    /// in parentheses of its own.
    #[test]
    fn an_escalation_prompt_reads_as_a_sentence() {
        let grants = TurnPermissionGrants {
            network: true,
            repository_git: false,
            unrestricted_fs: false,
        };
        let text = permission_request_description(
            "curl -sS https://registry.npmjs.org/-/ping",
            "确认能否连到 npm registry",
            grants,
            GrantScope::SingleCall,
        );
        assert!(!text.contains('('), "no machine parentheses: {text}");
        assert!(
            !text.contains("网络:") && !text.contains("原因:"),
            "no colon-glued fields: {text}"
        );
        assert!(text.contains("网络"), "{text}");
        assert!(text.contains("curl -sS"), "{text}");
        assert!(text.contains("确认能否连到 npm registry"), "{text}");
    }

    /// The prompt is the user's only view of what they are approving. A
    /// one-call escalation must not be described as lasting the whole turn.
    #[test]
    fn a_single_call_escalation_prompt_does_not_claim_the_turn() {
        let grants = TurnPermissionGrants {
            network: false,
            repository_git: false,
            unrestricted_fs: true,
        };
        let turn = permission_request_description("git pull", "", grants, GrantScope::Turn);
        assert!(turn.contains("本轮"), "{turn}");

        // A command's escalation lasts as long as the option the user picks
        // ("仅允许本次" / "本轮对话内允许"); the description claims neither.
        let once = permission_request_description("git pull", "", grants, GrantScope::SingleCall);
        assert!(!once.contains("本轮"), "{once}");
        assert!(!once.contains("仅此一次"), "{once}");
        assert!(once.contains("写不受工作区沙箱限制"), "{once}");
    }

    #[test]
    fn escalation_is_absent_when_the_call_carries_no_escalate_field() {
        assert!(parse_escalation(&serde_json::json!({"cmd": "git pull"})).is_none());
    }

    #[test]
    fn escalation_parses_the_same_axes_as_request_permissions() {
        let (reason, grants) = parse_escalation(&serde_json::json!({
            "cmd": "git pull --rebase",
            "escalate": { "reason": "remote git needs the network and .git writes", "full_access": true }
        }))
        .expect("escalate must parse");
        assert!(reason.contains("remote git"));
        assert!(grants.network && grants.unrestricted_fs);

        let (_, fs_only) = parse_escalation(&serde_json::json!({
            "escalate": { "reason": "write outside the workspace", "filesystem": "unrestricted" }
        }))
        .unwrap();
        assert!(fs_only.unrestricted_fs && !fs_only.network);
    }

    /// Unlike `request_permissions`, a bare `escalate` must NOT silently mean
    /// network: the model has to name the axis its command was denied on.
    #[test]
    fn an_escalation_naming_no_axis_is_empty_not_a_network_grant() {
        let (_, grants) = parse_escalation(&serde_json::json!({
            "escalate": { "reason": "please" }
        }))
        .unwrap();
        assert!(grants.is_empty(), "a bare escalate must not grant network");
    }

    #[test]
    fn escalation_is_advertised_on_command_tools_only() {
        let mut tools = vec![
            ToolDefinition {
                name: "shell_command".to_string(),
                description: String::new(),
                input_schema: serde_json::json!({"type":"object","properties":{"cmd":{"type":"string"}}}),
            },
            ToolDefinition {
                name: "run_command".to_string(),
                description: String::new(),
                input_schema: serde_json::json!({"type":"object","properties":{"program":{"type":"string"}}}),
            },
            ToolDefinition {
                name: "read_file".to_string(),
                description: String::new(),
                input_schema: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
            },
        ];
        advertise_escalation(&mut tools);

        for tool in tools.iter().filter(|t| t.name != "read_file") {
            let escalate = tool.input_schema["properties"]
                .get("escalate")
                .unwrap_or_else(|| panic!("{} must advertise escalate", tool.name));
            let props = escalate["properties"].as_object().unwrap();
            for axis in ["reason", "network", "filesystem", "full_access"] {
                assert!(props.contains_key(axis), "{} missing {axis}", tool.name);
            }
            assert_eq!(escalate["required"], serde_json::json!(["reason"]));
        }
        assert!(
            tools[2].input_schema["properties"]
                .get("escalate")
                .is_none(),
            "a read-only tool has nothing to escalate"
        );
        assert!(
            tools[0].input_schema["properties"].get("cmd").is_some(),
            "augmenting the schema must not drop the tool's own fields"
        );
    }
}

#[cfg(test)]
mod effect_target_tests {
    use super::*;

    /// Injected tools bypass the registry's schema compilation, so a malformed
    /// keyword reaches the provider. DeepSeek rejected a real turn with
    /// `parameters/oneOf/2/properties/required: invalid JSON Schema` when a
    /// `required` array was nested inside `properties`. Compile every
    /// advertised schema here before it can reach a wire.
    #[test]
    fn every_injected_schema_compiles_as_json_schema() {
        for def in [
            request_user_input_tool_definition(),
            update_goal_tool_definition(),
            get_goal_scope_tool_definition(),
            declare_scope_tool_definition(),
            declare_intent_tool_definition(),
            commit_task_tool_definition(),
            spawn_agent_tool_definition(),
            review_investigation_tool_definition(),
            claim_write_scope_tool_definition(),
            report_finding_tool_definition(),
            adjudicate_finding_tool_definition(),
            report_review_tool_definition(),
            report_investigation_tool_definition(),
            request_permissions_tool_definition(),
            // Also injected outside the registry; the real provider rejection
            // in D11 was this definition, not the static tool registry.
            crate::capability::control_definition(),
        ] {
            jsonschema::validator_for(&def.input_schema)
                .unwrap_or_else(|error| panic!("{}: {error}\n{}", def.name, def.input_schema));
        }
        // Every static tool schema reaches the same wire. Compile those too:
        // the command and edit contracts replaced two older shapes, and a
        // provider rejects a malformed schema for the whole request.
        for definition in leveler_tools::default_registry().definitions() {
            jsonschema::validator_for(&definition.input_schema).unwrap_or_else(|error| {
                panic!("{}: {error}\n{}", definition.name, definition.input_schema)
            });
        }
        // The guard itself must reject the exact mistake a provider caught:
        // a `required` array nested under `properties` is not a schema.
        let broken = serde_json::json!({
            "type": "object",
            "properties": {"action": {"const": "enable"}, "required": ["id"]}
        });
        assert!(
            jsonschema::validator_for(&broken).is_err(),
            "the schema compiler must reject a non-schema property value"
        );
    }

    /// A file the user asked to produce is not a one-time action. The gate can
    /// only prove an `effect` from a recorded execution, so accepting this
    /// declaration would dead-end at completion — long after the model could
    /// have chosen `artifact`/`content`.
    #[test]
    fn a_regular_file_is_refused_at_declaration_time() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("report.md"), "note").unwrap();
        let refusal =
            unprovable_effect_target("report.md", dir.path()).expect("a plain file is refused");
        assert!(refusal.contains("not an executable action"), "{refusal}");
        assert!(refusal.contains("artifact"), "{refusal}");
        assert!(refusal.contains("sh report.md"), "{refusal}");
    }

    #[test]
    fn a_directory_is_refused_at_declaration_time() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("output")).unwrap();
        let refusal =
            unprovable_effect_target("output", dir.path()).expect("a directory is refused");
        assert!(refusal.contains("a directory"), "{refusal}");
    }

    /// An executable script is a legal effect target, and a command line with
    /// arguments is not inspected: `sh record-once.sh` runs a real action.
    #[test]
    #[cfg(unix)]
    fn an_executable_or_a_command_line_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("record-once.sh");
        std::fs::write(&script, "echo done\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(unprovable_effect_target("record-once.sh", dir.path()), None);
        assert_eq!(
            unprovable_effect_target("sh record-once.sh", dir.path()),
            None
        );
        // A target that does not exist cannot be proven unprovable.
        assert_eq!(unprovable_effect_target("missing.md", dir.path()), None);
    }

    /// Every model-visible control tool is a host action, never a command.
    /// Omitting one lets that declaration through to a completion dead end.
    #[test]
    fn every_injected_control_tool_is_recognized() {
        for name in [
            "spawn_agent",
            "claim_write_scope",
            "report_finding",
            "adjudicate_finding",
            "report_review",
            "report_investigation",
            "request_permissions",
            "capability",
            "update_plan",
        ] {
            assert_eq!(
                control_tool_effect_target(&format!("{name} {{}}")),
                Some(name),
                "{name} is a control tool"
            );
        }
    }
}

#[cfg(test)]
mod receipt_tests {
    /// The no-warning receipt is unchanged: an ordinary completion keeps one
    /// short line, and every existing UI contract that reads it stays valid.
    #[test]
    fn an_unqualified_completion_keeps_its_one_line_receipt() {
        assert_eq!(
            super::completion_receipt("Goal completed", &[]),
            "Goal completed."
        );
        assert_eq!(
            super::completion_receipt("Goal blocked", &[]),
            "Goal blocked."
        );
    }

    /// A boundary the runtime computed reaches the model that writes the
    /// answer, in the same words the user sees.
    #[test]
    fn a_boundary_is_stated_on_the_acceptance() {
        let warnings = vec![
            "requirement `R2` [tests] `the suite must pass` is accounted done, but no passing \
             run of the declared test command was recorded after the last change"
                .to_string(),
        ];
        let receipt = super::completion_receipt("Goal completed", &warnings);
        assert!(receipt.starts_with("Goal completed."), "{receipt}");
        assert!(receipt.contains("R2"), "{receipt}");
        assert!(receipt.contains("not on evidence"), "{receipt}");
        assert!(
            receipt.contains("must not present these as verified"),
            "{receipt}"
        );
        // Bounded: a long completion cannot turn its receipt into a wall.
        let many: Vec<String> = (0..9).map(|i| format!("boundary {i}")).collect();
        let receipt = super::completion_receipt("Goal completed", &many);
        assert!(receipt.contains("…and 3 more"), "{receipt}");
        assert!(!receipt.contains("boundary 6"), "{receipt}");
    }
}

#[cfg(test)]
mod unavailable_tool_tests {
    use super::*;

    fn facts() -> ToolSurfaceFacts {
        ToolSurfaceFacts {
            goal_mode: false,
            depth: 0,
            has_task_store: true,
            read_only: false,
            host_input: true,
            review_seat: false,
            capability: None,
            capability_available: true,
            capability_permitted: true,
            capability_exposed: true,
        }
    }

    /// The production accident: a Chat turn after the Goal settled called
    /// `update_goal`, and the generic refusal sent the model to
    /// `capability(enable)`. A lifecycle tool never belongs to a pack.
    #[test]
    fn a_lifecycle_tool_never_sends_the_model_to_a_capability_pack() {
        let message = unavailable_tool_message(UPDATE_GOAL_TOOL, &facts());
        assert!(message.contains("no active Goal"), "{message}");
        assert!(!message.contains("Discover and enable"), "{message}");
        assert!(!message.contains("capability(action"), "{message}");
        assert!(message.contains("Answer the user"), "{message}");
        assert!(
            message.contains("do not mention this internal tool"),
            "{message}"
        );

        let mut goal = facts();
        goal.goal_mode = true;
        let message = unavailable_tool_message("commit_task", &goal);
        assert!(message.contains("already active"), "{message}");
        assert!(!message.contains("Discover and enable"), "{message}");
        assert!(!message.contains("capability(action"), "{message}");

        let mut sub = facts();
        sub.goal_mode = true;
        sub.depth = 1;
        let message = unavailable_tool_message(UPDATE_GOAL_TOOL, &sub);
        assert!(message.contains("sub-agent"), "{message}");
        assert!(!message.contains("capability"), "{message}");

        // The realistic child state has no Goal mode of its own: the reason
        // must still be the delegation boundary, not "the previous Goal has
        // ended" (a false statement about the parent's work).
        let mut child = facts();
        child.depth = 1;
        let message = unavailable_tool_message(UPDATE_GOAL_TOOL, &child);
        assert!(message.contains("sub-agent"), "{message}");
        assert!(!message.contains("previous Goal has ended"), "{message}");
        let message = unavailable_tool_message("commit_task", &child);
        assert!(message.contains("sub-agent"), "{message}");
    }

    /// A tool that really is capability-gated keeps the actionable enable path.
    #[test]
    fn a_capability_tool_names_the_pack_and_the_enable_action() {
        let mut f = facts();
        f.capability = Some(crate::capability::CapabilityId::MultiAgent);
        f.capability_exposed = false;
        let message = unavailable_tool_message("spawn_agent", &f);
        assert!(message.contains("multi_agent"), "{message}");
        assert!(
            message.contains("capability(action=\"enable\""),
            "{message}"
        );

        // The enable landed after this request was composed: the capability
        // is exposed now, but this round's surface cannot carry the tool.
        f.capability_exposed = true;
        let message = unavailable_tool_message("spawn_agent", &f);
        assert!(message.contains("following request"), "{message}");
        assert!(!message.contains("capability(action"), "{message}");
    }

    /// Permission and availability are host boundaries: enabling cannot help,
    /// so the message must not suggest it.
    #[test]
    fn an_unavailable_or_impermitted_pack_never_suggests_enabling() {
        let mut f = facts();
        f.capability = Some(crate::capability::CapabilityId::Browser);
        f.capability_exposed = false;
        f.capability_permitted = false;
        let message = unavailable_tool_message("browser_open", &f);
        assert!(message.contains("not permitted"), "{message}");
        assert!(!message.contains("enable"), "{message}");

        f.capability_permitted = true;
        f.capability_available = false;
        let message = unavailable_tool_message("browser_open", &f);
        assert!(message.contains("not available"), "{message}");
        assert!(!message.contains("enable"), "{message}");
    }

    /// An unknown tool is unknown; it is not a capability the model can make up.
    #[test]
    fn an_unknown_tool_is_not_given_capability_guidance() {
        let message = unavailable_tool_message("not_a_tool", &facts());
        assert!(message.contains("not available"), "{message}");
        assert!(!message.contains("capability"), "{message}");
    }

    /// A read-only review seat and a host without an input channel are separate
    /// causes with separate truths.
    #[test]
    fn host_input_causes_are_distinct() {
        let mut f = facts();
        f.review_seat = true;
        let message = unavailable_tool_message("request_user_input", &f);
        assert!(message.contains("review seat"), "{message}");

        f.review_seat = false;
        f.host_input = false;
        let message = unavailable_tool_message("request_user_input", &f);
        assert!(message.contains("no host-input"), "{message}");
    }
}
