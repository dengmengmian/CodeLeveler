//! Harness-independent tool presentation vocabulary for the TUI.
//!
//! Every built-in tool name maps to a kind, bilingual presentation labels, and
//! a read-only default. Presentation is display-only; the model still sees the
//! real tool name.

use crate::i18n::Locale;

/// How loudly a tool call should appear in the Conversation activity stream.
///
/// Conversation is a product surface, not a raw tool trace: hide internal
/// exploration noise, keep short normal progress, and emphasize writes/runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityVisibility {
    /// Do not enter Conversation while it succeeds: file scans, path
    /// enumeration, existence probes, and runtime task scheduling (waiting on
    /// or polling a background task). A failure is always shown.
    Silent,
    /// Compact per-call progress unit (reads/searches) — one three-line unit each.
    Normal,
    /// Always show: edits, shell runs, plans, user prompts.
    /// (Goal bookkeeping is Silent — not a product activity line.)
    Important,
}

/// Semantic tool kind used for presentation grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Write,
    ListDir,
    Search,
    Lsp,
    Execute,
    Plan,
    WebSearch,
    Skill,
    Checkpoint,
    Media,
    Goal,
    AskUser,
    Other,
}

/// One taxonomy entry.
#[derive(Debug, Clone, Copy)]
pub struct ToolTaxonomyEntry {
    pub name: &'static str,
    pub kind: ToolKind,
    pub presentation_en: &'static str,
    pub presentation_zh: &'static str,
    pub read_only_default: bool,
    pub visibility: ActivityVisibility,
}

/// Built-in + virtual agent tools known to the TUI.
///
/// Completeness against `leveler_tools::default_registry()` is asserted in tests.
pub static BUILTIN_TAXONOMY: &[ToolTaxonomyEntry] = &[
    ToolTaxonomyEntry {
        name: "read",
        kind: ToolKind::Read,
        presentation_en: "Read file",
        presentation_zh: "读取文件",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    // Historical spellings from sessions persisted before the surface was
    // renamed. They are display vocabulary only: no model request can carry
    // them, and no registry or dispatch path resolves them.
    ToolTaxonomyEntry {
        name: "read_file",
        kind: ToolKind::Read,
        presentation_en: "Read file",
        presentation_zh: "读取文件",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "list_files",
        kind: ToolKind::ListDir,
        presentation_en: "List Files",
        presentation_zh: "列目录",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "find_files",
        kind: ToolKind::Search,
        presentation_en: "Find files",
        presentation_zh: "查找文件",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "edit_file",
        kind: ToolKind::Edit,
        presentation_en: "Edit file",
        presentation_zh: "编辑文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "write_file",
        kind: ToolKind::Edit,
        presentation_en: "Write file",
        presentation_zh: "写入文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "read_project_rules",
        kind: ToolKind::Read,
        presentation_en: "Read project rules",
        presentation_zh: "读取项目规则",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "ls",
        kind: ToolKind::ListDir,
        presentation_en: "List Files",
        presentation_zh: "列目录",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "grep",
        kind: ToolKind::Search,
        presentation_en: "Search code",
        presentation_zh: "搜索代码",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "find",
        kind: ToolKind::Search,
        presentation_en: "Find files",
        presentation_zh: "查找文件",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "find_symbol",
        kind: ToolKind::Lsp,
        presentation_en: "Code Intelligence",
        presentation_zh: "读符号",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "read_symbol",
        kind: ToolKind::Lsp,
        presentation_en: "Code Intelligence",
        presentation_zh: "读符号",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "find_references",
        kind: ToolKind::Lsp,
        presentation_en: "Code Intelligence",
        presentation_zh: "查引用",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "diagnostics",
        kind: ToolKind::Lsp,
        presentation_en: "Diagnostics",
        presentation_zh: "诊断",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "blast_radius",
        kind: ToolKind::Lsp,
        presentation_en: "Code Intelligence",
        presentation_zh: "影响面",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "edit",
        kind: ToolKind::Edit,
        presentation_en: "Edit file",
        presentation_zh: "编辑文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "apply_patch",
        kind: ToolKind::Edit,
        presentation_en: "Edit file",
        presentation_zh: "编辑文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "replace",
        kind: ToolKind::Edit,
        presentation_en: "Edit file",
        presentation_zh: "编辑文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "secret_apply",
        kind: ToolKind::Write,
        presentation_en: "Configure secret",
        presentation_zh: "写入凭据",
        read_only_default: false,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "secret_generate",
        kind: ToolKind::Write,
        presentation_en: "Generate secret",
        presentation_zh: "生成凭据",
        read_only_default: false,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "secret_inspect",
        kind: ToolKind::Read,
        presentation_en: "Check secret",
        presentation_zh: "检查凭据",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "write",
        kind: ToolKind::Edit,
        presentation_en: "Write file",
        presentation_zh: "写入文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "delete_file",
        kind: ToolKind::Write,
        presentation_en: "Delete file",
        presentation_zh: "删除文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "move_file",
        kind: ToolKind::Write,
        presentation_en: "Move file",
        presentation_zh: "移动文件",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "command",
        kind: ToolKind::Execute,
        presentation_en: "Run command",
        presentation_zh: "执行命令",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "run_command",
        kind: ToolKind::Execute,
        presentation_en: "Run command",
        presentation_zh: "执行命令",
        read_only_default: false,
        // Shell may still demote to Silent for ls/tree/find/pwd probes.
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "shell_command",
        kind: ToolKind::Execute,
        presentation_en: "Run command",
        presentation_zh: "执行命令",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "update_plan",
        kind: ToolKind::Plan,
        presentation_en: "Plan",
        presentation_zh: "更新计划",
        read_only_default: true,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "web_search",
        kind: ToolKind::WebSearch,
        presentation_en: "Web Search",
        presentation_zh: "联网搜索",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "web_fetch",
        kind: ToolKind::WebSearch,
        presentation_en: "Fetch URL",
        presentation_zh: "拉取网页",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    // Task management is runtime scheduling of one user-visible entity (the
    // background task itself, shown in the footer and its detail page). The
    // poll/wait that manages it is not a separate user activity, so it stays
    // out of Conversation. A refused/missing task still surfaces as Failed.
    ToolTaxonomyEntry {
        name: "get_task",
        kind: ToolKind::Execute,
        presentation_en: "Get Task",
        presentation_zh: "任务状态",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "wait_task",
        kind: ToolKind::Execute,
        presentation_en: "Waiting for background task",
        presentation_zh: "等待后台任务",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "kill_task",
        kind: ToolKind::Execute,
        presentation_en: "Kill Task",
        presentation_zh: "终止任务",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "view_image",
        kind: ToolKind::Media,
        presentation_en: "View Image",
        presentation_zh: "查看图片",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "browser_tab",
        kind: ToolKind::WebSearch,
        presentation_en: "Browse",
        presentation_zh: "浏览网页",
        read_only_default: false,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "browser_act",
        kind: ToolKind::Execute,
        presentation_en: "Interact",
        presentation_zh: "页面操作",
        read_only_default: false,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "browser_inspect",
        kind: ToolKind::Read,
        presentation_en: "Inspect Page",
        presentation_zh: "检查页面",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "git_status",
        kind: ToolKind::Search,
        presentation_en: "Git Status",
        presentation_zh: "git 状态",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "git_diff",
        kind: ToolKind::Search,
        presentation_en: "Git Diff",
        presentation_zh: "git diff",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "create_checkpoint",
        kind: ToolKind::Checkpoint,
        presentation_en: "Checkpoint",
        presentation_zh: "创建检查点",
        read_only_default: true,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "restore_checkpoint",
        kind: ToolKind::Checkpoint,
        presentation_en: "Restore Checkpoint",
        presentation_zh: "恢复检查点",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "load_skill",
        kind: ToolKind::Skill,
        presentation_en: "Skill",
        presentation_zh: "加载技能",
        read_only_default: true,
        visibility: ActivityVisibility::Normal,
    },
    ToolTaxonomyEntry {
        name: "create_skill",
        kind: ToolKind::Skill,
        presentation_en: "Create Skill",
        presentation_zh: "创建技能",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
    // Virtual / injected agent tools (not always in the tool registry).
    // A goal declaration is not delegation: `commit_task` binds the running
    // turn to a durable goal and never creates a sub-agent. The label names the
    // goal, and the row's state names which of the three goal outcomes happened.
    ToolTaxonomyEntry {
        name: "commit_task",
        kind: ToolKind::Goal,
        presentation_en: "Commit goal",
        presentation_zh: "提交目标",
        read_only_default: true,
        // The user must see that a Chat turn acquired a task that will keep
        // running; this is the visible start of the execution contract.
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "update_goal",
        kind: ToolKind::Goal,
        presentation_en: "Update Goal",
        presentation_zh: "目标收尾",
        read_only_default: true,
        // Bookkeeping for Goal mode — not a user-facing activity row. Footer /
        // recap still use the tool result; Conversation stays free of "结案" noise.
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "request_user_input",
        kind: ToolKind::AskUser,
        presentation_en: "Ask User",
        presentation_zh: "询问",
        read_only_default: true,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "ask_user",
        kind: ToolKind::AskUser,
        presentation_en: "Ask User",
        presentation_zh: "询问",
        read_only_default: true,
        visibility: ActivityVisibility::Important,
    },
    ToolTaxonomyEntry {
        name: "request_permissions",
        kind: ToolKind::AskUser,
        presentation_en: "Request Permissions",
        presentation_zh: "请求权限",
        read_only_default: true,
        visibility: ActivityVisibility::Important,
    },
    // An accepted spawn is represented by its child block; its own call cell
    // said the same thing twice. Silent still shows a refused spawn, which has
    // no child block. This is the only tool that delegates: `commit_task` binds
    // a goal, it does not spawn anything.
    ToolTaxonomyEntry {
        name: "spawn_agent",
        kind: ToolKind::Other,
        presentation_en: "Delegation",
        presentation_zh: "委托任务",
        read_only_default: false,
        visibility: ActivityVisibility::Silent,
    },
    ToolTaxonomyEntry {
        name: "task",
        kind: ToolKind::Other,
        presentation_en: "Delegation (unsupported)",
        presentation_zh: "委派（不支持）",
        read_only_default: false,
        visibility: ActivityVisibility::Important,
    },
];

/// Look up a taxonomy entry by exact tool name.
pub fn lookup(name: &str) -> Option<&'static ToolTaxonomyEntry> {
    BUILTIN_TAXONOMY.iter().find(|e| e.name == name)
}

/// Whether a tool name is a file edit — the surface whose RESULT is a diff.
///
/// One owner for the question: the transcript uses it to open an edit's diff
/// by default, and the activity stream uses it to merge a file's consecutive
/// edits. Both must agree about what counts as an edit.
pub fn is_edit_tool(name: &str) -> bool {
    name == "write"
        || matches!(
            lookup(name).map(|entry| entry.kind),
            Some(ToolKind::Edit | ToolKind::Write)
        )
}

/// How long what a call produced deserves the screen.
///
/// Ephemeral execution collapses; durable results persist. A command's output,
/// a search's hits and a read's contents are PROCESS: they matter while the
/// call runs, and once it settles the row keeps only its outcome. An edit's
/// diff, a written file and a user's answer are RESULTS the user is meant to
/// read, so they stay on screen after the call settles — the edit opens its
/// COMPLETE diff, and only the reader's own fold reduces it (to one stat row).
/// Derived from the taxonomy's kind: the one rule both the live and the
/// replayed transcript render from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultLifetime {
    Transient,
    Durable,
}

pub fn result_lifetime(name: &str) -> ResultLifetime {
    match lookup(name).map(|e| e.kind) {
        Some(ToolKind::Edit | ToolKind::Write | ToolKind::AskUser) => ResultLifetime::Durable,
        _ => ResultLifetime::Transient,
    }
}

/// What KIND of work a call is, for grouping it into one narrative activity.
///
/// Thinner than [`ToolKind`] on purpose: the conversation does not care that a
/// grep and a read are different tools, only that both are the agent looking
/// around. It is derived from the taxonomy, never a second tool registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityClass {
    /// Looking around: reads, searches, listings, code intelligence.
    Explore,
    /// Changing the tree: edits and writes.
    Edit,
    /// Running commands.
    Shell,
    /// Asking the user / plan / goal bookkeeping — keeps its own presentation.
    Interaction,
    /// Anything else, including tools the taxonomy has never heard of.
    Work,
}

/// The activity class of one tool call.
pub fn activity_class(name: &str) -> ActivityClass {
    let Some(entry) = lookup(name) else {
        return ActivityClass::Work;
    };
    match entry.kind {
        ToolKind::Read | ToolKind::Search | ToolKind::ListDir | ToolKind::Lsp => {
            ActivityClass::Explore
        }
        ToolKind::WebSearch => ActivityClass::Explore,
        ToolKind::Edit | ToolKind::Write => ActivityClass::Edit,
        // Task management shares the Execute kind but is not a shell command.
        ToolKind::Execute if matches!(name, "command" | "run_command" | "shell_command") => {
            ActivityClass::Shell
        }
        ToolKind::Plan | ToolKind::Goal | ToolKind::AskUser => ActivityClass::Interaction,
        _ => ActivityClass::Work,
    }
}

/// Resolve Conversation visibility for a tool call.
///
/// Presentation only: how loudly the call appears. Whether a call acts on the
/// turn's answer is a different question with its own owner —
/// [`leveler_tools::acts_on_answer`] — and the TUI never decides it here (it
/// reads the runtime's stamped `answer_effect`). This table is the client's own
/// declaration of row loudness, and
/// `the_table_agrees_with_the_answer_lifecycle_owner` keeps it consistent with
/// the shared owner instead of letting the two drift.
///
/// Shell probes (`ls`/`tree`/`find`/`pwd`/file-exists tests) demote to
/// [`ActivityVisibility::Silent`] even though `command` is Important by default.
///
/// `update_goal` is goal lifecycle control: its call, its intermediate
/// refusals and its "complete" claim are facts for the runtime, the durable
/// log and the model — never a conversation row. The goal's authoritative
/// terminal (settled/blocked/failed) is the user-facing surface. Silencing it
/// here is the taxonomy answer; [`is_conversation_visible`] still keeps a
/// failed ordinary probe visible.
pub fn activity_visibility(name: &str, arguments: &str) -> ActivityVisibility {
    if is_silent_shell_probe(name, arguments) {
        return ActivityVisibility::Silent;
    }
    if is_goal_lifecycle_control(name) {
        return ActivityVisibility::Silent;
    }
    lookup(name)
        .map(|e| e.visibility)
        .unwrap_or(ActivityVisibility::Normal)
}

/// Goal lifecycle control tools. Their events stay durable and model-visible;
/// the conversation renders the goal state, not each control call.
pub fn is_goal_lifecycle_control(name: &str) -> bool {
    name == "update_goal"
}

pub(crate) fn update_goal_is_blocked(arguments: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|v| {
            v.get("status")
                .and_then(|s| s.as_str())
                .map(|s| s == "blocked")
        })
        .unwrap_or(false)
}

fn is_silent_shell_probe(name: &str, arguments: &str) -> bool {
    if name != "run_command" && name != "shell_command" && name != "command" {
        return false;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return is_silent_program_line(arguments);
    };
    // shell_command uses a single `cmd` string.
    if let Some(cmd) = v
        .get("cmd")
        .or_else(|| v.get("command"))
        .and_then(|c| c.as_str())
    {
        return is_silent_program_line(cmd);
    }
    let program = v
        .get("program")
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .trim();
    let args: Vec<&str> = v
        .get("args")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    is_silent_program(program, &args)
}

fn is_silent_program_line(raw: &str) -> bool {
    let mut parts = raw.split_whitespace();
    let Some(program) = parts.next() else {
        return false;
    };
    let args: Vec<&str> = parts.collect();
    is_silent_program(program, &args)
}

fn is_silent_program(program: &str, args: &[&str]) -> bool {
    let base = std::path::Path::new(program)
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or(program);
    match base {
        "ls" | "tree" | "find" | "pwd" | "stat" | "dirname" | "basename" | "realpath"
        | "readlink" => true,
        "test" | "[" => true, // file existence / type probes
        "which" | "command" | "type" => {
            // `which cargo` style lookups are internal harness noise.
            true
        }
        "bash" | "sh" | "zsh" | "dash" => {
            // Only demote trivial one-shot probes: `bash -c 'ls'`, `sh -c pwd`.
            shell_c_probe(args)
        }
        _ => false,
    }
}

fn shell_c_probe(args: &[&str]) -> bool {
    let Some(idx) = args.iter().position(|a| *a == "-c") else {
        return false;
    };
    let Some(script) = args.get(idx + 1).copied() else {
        return false;
    };
    let first = script
        .split(|c: char| c.is_whitespace() || c == ';' || c == '|' || c == '&')
        .find(|s| !s.is_empty())
        .unwrap_or("");
    matches!(
        first,
        "ls" | "tree" | "find" | "pwd" | "stat" | "test" | "which" | "[" | "dirname" | "basename"
    )
}

/// Localized presentation label for a tool name.
///
/// MCP tools (`mcp__server__tool`) get a short `server/tool` label. Unknown
/// names fall back to the raw tool name.
pub fn presentation_label(name: &str, locale: Locale) -> String {
    if let Some(entry) = lookup(name) {
        return match locale {
            Locale::Zh => entry.presentation_zh,
            Locale::En => entry.presentation_en,
        }
        .to_string();
    }
    if let Some(rest) = name.strip_prefix("mcp__") {
        let mut parts = rest.splitn(2, "__");
        let server = parts.next().unwrap_or("mcp");
        let tool = parts.next().unwrap_or(rest);
        return format!("{server}/{tool}");
    }
    name.to_string()
}

/// A call's own action label when its arguments choose among distinct jobs.
///
/// Some tools are one name over several jobs: `browser_tab navigate` moves the
/// page while `browser_tab snapshot` reads it. The tool label (浏览网页) names
/// the tool, not the job, so a row that only ever shows the tool label cannot
/// say what the call did. `None` when the tool has one job — its own label
/// already says it.
///
/// This is presentation vocabulary keyed by (tool, arguments), the same shape
/// as the summary table; it is not a second registry and the domain layer
/// never sees it.
pub fn call_action_label(name: &str, arguments: &str, locale: Locale) -> Option<&'static str> {
    let key = match name {
        "browser_tab" | "browser_act" => "action",
        "browser_inspect" => "what",
        _ => return None,
    };
    let parsed = serde_json::from_str::<serde_json::Value>(arguments).ok()?;
    let value = parsed.get(key)?.as_str()?;
    browser_action_label(name, value, locale)
}

/// The bilingual label for one browser sub-action. Values are the wire enum
/// names from the browser tools' own schemas.
fn browser_action_label(tool: &str, value: &str, locale: Locale) -> Option<&'static str> {
    let (en, zh) = match (tool, value) {
        ("browser_tab", "navigate") => ("Open page", "打开页面"),
        ("browser_tab", "snapshot") => ("Read page", "读取页面"),
        ("browser_tab", "screenshot") => ("Screenshot", "页面截图"),
        ("browser_tab", "reload") => ("Reload page", "刷新页面"),
        ("browser_tab", "list_tabs") => ("List tabs", "列出标签页"),
        ("browser_tab", "new_tab") => ("New tab", "新建标签页"),
        ("browser_tab", "select_tab") => ("Select tab", "切换标签页"),
        ("browser_tab", "close_tab") => ("Close tab", "关闭标签页"),
        ("browser_act", "click") => ("Click", "点击"),
        ("browser_act", "fill") => ("Fill", "填写"),
        ("browser_act", "type") => ("Type", "输入"),
        ("browser_act", "press") => ("Press", "按键"),
        ("browser_act", "select") => ("Select", "选择"),
        ("browser_act", "scroll") => ("Scroll", "滚动"),
        ("browser_inspect", "console") => ("Read console", "读取控制台"),
        ("browser_inspect", "page_errors") => ("Read page errors", "读取页面错误"),
        ("browser_inspect", "network") => ("Read network", "读取网络请求"),
        _ => return None,
    };
    Some(match locale {
        Locale::Zh => zh,
        Locale::En => en,
    })
}

/// Compact one-line tool row: `glyph presentation summary` (no duration/ellipsis).
pub fn compact_tool_line(
    status_glyph: &str,
    name: &str,
    arguments: &str,
    locale: Locale,
    summary_fn: impl FnOnce(&str, &str) -> String,
) -> String {
    let label = presentation_label(name, locale);
    let summary = summary_fn(name, arguments);
    if summary.is_empty() || summary == "{}" {
        format!("{status_glyph}  {label}")
    } else {
        format!("{status_glyph}  {label}  {summary}")
    }
}

#[cfg(test)]
mod tests {
    /// Process output recedes once a call settles; changes and answers stay.
    #[test]
    fn edits_writes_and_answers_are_durable_everything_else_is_process() {
        use super::{ResultLifetime::*, result_lifetime};
        for name in ["apply_patch", "edit", "write", "ask_user"] {
            if super::lookup(name).is_some() {
                assert_eq!(result_lifetime(name), Durable, "{name}");
            }
        }
        for name in [
            "run_command",
            "shell_command",
            "read",
            "grep",
            "glob",
            "unknown_tool",
        ] {
            assert_eq!(result_lifetime(name), Transient, "{name}");
        }
    }

    use super::*;

    #[test]
    fn taxonomy_covers_full_registry_tools() {
        let reg = leveler_tools::default_registry();
        let names: Vec<String> = reg.definitions().into_iter().map(|d| d.name).collect();
        assert!(!names.is_empty());
        for name in &names {
            assert!(
                lookup(name).is_some(),
                "built-in tool `{name}` missing from TUI taxonomy"
            );
            let label_zh = presentation_label(name, Locale::Zh);
            let label_en = presentation_label(name, Locale::En);
            assert!(!label_zh.is_empty(), "{name}");
            assert!(!label_en.is_empty(), "{name}");
        }
    }

    #[test]
    fn taxonomy_entries_have_stable_non_empty_labels() {
        let mut seen = std::collections::BTreeSet::new();
        for entry in BUILTIN_TAXONOMY {
            assert!(
                seen.insert(entry.name),
                "duplicate taxonomy name {}",
                entry.name
            );
            assert!(!entry.presentation_en.is_empty());
            assert!(!entry.presentation_zh.is_empty());
        }
    }

    #[test]
    fn mcp_and_unknown_fallback() {
        assert_eq!(presentation_label("mcp__fs__read", Locale::En), "fs/read");
        assert_eq!(
            presentation_label("custom_tool_x", Locale::En),
            "custom_tool_x"
        );
    }

    #[test]
    fn compact_line_includes_presentation_and_summary() {
        let line = compact_tool_line(
            "✓",
            "read",
            r#"{"path":"src/lib.rs"}"#,
            Locale::En,
            |_n, _a| "src/lib.rs".to_string(),
        );
        assert_eq!(line, "✓  Read file  src/lib.rs");
        let run = compact_tool_line(
            "●",
            "run_command",
            r#"{"program":"cargo"}"#,
            Locale::En,
            |_n, _a| "cargo test".to_string(),
        );
        assert_eq!(run, "●  Run command  cargo test");
        let edit = compact_tool_line("!", "apply_patch", "{}", Locale::Zh, |_n, _a| {
            "src/a.rs".to_string()
        });
        assert_eq!(edit, "!  编辑文件  src/a.rs");
    }

    /// Managing a background task is runtime scheduling, not user activity:
    /// the task itself is the entity (footer + detail). Polling/waiting stays
    /// out of Conversation, while stopping it (a user action) stays in.
    #[test]
    fn background_task_management_is_silent_except_stopping() {
        for name in ["wait_task", "get_task"] {
            assert_eq!(
                activity_visibility(name, r#"{"task_id":"bg-1"}"#),
                ActivityVisibility::Silent,
                "{name}"
            );
        }
        assert_eq!(
            activity_visibility("kill_task", r#"{"task_id":"bg-1"}"#),
            ActivityVisibility::Important
        );
    }

    #[test]
    fn visibility_hides_list_and_promotes_writes() {
        assert_eq!(
            activity_visibility("ls", r#"{"path":"."}"#),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility("read", r#"{"path":"a.rs"}"#),
            ActivityVisibility::Normal
        );
        assert_eq!(
            activity_visibility(
                "apply_patch",
                r#"{"patch":"*** Begin Patch\n*** Update File: a.rs\n*** End Patch"}"#
            ),
            ActivityVisibility::Important
        );
        assert_eq!(
            activity_visibility("run_command", r#"{"program":"cargo","args":["test"]}"#),
            ActivityVisibility::Important
        );
        assert_eq!(
            activity_visibility("run_command", r#"{"program":"ls","args":["-la"]}"#),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility(
                "run_command",
                r#"{"program":"find","args":[".","-name","*.go"]}"#
            ),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility(
                "run_command",
                r#"{"program":"bash","args":["-c","ls internal/admin"]}"#
            ),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility("shell_command", r#"{"cmd":"ls -la"}"#),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility("shell_command", r#"{"cmd":"cargo test"}"#),
            ActivityVisibility::Important
        );
        // Every update_goal is goal lifecycle control: the goal's terminal
        // carries the verdict, not a control-call row.
        assert_eq!(
            activity_visibility(
                "update_goal",
                r#"{"status":"complete","summary":"你好已回复"}"#
            ),
            ActivityVisibility::Silent
        );
        assert_eq!(
            activity_visibility("update_goal", r#"{"status":"blocked","summary":"缺密钥"}"#),
            ActivityVisibility::Silent
        );
    }

    /// The answer lifecycle has one owner (`leveler_tools::acts_on_answer`) and
    /// the presentation table must not contradict it.
    ///
    /// This table only decides how loudly a row is shown — a different
    /// question — but the two coincide by design: a call that is not work is
    /// not a Conversation row either, and `update_plan` is the single name
    /// that is bookkeeping and still Important.
    #[test]
    fn the_table_agrees_with_the_answer_lifecycle_owner() {
        for entry in BUILTIN_TAXONOMY {
            let silent = entry.visibility == ActivityVisibility::Silent;
            let plan_row = entry.kind == ToolKind::Plan;
            assert_eq!(
                silent || plan_row,
                !leveler_tools::acts_on_answer(entry.name, "{}"),
                "{}: the presentation table and the shared answer-effect owner disagree",
                entry.name
            );
        }
    }

    /// The shell-probe predicate is shared vocabulary, not a presentation
    /// opinion: the client's copy has to answer exactly what the owner does.
    #[test]
    fn the_shell_probe_predicate_matches_the_owner() {
        for (name, arguments) in [
            ("run_command", r#"{"program":"ls","args":["-la"]}"#),
            ("run_command", r#"{"program":"cargo"}"#),
            ("shell_command", r#"{"cmd":"git status"}"#),
            ("shell_command", r#"{"cmd":"pwd"}"#),
            ("read", r#"{"path":"a"}"#),
        ] {
            assert_eq!(
                is_silent_shell_probe(name, arguments),
                leveler_tools::is_silent_shell_probe(name, arguments),
                "{name} {arguments}"
            );
            assert_eq!(
                activity_visibility(name, arguments) == ActivityVisibility::Silent,
                leveler_tools::is_silent_shell_probe(name, arguments),
                "{name} {arguments}: a probe is the only silent non-bookkeeping call"
            );
        }
    }
}
