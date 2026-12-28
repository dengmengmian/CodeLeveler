//! `/bot-tasks` and `/bot-workers` — Bot business tasks and persistent Worker
//! management over `ManageBots`. The pages are projections: they own no task
//! or Worker data, never write the Bot store directly, and submit only typed
//! `BotRequest` commands through the runtime.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use leveler_client_protocol::bot::{BotInteractionKind, BotRequest, BotResponse};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCheck, BotTaskCreate, BotTaskEvidence, BotTaskId, BotTaskState,
    BotTaskUpdate, BotTaskView, BotWorkerCreate, BotWorkerId, BotWorkerResultView, BotWorkerState,
    BotWorkerView, BotWorkerWorkspaceKind, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{ClientCommand, CommandId, SessionId};

use crate::action::Effect;
use crate::render::{
    ListRow, RowPaint, list_row_lines, render_list_focused, render_scrolled, truncate_display, wrap,
};
use crate::screen::Screen;
use crate::state::{AppState, Notification};

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct BotTasksState {
    back: Screen,
    pub(crate) form: Option<TaskForm>,
    pending_start: Option<(BotTaskId, u64)>,
    ready_start: Option<BotRequest>,
    pub bot_ref: String,
    pub tasks: Vec<BotTaskView>,
    pub selected: usize,
    pub list_query: Option<CommandId>,
    pub action_query: Option<CommandId>,
    pub confirm_cancel: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct ContinuePrompt {
    pub worker_id: BotWorkerId,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct BotWorkersState {
    back: Screen,
    task_id: Option<BotTaskId>,
    back_scroll: usize,
    pub bot_ref: String,
    pub workers: Vec<BotWorkerView>,
    pub selected: usize,
    pub list_query: Option<CommandId>,
    pub action_query: Option<CommandId>,
    pub confirm_cancel: bool,
    pub confirm_cleanup: bool,
    pub continue_prompt: Option<ContinuePrompt>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
}

fn tr<'a>(state: &AppState, en: &'a str, zh: &'a str) -> &'a str {
    if state.locale == crate::i18n::Locale::Zh {
        zh
    } else {
        en
    }
}

fn bot_ref_from_command(state: &AppState, command: &str) -> Option<String> {
    let argument = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("");
    if !argument.is_empty() {
        return Some(argument.to_owned());
    }
    state
        .session_identity
        .as_ref()
        .filter(|identity| identity.kind == "bot" && !identity.id.is_empty())
        .map(|identity| identity.id.clone())
}

pub fn open_tasks_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let Some(bot_ref) = bot_ref_from_command(state, command) else {
        return crate::bots::open_picker(state, Screen::BotTasks);
    };
    open_tasks(state, bot_ref, None)
}

pub fn open_workers_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let Some(bot_ref) = bot_ref_from_command(state, command) else {
        return crate::bots::open_picker(state, Screen::BotWorkers);
    };
    open_workers(state, bot_ref, None)
}

pub fn open_tasks_for_bot(state: &mut AppState, bot_ref: &str) -> Vec<Effect> {
    open_tasks(state, bot_ref.to_owned(), None)
}

pub fn open_workers_for_bot(state: &mut AppState, bot_ref: &str) -> Vec<Effect> {
    open_workers(state, bot_ref.to_owned(), None)
}

pub(crate) fn open_tasks(
    state: &mut AppState,
    bot_ref: String,
    task: Option<BotTaskId>,
) -> Vec<Effect> {
    state.bot_tasks = BotTasksState {
        back: state.active_screen,
        bot_ref,
        ..BotTasksState::default()
    };
    state.active_screen = Screen::BotTasks;
    state.screen_scroll = 0;
    state.bot_tasks.last_refresh = Some(Instant::now());
    if let Some(task_id) = task {
        let bot_ref = state.bot_tasks.bot_ref.clone();
        vec![tasks_action_effect(
            state,
            BotRequest::TaskGet { bot_ref, task_id },
        )]
    } else {
        vec![tasks_list_effect(state)]
    }
}

pub(crate) fn open_workers(
    state: &mut AppState,
    bot_ref: String,
    worker: Option<BotWorkerId>,
) -> Vec<Effect> {
    state.bot_workers = BotWorkersState {
        back: state.active_screen,
        task_id: if state.active_screen == Screen::BotTasks {
            state
                .bot_tasks
                .tasks
                .get(state.bot_tasks.selected)
                .map(|t| t.id.clone())
        } else {
            None
        },
        back_scroll: state.screen_scroll,
        bot_ref,
        ..BotWorkersState::default()
    };
    state.active_screen = Screen::BotWorkers;
    state.screen_scroll = 0;
    state.bot_workers.last_refresh = Some(Instant::now());
    if let Some(worker_id) = worker {
        let bot_ref = state.bot_workers.bot_ref.clone();
        vec![workers_action_effect(
            state,
            BotRequest::WorkerGet { bot_ref, worker_id },
        )]
    } else {
        vec![workers_list_effect(state)]
    }
}

fn tasks_list_effect(state: &mut AppState) -> Effect {
    let query_id = CommandId::generate();
    state.bot_tasks.list_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(BotRequest::TaskList {
            bot_ref: state.bot_tasks.bot_ref.clone(),
            include_closed: true,
        }),
    })
}

fn tasks_action_effect(state: &mut AppState, request: BotRequest) -> Effect {
    let query_id = CommandId::generate();
    state.bot_tasks.list_query = None;
    state.bot_tasks.action_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(request),
    })
}

fn workers_list_effect(state: &mut AppState) -> Effect {
    let query_id = CommandId::generate();
    state.bot_workers.list_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(BotRequest::WorkerList {
            bot_ref: state.bot_workers.bot_ref.clone(),
            task_id: state.bot_workers.task_id.clone(),
            include_closed: true,
        }),
    })
}

fn workers_action_effect(state: &mut AppState, request: BotRequest) -> Effect {
    let query_id = CommandId::generate();
    state.bot_workers.list_query = None;
    state.bot_workers.action_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(request),
    })
}

fn selected_task(state: &AppState) -> Option<BotTaskView> {
    state.bot_tasks.tasks.get(state.bot_tasks.selected).cloned()
}

fn selected_worker(state: &AppState) -> Option<BotWorkerView> {
    state
        .bot_workers
        .workers
        .get(state.bot_workers.selected)
        .cloned()
}

#[derive(Debug)]
enum TaskDialog {
    Create {
        request_id: CommandId,
    },
    Dispatch {
        request_id: CommandId,
        confirming: bool,
    },
    Edit,
    Verify {
        manual: bool,
    },
}

#[derive(Debug)]
pub(crate) struct TaskForm {
    mode: TaskDialog,
    task: Option<BotTaskView>,
    fields: Vec<String>,
    focus: usize,
}

impl TaskForm {
    fn new(mode: TaskDialog, task: Option<BotTaskView>) -> Self {
        let fields = match (&mode, task.as_ref()) {
            (TaskDialog::Dispatch { .. }, _) => {
                vec![String::new(), String::new(), "default".into(), "yes".into()]
            }
            (TaskDialog::Edit, Some(task)) => vec![task.title.clone(), task.description.clone()],
            (TaskDialog::Verify { .. }, Some(task)) => vec![
                task.acceptance
                    .iter()
                    .filter_map(|item| match &item.check {
                        Some(BotTaskCheck::WorkspaceFile { path, .. }) => Some(path.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ],
            _ => vec![String::new(), String::new(), String::new(), "1".into()],
        };
        Self {
            mode,
            task,
            fields,
            focus: 0,
        }
    }

    fn submit(&self, state: &AppState) -> Result<BotRequest, &'static str> {
        let bot_ref = state.bot_tasks.bot_ref.clone();
        let value = |n: usize| self.fields[n].trim().to_owned();
        if !matches!(self.mode, TaskDialog::Verify { .. }) && value(0).is_empty() {
            return Err(tr(state, "Title required", "请填写任务标题"));
        }
        match (&self.mode, self.task.as_ref()) {
            (TaskDialog::Dispatch { request_id, .. }, Some(task)) => {
                if value(1).is_empty() {
                    return Err(tr(
                        state,
                        "Worker instructions required",
                        "请填写 Worker 工作说明",
                    ));
                }
                let workspace = match value(2).as_str() {
                    "default" => BotWorkerWorkspaceRequest::Default,
                    "worktree" => BotWorkerWorkspaceRequest::Worktree { base_ref: None },
                    "shared" => BotWorkerWorkspaceRequest::Shared,
                    raw => {
                        let path = raw
                            .strip_prefix("dir:")
                            .filter(|p| std::path::Path::new(p).is_absolute())
                            .ok_or_else(|| {
                                tr(
                                    state,
                                    "Choose a workspace or enter dir: followed by an absolute path",
                                    "请选择工作区，或在 dir: 后填写绝对路径",
                                )
                            })?;
                        BotWorkerWorkspaceRequest::Directory {
                            path: path.to_owned(),
                        }
                    }
                };
                let read_only = match value(3).as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => {
                        return Err(tr(
                            state,
                            "Read-only must be yes or no",
                            "只读选项请填写 yes 或 no",
                        ));
                    }
                };
                Ok(BotRequest::WorkerCreate {
                    bot_ref: task.bot_id.to_string(),
                    request_id: Some(request_id.clone()),
                    create: BotWorkerCreate {
                        task_id: task.id.clone(),
                        title: value(0),
                        brief: value(1),
                        workspace,
                        model: None,
                        read_only,
                        timeout_secs: None,
                        required_tools: Vec::new(),
                    },
                })
            }
            (TaskDialog::Create { request_id }, _) => {
                let mut acceptance = Vec::new();
                let path = value(2);
                if !path.is_empty() {
                    let min_bytes = value(3)
                        .parse()
                        .map_err(|_| tr(state, "Enter a valid byte count", "请填写有效的字节数"))?;
                    acceptance.push(BotTaskAcceptance {
                        id: "workspace-1".into(),
                        description: format!("{} {path}", tr(state, "Verify", "核验")),
                        check: Some(BotTaskCheck::WorkspaceFile { path, min_bytes }),
                    });
                }
                Ok(BotRequest::TaskCreate {
                    bot_ref,
                    request_id: Some(request_id.clone()),
                    create: BotTaskCreate {
                        title: value(0),
                        description: value(1),
                        acceptance,
                        workspace: None,
                        session_id: None,
                    },
                })
            }
            (TaskDialog::Edit, Some(task)) => Ok(BotRequest::TaskUpdate {
                bot_ref,
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: None,
                update: BotTaskUpdate {
                    title: Some(value(0)),
                    description: Some(value(1)),
                    acceptance: None,
                },
            }),
            (TaskDialog::Verify { manual }, Some(task)) => {
                let mut evidence = task
                    .acceptance
                    .iter()
                    .filter_map(|item| match item.check.as_ref()? {
                        BotTaskCheck::WorkerCompleted { worker_id } => worker_id
                            .clone()
                            .map(|worker_id| BotTaskEvidence::Worker { worker_id }),
                        BotTaskCheck::DeliverableFile {
                            worker_id, path, ..
                        } => worker_id.clone().map(|worker_id| BotTaskEvidence::File {
                            worker_id,
                            path: path.clone(),
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                evidence.extend(
                    value(0)
                        .lines()
                        .filter(|line| !line.is_empty())
                        .map(|path| BotTaskEvidence::WorkspaceFile {
                            path: path.to_owned(),
                        }),
                );
                Ok(BotRequest::TaskComplete {
                    bot_ref,
                    task_id: task.id.clone(),
                    expected_version: task.version,
                    evidence,
                    user_acceptance: *manual,
                    session_id: None,
                })
            }
            _ => Err(tr(state, "Select a task", "请先选择任务")),
        }
    }
}

pub(crate) fn insert_text(state: &mut AppState, text: &str) {
    let field = match state.active_screen {
        Screen::BotTasks if state.bot_tasks.action_query.is_none() => state
            .bot_tasks
            .form
            .as_mut()
            .filter(|form| {
                !matches!(
                    form.mode,
                    TaskDialog::Dispatch {
                        confirming: true,
                        ..
                    }
                )
            })
            .and_then(|form| form.fields.get_mut(form.focus)),
        Screen::BotWorkers if state.bot_workers.action_query.is_none() => state
            .bot_workers
            .continue_prompt
            .as_mut()
            .map(|prompt| &mut prompt.text),
        _ => None,
    };
    if let Some(field) = field {
        field.extend(
            text.chars()
                .filter(|c| matches!(*c, '\n' | '\t') || !c.is_control()),
        );
    }
}

fn handle_task_dialog(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bot_tasks.action_query.is_some() {
        return vec![];
    }
    let Some(form) = state.bot_tasks.form.as_mut() else {
        return vec![];
    };
    if let TaskDialog::Dispatch { confirming, .. } = &mut form.mode {
        if *confirming {
            match key.code {
                KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home => {
                    scroll_details(state, key.code);
                    return vec![];
                }
                KeyCode::Char('y' | 'Y') => {}
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    *confirming = false;
                    state.screen_scroll = 0;
                    state.bot_tasks.error = None;
                    return vec![];
                }
                _ => return vec![],
            }
        } else if form.focus >= 2 && matches!(key.code, KeyCode::Left | KeyCode::Right) {
            let options: &[&str] = if form.focus == 2 {
                &["default", "worktree", "dir:", "shared"]
            } else {
                &["yes", "no"]
            };
            let value = &mut form.fields[form.focus];
            let index = options
                .iter()
                .position(|entry| {
                    *entry == value || (*entry == "dir:" && value.starts_with("dir:"))
                })
                .unwrap_or(0);
            let step = if key.code == KeyCode::Right {
                1
            } else {
                options.len() - 1
            };
            *value = options[(index + step) % options.len()].to_owned();
            return vec![];
        }
    }
    let confirming = matches!(
        form.mode,
        TaskDialog::Dispatch {
            confirming: true,
            ..
        }
    );
    match if confirming { KeyCode::Enter } else { key.code } {
        KeyCode::Esc => {
            state.bot_tasks.form = None;
            state.bot_tasks.error = None;
        }
        KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % form.fields.len(),
        KeyCode::BackTab | KeyCode::Up => {
            form.focus = (form.focus + form.fields.len() - 1) % form.fields.len()
        }
        KeyCode::Backspace => {
            form.fields[form.focus].pop();
        }
        KeyCode::Char(c)
            if !key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            form.fields[form.focus].push(c)
        }
        KeyCode::Enter => match state.bot_tasks.form.as_ref().unwrap().submit(state) {
            Ok(request) => {
                state.bot_tasks.error = None;
                if let Some(TaskForm {
                    mode: TaskDialog::Dispatch { confirming, .. },
                    ..
                }) = &mut state.bot_tasks.form
                    && !*confirming
                {
                    *confirming = true;
                    state.screen_scroll = 0;
                    return vec![];
                }
                return vec![tasks_action_effect(state, request)];
            }
            Err(message) => state.bot_tasks.error = Some(message.to_owned()),
        },
        _ => {}
    }
    vec![]
}

fn render_task_form(frame: &mut Frame, body: Rect, state: &AppState, form: &TaskForm) {
    let verify = matches!(form.mode, TaskDialog::Verify { .. });
    let title = match form.mode {
        TaskDialog::Create { .. } => tr(state, "New task", "新建任务"),
        TaskDialog::Dispatch {
            confirming: false, ..
        } => tr(state, "New Worker", "新建 Worker"),
        TaskDialog::Dispatch {
            confirming: true, ..
        } => tr(
            state,
            "Confirm dispatch · y dispatch, Esc edit",
            "确认派发 · y 派发，Esc 返回编辑",
        ),
        TaskDialog::Edit => tr(state, "Edit task", "编辑任务"),
        TaskDialog::Verify { manual: false } => {
            tr(state, "Verify evidence & complete", "核验证据并完成任务")
        }
        TaskDialog::Verify { manual: true } => tr(
            state,
            "Confirm manual acceptance & verify evidence",
            "确认人工验收并核验证据",
        ),
    };
    let confirming = matches!(
        form.mode,
        TaskDialog::Dispatch {
            confirming: true,
            ..
        }
    );
    let mut lines = vec![Line::styled(
        title,
        Style::default()
            .fg(state.theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(task) = &form.task {
        lines.push(Line::from(truncate_display(
            &format!(
                "{} · {} · v{}",
                bot_name(state, task.bot_id.as_str()),
                task.title,
                task.version
            ),
            body.width.into(),
        )));
        if verify {
            for item in &task.acceptance {
                lines.push(Line::from(format!("  • {}", item.description)));
            }
        }
    }
    let labels = if matches!(form.mode, TaskDialog::Dispatch { .. }) {
        [
            tr(state, "Worker title", "Worker 标题"),
            tr(state, "Instructions", "工作说明"),
            tr(
                state,
                "Workspace ← → (default, worktree, dir:/path, shared)",
                "工作区 ← →（default 隔离、worktree、dir:绝对路径、shared 共享）",
            ),
            tr(
                state,
                "Read-only ← → (no inherits Bot permissions)",
                "只读 ← →（no 继承 Bot 权限）",
            ),
        ]
    } else {
        [
            tr(state, "Title", "任务标题"),
            tr(state, "Description", "任务说明"),
            tr(
                state,
                "Required file (optional relative path)",
                "必需文件（可选，相对路径）",
            ),
            tr(state, "Minimum bytes", "最少字节数"),
        ]
    };
    let mut focus_end = 0;
    // Keep workspace and permission in view even when the brief spans pages.
    for i in 0..form.fields.len() {
        let idx = if confirming { [2, 3, 0, 1][i] } else { i };
        let label = if verify {
            tr(
                state,
                "Workspace evidence (relative path)",
                "工作区证据（相对路径）",
            )
        } else {
            labels[idx]
        };
        let focused = !confirming && idx == form.focus;
        let cursor = if focused { "▏" } else { "" };
        let style = if focused {
            Style::default().fg(state.theme.accent.primary)
        } else {
            Style::default()
        };
        let text = format!("{label} · {}{cursor}", form.fields[idx]);
        lines.extend(
            wrap(&text, body.width.into())
                .into_iter()
                .map(|line| Line::styled(line, style)),
        );
        if focused {
            focus_end = lines.len();
        }
    }
    let mut area = body;
    if let Some(message) = state.bot_tasks.error.as_deref().or_else(|| {
        state
            .bot_tasks
            .action_query
            .is_some()
            .then(|| tr(state, "Submitting…", "正在提交…"))
    }) {
        let rows = wrap(message, body.width.into());
        let height = rows
            .len()
            .min(usize::from(area.height.saturating_sub(1)))
            .min(3) as u16;
        area.height -= height;
        frame.render_widget(
            Paragraph::new(rows.join("\n")).style(Style::default().fg(state.theme.status.warning)),
            Rect::new(body.x, area.bottom(), body.width, height),
        );
    }
    let offset = if confirming {
        state.screen_scroll
    } else {
        focus_end.saturating_sub(area.height.into())
    };
    crate::render::render_pane_at_offset(frame, area, lines, offset, &state.theme);
}

fn scroll_details(state: &mut AppState, key: KeyCode) {
    state.screen_scroll = match key {
        KeyCode::Home => 0,
        KeyCode::End => usize::MAX,
        KeyCode::PageUp => state.screen_scroll.saturating_sub(6),
        _ => state.screen_scroll.saturating_add(6),
    };
}

pub fn handle_tasks_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bot_tasks.form.is_some() {
        return handle_task_dialog(state, key);
    }
    if state.bot_tasks.confirm_cancel {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                state.bot_tasks.confirm_cancel = false;
                let Some(task) = selected_task(state) else {
                    return Vec::new();
                };
                if state.bot_tasks.action_query.is_some() {
                    return Vec::new();
                }
                let request = BotRequest::TaskCancel {
                    bot_ref: state.bot_tasks.bot_ref.clone(),
                    task_id: task.id.clone(),
                    expected_version: task.version,
                    reason: Some("cancelled from TUI".into()),
                };
                return vec![tasks_action_effect(state, request)];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bot_tasks.confirm_cancel = false;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    match key.code {
        KeyCode::Esc => {
            state.active_screen = state.bot_tasks.back;
            state.screen_scroll = 0;
            Vec::new()
        }
        KeyCode::PageDown | KeyCode::PageUp | KeyCode::Home | KeyCode::End => {
            scroll_details(state, key.code);
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.screen_scroll = 0;
            state.bot_tasks.notice = None;
            state.bot_tasks.selected = state.bot_tasks.selected.saturating_sub(1);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.screen_scroll = 0;
            state.bot_tasks.notice = None;
            if state.bot_tasks.selected + 1 < state.bot_tasks.tasks.len() {
                state.bot_tasks.selected += 1;
            }
            Vec::new()
        }
        KeyCode::Char('r') => {
            state.bot_tasks.error = None;
            if state.bot_tasks.list_query.is_none() && state.bot_tasks.action_query.is_none() {
                vec![tasks_list_effect(state)]
            } else {
                Vec::new()
            }
        }
        KeyCode::Enter => {
            let Some(task) = selected_task(state) else {
                return vec![];
            };
            let pending = task
                .pending
                .iter()
                .find(|item| !item.state.is_terminal())
                .map(|item| item.session_id.clone());
            if let Some(session_id) = pending.or(task.execution_session_id) {
                state.active_screen = Screen::Conversation;
                state.screen_scroll = 0;
                return vec![Effect::Send(ClientCommand::OpenSessionFor {
                    requester_session_id: state.session_id.clone(),
                    session_id,
                })];
            }
            state.bot_tasks.notice = Some(
                tr(
                    state,
                    "No bound session or pending request",
                    "尚无关联会话或待处理事项",
                )
                .into(),
            );
            vec![]
        }
        KeyCode::Char(op @ ('n' | 'e' | 'v' | 'a' | 'W'))
            if state.bot_tasks.action_query.is_none() =>
        {
            let (mode, task) = if op == 'n' {
                (
                    TaskDialog::Create {
                        request_id: CommandId::generate(),
                    },
                    None,
                )
            } else {
                let Some(task) = selected_task(state) else {
                    return vec![];
                };
                let mode = if op == 'W' {
                    TaskDialog::Dispatch {
                        request_id: CommandId::generate(),
                        confirming: false,
                    }
                } else if op == 'e' {
                    TaskDialog::Edit
                } else {
                    TaskDialog::Verify { manual: op == 'a' }
                };
                (mode, Some(task))
            };
            state.bot_tasks.list_query = None;
            state.bot_tasks.form = Some(TaskForm::new(mode, task));
            state.bot_tasks.error = None;
            state.bot_tasks.notice = None;
            vec![]
        }
        KeyCode::Char('w') => {
            let bot_ref = state.bot_tasks.bot_ref.clone();
            open_workers(state, bot_ref, None)
        }
        KeyCode::Char('s') => {
            let Some(task) = selected_task(state) else {
                return Vec::new();
            };
            if state.bot_tasks.action_query.is_some() {
                return Vec::new();
            }
            let bind_home = task.execution_session_id.is_none()
                && task
                    .acceptance
                    .iter()
                    .any(|item| matches!(item.check, Some(BotTaskCheck::WorkspaceFile { .. })));
            if bind_home && matches!(task.state, BotTaskState::Planned | BotTaskState::Working) {
                state.bot_tasks.pending_start = Some((task.id, task.version));
                let request = BotRequest::OpenChat {
                    bot_ref: state.bot_tasks.bot_ref.clone(),
                    session_id: None,
                    new_session: false,
                    placement: leveler_client_protocol::bot::BotSessionPlacement::Default,
                    request_id: Some(CommandId::generate()),
                };
                return vec![tasks_action_effect(state, request)];
            }
            if task.state != BotTaskState::Planned {
                state.bot_tasks.notice = Some(format!(
                    "{} {}",
                    tr(state, "Task cannot be started:", "当前状态无法开始："),
                    task_label(state, task.state)
                ));
                return Vec::new();
            }
            let request = BotRequest::TaskStart {
                bot_ref: state.bot_tasks.bot_ref.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                session_id: None,
            };
            vec![tasks_action_effect(state, request)]
        }
        KeyCode::Char('c') => {
            if let Some(task) = selected_task(state) {
                if state.bot_tasks.action_query.is_some() {
                    return Vec::new();
                }
                if task.state.is_terminal() {
                    state.bot_tasks.notice = Some(format!(
                        "{} {}",
                        tr(state, "Task is already closed:", "任务已结束:"),
                        task_label(state, task.state)
                    ));
                    return Vec::new();
                }
                // A delayed refresh must not change the target being confirmed.
                state.bot_tasks.list_query = None;
                state.bot_tasks.confirm_cancel = true;
            }
            Vec::new()
        }
        KeyCode::Char('u') => {
            let Some(task) = selected_task(state) else {
                return Vec::new();
            };
            if state.bot_tasks.action_query.is_some() {
                return Vec::new();
            }
            if !matches!(task.state, BotTaskState::Done | BotTaskState::Failed) {
                state.bot_tasks.notice = Some(format!(
                    "{} {}",
                    tr(
                        state,
                        "Only done or failed tasks can reopen:",
                        "只有完成或失败的任务可以重开，当前状态："
                    ),
                    task_label(state, task.state)
                ));
                return Vec::new();
            }
            let request = BotRequest::TaskReopen {
                bot_ref: state.bot_tasks.bot_ref.clone(),
                task_id: task.id.clone(),
                expected_version: task.version,
                reason: Some("reopened from TUI".into()),
            };
            vec![tasks_action_effect(state, request)]
        }
        _ => Vec::new(),
    }
}

pub fn handle_workers_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if let Some(prompt) = state.bot_workers.continue_prompt.as_mut() {
        match key.code {
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                prompt.text.push(c);
            }
            KeyCode::Backspace => {
                prompt.text.pop();
            }
            KeyCode::Enter => {
                let prompt = state.bot_workers.continue_prompt.take().unwrap();
                let content = prompt.text.trim().to_owned();
                if content.is_empty() {
                    state.bot_workers.error = Some(
                        tr(state, "Continuation text is empty", "继续内容不能为空").to_owned(),
                    );
                    return Vec::new();
                }
                if state.bot_workers.action_query.is_some() {
                    state.bot_workers.error = Some(
                        tr(
                            state,
                            "A Worker action is already in flight",
                            "已有 Worker 操作在途",
                        )
                        .to_owned(),
                    );
                    return Vec::new();
                }
                let request = BotRequest::WorkerContinue {
                    bot_ref: state.bot_workers.bot_ref.clone(),
                    worker_id: prompt.worker_id,
                    request_id: Some(CommandId::generate()),
                    content,
                };
                state.bot_workers.error = None;
                return vec![workers_action_effect(state, request)];
            }
            KeyCode::Esc => {
                state.bot_workers.continue_prompt = None;
            }
            _ => {}
        }
        return Vec::new();
    }
    if state.bot_workers.confirm_cancel {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                state.bot_workers.confirm_cancel = false;
                let Some(worker) = selected_worker(state) else {
                    return Vec::new();
                };
                if state.bot_workers.action_query.is_some() {
                    return Vec::new();
                }
                let request = BotRequest::WorkerCancel {
                    bot_ref: state.bot_workers.bot_ref.clone(),
                    worker_id: worker.id,
                    request_id: Some(CommandId::generate()),
                };
                return vec![workers_action_effect(state, request)];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bot_workers.confirm_cancel = false;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if state.bot_workers.confirm_cleanup {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                state.bot_workers.confirm_cleanup = false;
                let Some(worker) = selected_worker(state) else {
                    return Vec::new();
                };
                if state.bot_workers.action_query.is_some() {
                    return Vec::new();
                }
                let request = BotRequest::WorkerCleanup {
                    bot_ref: state.bot_workers.bot_ref.clone(),
                    worker_id: worker.id,
                    discard_changes: false,
                    expected_version: Some(worker.version),
                };
                return vec![workers_action_effect(state, request)];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bot_workers.confirm_cleanup = false;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    match key.code {
        KeyCode::Esc => {
            state.active_screen = state.bot_workers.back;
            state.screen_scroll = state.bot_workers.back_scroll;
            Vec::new()
        }
        KeyCode::PageDown | KeyCode::PageUp | KeyCode::Home | KeyCode::End => {
            scroll_details(state, key.code);
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.screen_scroll = 0;
            state.bot_workers.notice = None;
            state.bot_workers.selected = state.bot_workers.selected.saturating_sub(1);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.screen_scroll = 0;
            state.bot_workers.notice = None;
            if state.bot_workers.selected + 1 < state.bot_workers.workers.len() {
                state.bot_workers.selected += 1;
            }
            Vec::new()
        }
        KeyCode::Char('r') => {
            state.bot_workers.error = None;
            if state.bot_workers.list_query.is_none() && state.bot_workers.action_query.is_none() {
                vec![workers_list_effect(state)]
            } else {
                Vec::new()
            }
        }
        KeyCode::Enter | KeyCode::Char('o') => {
            let Some(worker) = selected_worker(state) else {
                return Vec::new();
            };
            let Some(session) = worker.session_id else {
                state.bot_workers.notice = Some(
                    tr(
                        state,
                        "This Worker has no Runtime session yet",
                        "该 Worker 尚无 Runtime 会话",
                    )
                    .to_owned(),
                );
                return Vec::new();
            };
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
            vec![Effect::Send(ClientCommand::OpenSessionFor {
                requester_session_id: state.session_id.clone(),
                session_id: session,
            })]
        }
        KeyCode::Char('c') => {
            if let Some(worker) = selected_worker(state) {
                if state.bot_workers.action_query.is_some() {
                    return Vec::new();
                }
                if !worker.state.is_active() {
                    state.bot_workers.notice = Some(format!(
                        "{} {}",
                        tr(state, "Worker is already settled:", "Worker 已结束:"),
                        worker_label(state, worker.state)
                    ));
                    return Vec::new();
                }
                state.bot_workers.list_query = None;
                state.bot_workers.confirm_cancel = true;
            }
            Vec::new()
        }
        KeyCode::Char('t') => {
            let Some(worker) = selected_worker(state) else {
                return Vec::new();
            };
            if state.bot_workers.action_query.is_some() {
                return Vec::new();
            }
            let release = worker.controlled_by != "bot";
            let request = BotRequest::WorkerTakeover {
                bot_ref: state.bot_workers.bot_ref.clone(),
                worker_id: worker.id.clone(),
                release,
                expected_version: Some(worker.version),
            };
            vec![workers_action_effect(state, request)]
        }
        KeyCode::Char('m') => {
            if let Some(worker) = selected_worker(state) {
                if worker.state.is_active() {
                    state.bot_workers.notice = Some(
                        tr(
                            state,
                            "Worker is still active; wait, cancel or steer it in its session",
                            "Worker 仍在运行；请等待、取消，或进入会话调整指令",
                        )
                        .to_owned(),
                    );
                    return Vec::new();
                }
                if worker.dismissed {
                    state.bot_workers.notice = Some(
                        tr(
                            state,
                            "A dismissed Worker cannot be continued",
                            "已撤下的 Worker 不能继续",
                        )
                        .to_owned(),
                    );
                    return Vec::new();
                }
                if state.bot_workers.action_query.is_some() {
                    return vec![];
                }
                state.bot_workers.list_query = None;
                state.bot_workers.continue_prompt = Some(ContinuePrompt {
                    worker_id: worker.id,
                    text: String::new(),
                });
            }
            Vec::new()
        }
        KeyCode::Char('x') => {
            if let Some(worker) = selected_worker(state) {
                if state.bot_workers.action_query.is_some() {
                    return Vec::new();
                }
                if worker.state.is_active() {
                    state.bot_workers.notice = Some(
                        tr(
                            state,
                            "Cancel and settle the Worker before releasing its workspace",
                            "请先取消并等待 Worker 结束，再释放工作空间",
                        )
                        .to_owned(),
                    );
                    return Vec::new();
                }
                state.bot_workers.list_query = None;
                state.bot_workers.confirm_cleanup = true;
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn upsert_task(state: &mut AppState, task: BotTaskView) {
    if let Some(existing) = state
        .bot_tasks
        .tasks
        .iter_mut()
        .find(|existing| existing.id == task.id)
    {
        *existing = task;
    } else {
        // Select newly created or directly opened tasks. Updating a known
        // task must not undo navigation while its action was in flight.
        state.bot_tasks.tasks.insert(0, task);
        state.bot_tasks.selected = 0;
        if state.active_screen == Screen::BotTasks {
            state.screen_scroll = 0;
        }
    }
}

fn upsert_worker(state: &mut AppState, worker: BotWorkerView) {
    if let Some(existing) = state
        .bot_workers
        .workers
        .iter_mut()
        .find(|existing| existing.id == worker.id)
    {
        *existing = worker;
    } else {
        state.bot_workers.workers.insert(0, worker);
    }
    if state.bot_workers.workers.is_empty() {
        state.bot_workers.selected = 0;
    } else {
        state.bot_workers.selected = state
            .bot_workers
            .selected
            .min(state.bot_workers.workers.len() - 1);
    }
}

fn error_text(response: &BotResponse) -> Option<String> {
    match response {
        BotResponse::Error {
            code,
            message,
            current_version,
            ..
        } => {
            let mut text = format!("{code}: {message}");
            if let Some(version) = current_version {
                text.push_str(&format!(" (current version {version})"));
            }
            Some(text)
        }
        _ => None,
    }
}

/// Apply a `ManageBots` response to the task/worker pages. Returns whether
/// the response belonged to one of their queries.
pub fn apply_response(
    state: &mut AppState,
    requester_session_id: &SessionId,
    query_id: &CommandId,
    response: &BotResponse,
) -> bool {
    let tasks_ours = state.bot_tasks.list_query.as_ref() == Some(query_id)
        || state.bot_tasks.action_query.as_ref() == Some(query_id);
    if tasks_ours {
        if requester_session_id != &state.session_id {
            if state.bot_tasks.list_query.as_ref() == Some(query_id) {
                state.bot_tasks.list_query = None;
            }
            if state.bot_tasks.action_query.as_ref() == Some(query_id) {
                state.bot_tasks.action_query = None;
            }
            return true;
        }
        if let Some(text) = error_text(response) {
            if state.bot_tasks.list_query.as_ref() == Some(query_id) {
                state.bot_tasks.list_query = None;
            }
            if state.bot_tasks.action_query.as_ref() == Some(query_id) {
                state.bot_tasks.action_query = None;
            }
            state.bot_tasks.pending_start = None;
            state.bot_tasks.error = Some(text.clone());
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: text,
            });
            return true;
        }
        match response {
            BotResponse::Chat {
                session_id, bot_id, ..
            } if state.bot_tasks.action_query.as_ref() == Some(query_id) => {
                state.bot_tasks.action_query = None;
                if let Some((task_id, expected_version)) = state.bot_tasks.pending_start.take() {
                    state.bot_tasks.ready_start = Some(BotRequest::TaskStart {
                        bot_ref: bot_id.to_string(),
                        task_id,
                        expected_version,
                        session_id: Some(session_id.clone()),
                    });
                }
            }
            BotResponse::Tasks { tasks } => {
                if state.bot_tasks.list_query.as_ref() == Some(query_id) {
                    let page = &mut state.bot_tasks;
                    page.selected = page
                        .tasks
                        .get(page.selected)
                        .and_then(|old| tasks.iter().position(|t| t.id == old.id))
                        .unwrap_or_default();
                    page.tasks = tasks.clone();
                    state.bot_tasks.list_query = None;
                    state.bot_tasks.last_refresh = Some(Instant::now());
                    state.bot_tasks.error = None;
                }
            }
            BotResponse::Worker { worker }
                if state.bot_tasks.action_query.as_ref() == Some(query_id) =>
            {
                state.bot_tasks.action_query = None;
                state.bot_tasks.form = None;
                state.bot_tasks.error = None;
                state.bot_tasks.notice = Some(format!(
                    "{} {}",
                    worker.title,
                    worker_label(state, worker.state)
                ));
                state.bot_tasks.last_refresh = None;
            }
            BotResponse::Task { task } => {
                if state.bot_tasks.action_query.as_ref() == Some(query_id) {
                    state.bot_tasks.form = None;
                    upsert_task(state, (**task).clone());
                    state.bot_tasks.action_query = None;
                    state.bot_tasks.error = None;
                    state.bot_tasks.notice = None;
                }
            }
            _ => {}
        }
        return true;
    }
    let workers_ours = state.bot_workers.list_query.as_ref() == Some(query_id)
        || state.bot_workers.action_query.as_ref() == Some(query_id);
    if workers_ours {
        if requester_session_id != &state.session_id {
            if state.bot_workers.list_query.as_ref() == Some(query_id) {
                state.bot_workers.list_query = None;
            }
            if state.bot_workers.action_query.as_ref() == Some(query_id) {
                state.bot_workers.action_query = None;
            }
            return true;
        }
        if let Some(text) = error_text(response) {
            if state.bot_workers.list_query.as_ref() == Some(query_id) {
                state.bot_workers.list_query = None;
            }
            if state.bot_workers.action_query.as_ref() == Some(query_id) {
                state.bot_workers.action_query = None;
            }
            state.bot_workers.error = Some(text.clone());
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: text,
            });
            return true;
        }
        match response {
            BotResponse::Workers { workers } => {
                if state.bot_workers.list_query.as_ref() == Some(query_id) {
                    let page = &mut state.bot_workers;
                    page.selected = page
                        .workers
                        .get(page.selected)
                        .and_then(|old| workers.iter().position(|w| w.id == old.id))
                        .unwrap_or_default();
                    page.workers = workers.clone();
                    state.bot_workers.list_query = None;
                    state.bot_workers.last_refresh = Some(Instant::now());
                    state.bot_workers.error = None;
                }
            }
            BotResponse::Worker { worker } => {
                if state.bot_workers.action_query.as_ref() == Some(query_id) {
                    upsert_worker(state, (**worker).clone());
                    state.bot_workers.action_query = None;
                    state.bot_workers.error = None;
                    state.bot_workers.notice = None;
                }
            }
            _ => {}
        }
        return true;
    }
    false
}

pub fn tail_queries(state: &mut AppState, now: Instant) -> Vec<Effect> {
    let mut effects = Vec::new();
    if let Some(request) = state.bot_tasks.ready_start.take() {
        effects.push(tasks_action_effect(state, request));
    }
    if state.active_screen == Screen::BotTasks
        && state.bot_tasks.form.is_none()
        && !state.bot_tasks.confirm_cancel
        && state.bot_tasks.list_query.is_none()
        && state.bot_tasks.action_query.is_none()
        && state
            .bot_tasks
            .last_refresh
            .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL)
    {
        effects.push(tasks_list_effect(state));
    }
    if state.active_screen == Screen::BotWorkers
        && state.bot_workers.continue_prompt.is_none()
        && !state.bot_workers.confirm_cancel
        && !state.bot_workers.confirm_cleanup
        && state.bot_workers.list_query.is_none()
        && state.bot_workers.action_query.is_none()
        && state
            .bot_workers
            .last_refresh
            .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL)
    {
        effects.push(workers_list_effect(state));
    }
    effects
}

pub fn observe_failure(state: &mut AppState, message: Option<&str>) {
    let text = message.map(str::to_string).unwrap_or_else(|| {
        tr(
            state,
            "Bot task/Worker request outcome is unknown",
            "Bot 任务/Worker 请求结果未知",
        )
        .to_owned()
    });
    if state.active_screen == Screen::BotTasks {
        state.bot_tasks.list_query = None;
        state.bot_tasks.action_query = None;
        state.bot_tasks.pending_start = None;
        state.bot_tasks.ready_start = None;
        state.bot_tasks.error = Some(text.clone());
    }
    if state.active_screen == Screen::BotWorkers {
        state.bot_workers.list_query = None;
        state.bot_workers.action_query = None;
        state.bot_workers.error = Some(text.clone());
    }
    state.notification = Some(Notification {
        level: leveler_client_protocol::NotificationLevel::Error,
        message: text,
    });
}

pub(crate) fn task_label(state: &AppState, value: BotTaskState) -> &'static str {
    use BotTaskState::*;
    match value {
        Planned => tr(state, "Planned", "计划中"),
        Working => tr(state, "Working", "执行中"),
        Waiting => tr(state, "Waiting", "等待中"),
        NeedsUser => tr(state, "Needs You", "需要处理"),
        Blocked => tr(state, "Blocked", "已阻塞"),
        Done => tr(state, "Done", "已完成"),
        Failed => tr(state, "Failed", "已失败"),
        Cancelled => tr(state, "Cancelled", "已取消"),
        Cancelling => tr(state, "Cancelling", "取消中"),
    }
}
pub(crate) fn worker_label(state: &AppState, value: BotWorkerState) -> &'static str {
    use BotWorkerState::*;
    match value {
        Created => tr(state, "Created", "已创建"),
        Preparing => tr(state, "Preparing", "准备中"),
        Running => tr(state, "Running", "运行中"),
        WaitingUser => tr(state, "Needs You", "需要处理"),
        Completed => tr(state, "Finished", "已执行"),
        Failed => tr(state, "Failed", "已失败"),
        Cancelled => tr(state, "Cancelled", "已取消"),
        Interrupted => tr(state, "Interrupted", "已中断"),
        Unknown => tr(state, "Unknown", "状态未知"),
    }
}

pub(crate) fn bot_name(state: &AppState, id: &str) -> String {
    if let Some(bot) = state.bots.list.iter().find(|b| b.id.as_str() == id) {
        if state
            .bots
            .list
            .iter()
            .any(|b| b.name == bot.name && b.id != bot.id)
        {
            return format!("{} · {id}", bot.name);
        }
        return bot.name.clone();
    }
    state
        .session_identity
        .as_ref()
        .filter(|identity| identity.kind == "bot" && identity.id == id && !identity.name.is_empty())
        .map_or_else(|| id.into(), |identity| identity.name.clone())
}

fn current_result(worker: &BotWorkerView) -> Option<&BotWorkerResultView> {
    worker.result.as_deref().filter(|result| {
        result.worker_id == worker.id
            && result.task_id == worker.task_id
            && result.attempt == worker.attempt
    })
}

fn task_detail_lines(
    state: &AppState,
    task: &BotTaskView,
    theme: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    let short_title = truncate_display(&task.title, 60);
    let mut lines = vec![Line::styled(
        format!("{} · {short_title}", task_label(state, task.state)),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )];
    if task.state == BotTaskState::Planned {
        lines.push(Line::from(tr(
            state,
            "s Start this task · e Edit instructions",
            "按 s 开始任务，按 e 编辑任务说明",
        )));
    }
    // The first live request is also the destination used by Enter.
    for (index, item) in task
        .pending
        .iter()
        .filter(|i| !i.state.is_terminal())
        .enumerate()
    {
        let kind = match item.kind {
            BotInteractionKind::Approval => tr(state, "Approval", "审批"),
            BotInteractionKind::Clarification => tr(state, "Clarification", "澄清"),
        };
        let key = if index == 0 { "Enter · " } else { "" };
        lines.push(Line::styled(
            format!("{key}{kind} · {}", item.session_id),
            Style::default().fg(theme.status.warning),
        ));
        lines.push(Line::from(format!(
            "{} · {}",
            bot_name(state, item.bot_id.as_str()),
            item.summary
        )));
    }
    if let Some(session) = &task.execution_session_id {
        lines.push(Line::from(format!(
            "{} · {session}",
            tr(state, "Execution session", "执行会话")
        )));
    }
    if let Some(reason) = &task.reason {
        lines.push(Line::from(format!(
            "{} · {reason}",
            tr(state, "Reason", "原因")
        )));
    }
    if let Some(blockers) = &task.completion_blockers {
        for reason in blockers {
            lines.push(Line::styled(
                format!("{} · {reason}", tr(state, "Blocked", "未满足")),
                Style::default().fg(theme.status.warning),
            ));
        }
    }
    if task.state == BotTaskState::Done {
        // A Worker digest or manual acceptance alone cannot prove a project file.
        let mut paths = std::collections::BTreeSet::new();
        if let Some(completion) = &task.completion {
            let method = if completion.user_acceptance {
                tr(state, "Accepted by user", "人工验收")
            } else {
                tr(state, "Accepted", "已验收")
            };
            lines.push(Line::from(format!(
                "{method} · {} · {}",
                completion.completed_by, completion.completed_at
            )));
            for item in &completion.evidence {
                if item.kind == "workspace_file"
                    && item.verified
                    && let Some(path) = item.path.as_ref().filter(|p| !p.is_empty())
                {
                    paths.insert(path);
                }
            }
            for item in &task.acceptance {
                if let Some(BotTaskCheck::WorkspaceFile { path, .. }) = &item.check
                    && !path.is_empty()
                    && completion
                        .checks
                        .iter()
                        .any(|c| c.id == item.id && c.passed)
                {
                    paths.insert(path);
                }
            }
        }
        if paths.is_empty() {
            lines.push(Line::from(tr(
                state,
                "No confirmed main project files",
                "主项目暂无已确认文件",
            )));
        }
        for path in paths {
            lines.push(Line::from(format!(
                "{} · {path}",
                tr(state, "Main project verified", "主项目已核验")
            )));
        }
    }
    if task.title != short_title {
        lines.push(Line::from(task.title.clone()));
    }
    if !task.description.is_empty() {
        lines.push(Line::from(task.description.clone()));
    }
    if !task.acceptance.is_empty() {
        lines.push(Line::styled(
            tr(state, "Acceptance criteria", "验收要求"),
            Style::default().fg(theme.text.muted),
        ));
        for item in &task.acceptance {
            let who = |id: &Option<BotWorkerId>| {
                id.as_ref().map_or_else(
                    || tr(state, "any Worker", "任一 Worker").to_string(),
                    |id| {
                        task.workers
                            .iter()
                            .find(|w| w.id == *id)
                            .map_or_else(|| id.to_string(), |w| w.title.clone())
                    },
                )
            };
            let check = match &item.check {
                Some(BotTaskCheck::WorkerCompleted { worker_id }) => format!(
                    "{} · {}",
                    tr(state, "Require execution", "要求执行结束"),
                    who(worker_id)
                ),
                Some(BotTaskCheck::DeliverableFile {
                    worker_id,
                    path,
                    min_bytes,
                }) => format!("{} · {path} ≥ {min_bytes} B", who(worker_id)),
                Some(BotTaskCheck::VerificationPassed { worker_id, command }) => format!(
                    "{} · {} {}",
                    tr(state, "Require verification", "要求验证通过"),
                    who(worker_id),
                    command.as_deref().unwrap_or_default()
                ),
                Some(BotTaskCheck::WorkspaceFile { path, min_bytes }) => format!(
                    "{} · {path} ≥ {min_bytes} B",
                    tr(state, "Main project", "主项目")
                ),
                Some(BotTaskCheck::Manual { .. }) | None => {
                    tr(state, "Manual acceptance", "人工验收").into()
                }
            };
            lines.push(Line::from(format!("• {} · {check}", item.description)));
        }
    }
    if let Some(completion) = &task.completion {
        for check in &completion.checks {
            lines.push(Line::from(format!(
                "{} {} · {}",
                if check.passed { "✓" } else { "✗" },
                check.description,
                check.detail
            )));
        }
        for item in &completion.evidence {
            let status = if item.verified {
                tr(state, "Verified", "已核验")
            } else {
                tr(state, "Unverified", "未核验")
            };
            let scope = if item.kind == "workspace_file" {
                tr(state, "Main project", "主项目")
            } else {
                tr(state, "Execution", "执行记录")
            };
            lines.push(Line::from(format!("{scope} · {status} · {}", item.detail)));
            if let Some(path) = &item.path {
                lines.push(Line::from(format!(
                    "{path} · {} B · SHA-256 {}",
                    item.size_bytes
                        .map_or_else(|| "-".into(), |n| n.to_string()),
                    item.sha256.as_deref().unwrap_or("-")
                )));
            }
        }
    }
    if !task.workers.is_empty() {
        lines.push(Line::styled(
            format!("w · Worker × {}", task.workers.len()),
            Style::default().fg(theme.text.muted),
        ));
        for worker in &task.workers {
            lines.push(Line::from(format!(
                "{} · {} · #{}",
                worker_label(state, worker.state),
                worker.title,
                worker.attempt
            )));
            if let Some(id) = state.bots.handoff_recipient(worker.id.as_str()) {
                lines.push(Line::from(format!(
                    "{} · {}",
                    tr(state, "Assigned to", "交给"),
                    bot_name(state, id)
                )));
            }
            if let Some(result) = current_result(worker) {
                lines.extend(worker_result_lines(state, result));
            }
        }
    }
    for item in task.pending.iter().filter(|i| i.state.is_terminal()) {
        lines.push(Line::from(format!(
            "{} · {} · {}",
            crate::bots::interaction_label(state, item.state),
            item.summary,
            item.session_id
        )));
    }
    let metadata = Style::default().fg(theme.text.muted);
    lines.push(Line::default());
    lines.push(Line::styled(
        format!(
            "{} · {} · {}",
            tr(state, "Created", "创建"),
            task.created_at,
            task.created_by
        ),
        metadata,
    ));
    lines.push(Line::styled(
        format!("{} · v{}", task.id, task.version),
        metadata,
    ));
    if let Some(path) = &task.workspace {
        lines.push(Line::styled(
            format!("{} · {path}", tr(state, "Project", "项目")),
            metadata,
        ));
    }
    lines
}

fn verification_label(state: &AppState, value: Option<&str>) -> &'static str {
    match value {
        Some("verified") => tr(state, "Verified at completion", "本次验证通过"),
        Some("reported") => tr(state, "Reported only", "仅提交报告"),
        Some("unverified") => tr(state, "Unverified", "未验证"),
        _ => tr(state, "No report", "暂无记录"),
    }
}

fn worker_result_lines(state: &AppState, result: &BotWorkerResultView) -> Vec<Line<'static>> {
    let report = result.verification.as_ref();
    let status = verification_label(state, report.and_then(|r| r["status"].as_str()));
    let mut lines = vec![Line::from(format!(
        "{} · {status}",
        tr(state, "Verification", "验证")
    ))];
    if let Some(records) = report.and_then(|r| r["records"].as_array()) {
        for record in records {
            let mut text = record["command"]
                .as_str()
                .or_else(|| record["requirement_text"].as_str())
                .unwrap_or_else(|| tr(state, "Requirement", "验收项"))
                .to_owned();
            if let Some(value) = record["state"].as_str() {
                text.push_str(&format!(" · {}", verification_label(state, Some(value))));
            }
            if let Some(code) = record["exit_code"].as_i64() {
                text.push_str(&format!(" · {} {code}", tr(state, "exit", "退出码")));
            }
            lines.push(Line::from(text));
            if let Some(detail) = record["detail"].as_str() {
                lines.push(Line::from(detail.to_owned()));
            }
        }
    }
    for message in [
        result.error.as_ref(),
        result.reason.as_ref(),
        result.workspace_error.as_ref(),
    ]
    .into_iter()
    .flatten()
    .chain(&result.warnings)
    {
        lines.push(Line::styled(
            message.clone(),
            Style::default().fg(state.theme.status.warning),
        ));
    }
    if !result.modified_files.is_empty() {
        lines.push(Line::from(format!(
            "{}: {}",
            tr(state, "modified", "变更"),
            result.modified_files.join(", ")
        )));
    }
    for (path, hash) in &result.delivery_sha256 {
        lines.push(Line::from(format!(
            "{} · {path} · SHA-256 {hash}",
            tr(state, "Worker file", "Worker 文件")
        )));
    }
    if let Some(summary) = &result.summary {
        lines.push(Line::from(format!(
            "{} · {summary}",
            tr(state, "Worker report", "Worker 自述")
        )));
    }
    lines.push(Line::from(format!(
        "{} · {}",
        tr(state, "Outcome", "执行结果"),
        result.outcome
    )));
    if !result.commits.is_empty() {
        lines.push(Line::from(format!(
            "{} · {}",
            tr(state, "Commits", "提交"),
            result.commits.join(", ")
        )));
    }
    if let Some(head) = &result.head_commit {
        lines.push(Line::from(format!("HEAD {head}")));
    }
    if let Some(dirty) = result.workspace_dirty {
        lines.push(Line::from(if dirty {
            tr(state, "Uncommitted changes", "有未提交修改")
        } else {
            tr(state, "Clean at settlement", "结算时工作区干净")
        }));
    }
    lines
}

fn worker_detail_lines(
    state: &AppState,
    worker: &BotWorkerView,
    theme: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    let short_title = truncate_display(&worker.title, 60);
    let mut lines = vec![Line::styled(
        format!(
            "{} · #{} · {short_title}",
            worker_label(state, worker.state),
            worker.attempt
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(id) = state.bots.handoff_recipient(worker.id.as_str()) {
        lines.push(Line::from(format!(
            "{} · {}",
            tr(state, "Assigned to", "交给"),
            bot_name(state, id)
        )));
    }
    if worker.pending_count > 0 {
        lines.push(Line::from(Span::styled(
            format!(
                "{}: {}",
                tr(state, "Pending approvals/questions", "待处理审批/提问"),
                worker.pending_count
            ),
            Style::default().fg(theme.status.warning),
        )));
    }
    if worker.cancel_requested {
        lines.push(Line::from(format!(
            "{}: {}",
            tr(state, "Cancellation requested", "已请求取消"),
            worker.cancel_reason.as_deref().unwrap_or("-")
        )));
    }
    if worker.dismissed {
        lines.push(Line::from(format!(
            "{}: {}",
            tr(state, "Dismissed", "已撤下"),
            worker.dismissed_reason.as_deref().unwrap_or("-")
        )));
    }
    if let Some(session) = &worker.session_id {
        lines.push(Line::from(format!(
            "Enter · {} · {session}",
            tr(state, "Session", "会话")
        )));
    } else {
        lines.push(Line::from(tr(state, "No bound session", "尚未绑定会话")));
    }
    lines.push(Line::from(format!(
        "{} · {}",
        tr(state, "Control", "控制权"),
        worker.controlled_by
    )));
    let scope = match worker.workspace.kind {
        BotWorkerWorkspaceKind::Shared => tr(state, "Shared", "共享工作区"),
        BotWorkerWorkspaceKind::Worktree => tr(state, "Isolated worktree", "独立工作树"),
        BotWorkerWorkspaceKind::Directory => tr(state, "Separate directory", "独立目录"),
    };
    lines.push(Line::from(format!("{scope} · {}", worker.workspace.state)));
    if let Some(result) = current_result(worker) {
        lines.push(Line::from(tr(
            state,
            "Check project delivery in the task",
            "主项目交付请查看所属任务",
        )));
        lines.extend(worker_result_lines(state, result));
    }
    lines.push(Line::from(worker.workspace.path.clone()));
    if let Some(branch) = &worker.workspace.branch {
        lines.push(Line::from(format!(
            "{} · {branch}",
            tr(state, "Branch", "分支")
        )));
    }
    if let Some(base) = &worker.workspace.base_commit {
        lines.push(Line::from(format!(
            "{} · {base}",
            tr(state, "Base", "基线")
        )));
    }
    lines.push(Line::from(format!(
        "{} · v{} · {} {}",
        worker.id,
        worker.version,
        tr(state, "Task", "所属任务"),
        worker.task_id
    )));
    lines.push(Line::from(format!(
        "{} · {} · {}",
        worker
            .model
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| tr(state, "Bot model", "Bot 模型").into()),
        worker.permission_mode.as_str(),
        if worker.read_only {
            tr(state, "Read only", "只读")
        } else {
            tr(state, "Bot permissions", "继承 Bot 权限")
        }
    )));
    if let Some(at) = &worker.taken_over_at {
        lines.push(Line::from(format!(
            "{} · {at}",
            tr(state, "Taken over", "接管时间")
        )));
    }
    for (label, usage) in [
        (tr(state, "Worker usage", "Worker 用量"), &worker.usage),
        (
            tr(state, "Attributed to run", "计入运行预算"),
            &worker.attributed_usage,
        ),
    ] {
        if let Some(u) = usage {
            lines.push(Line::from(format!(
                "{label} · {} {} · {} ↑ {} ↓ · {} {}",
                u.requests,
                tr(state, "requests", "次请求"),
                u.input_tokens,
                u.output_tokens,
                tr(state, "cached", "缓存"),
                u.cached_input_tokens
            )));
            if u.estimated_tokens > 0 || u.unmeasured_requests > 0 || u.unknown_requests > 0 {
                lines.push(Line::from(format!(
                    "{} · {} {} · {} {} · {} {}",
                    tr(state, "Usage incomplete", "用量不完整"),
                    u.estimated_tokens,
                    tr(state, "estimated tokens", "估算 Token"),
                    u.unmeasured_requests,
                    tr(state, "unmeasured requests", "未报告请求"),
                    u.unknown_requests,
                    tr(state, "unknown requests", "未知请求"),
                )));
            }
        }
    }
    if worker.title != short_title {
        lines.push(Line::from(worker.title.clone()));
    }
    if !worker.brief.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Brief", "任务说明"),
            Style::default().fg(theme.text.muted),
        )));
        lines.push(Line::from(worker.brief.clone()));
    }
    lines
}

pub fn render_tasks_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    render_page(frame, area, state, true);
}

pub fn render_workers_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    render_page(frame, area, state, false);
}

pub(crate) fn page_hint(state: &AppState, tasks: bool) -> &'static str {
    let task = state.bot_tasks.tasks.get(state.bot_tasks.selected);
    let worker = state.bot_workers.workers.get(state.bot_workers.selected);
    if tasks
        && matches!(
            state.bot_tasks.form.as_ref().map(|form| &form.mode),
            Some(TaskDialog::Dispatch {
                confirming: true,
                ..
            })
        )
    {
        tr(
            state,
            "y dispatch · PgUp/PgDn details · Esc edit",
            "y 确认派发 · PgUp/PgDn 详情 · Esc 返回编辑",
        )
    } else if tasks && state.bot_tasks.form.is_some() {
        tr(
            state,
            "Tab/↑↓ field · Enter submit · Esc cancel",
            "Tab/↑↓ 切换 · Enter 提交 · Esc 取消",
        )
    } else if (tasks && state.bot_tasks.confirm_cancel)
        || (!tasks && (state.bot_workers.confirm_cancel || state.bot_workers.confirm_cleanup))
    {
        tr(state, "y confirm · Esc cancel", "y 确认 · Esc 取消")
    } else if !tasks && state.bot_workers.continue_prompt.is_some() {
        tr(state, "Enter submit · Esc cancel", "Enter 提交 · Esc 取消")
    } else if tasks && state.bot_tasks.tasks.is_empty() {
        tr(
            state,
            "n new task · r refresh · Esc back",
            "n 新建任务 · r 刷新 · Esc 返回",
        )
    } else if !tasks && state.bot_workers.workers.is_empty() {
        tr(state, "r refresh · Esc back", "r 刷新 · Esc 返回")
    } else if tasks && task.is_some_and(|t| t.state == BotTaskState::Planned) {
        tr(
            state,
            "↑↓ select · s start · e edit · n new · w Workers · c cancel · PgUp/PgDn details · r refresh · Esc back",
            "↑↓ 选择 · s 开始 · e 编辑 · n 新建 · w Worker · c 取消 · PgUp/PgDn 详情 · r 刷新 · Esc 返回",
        )
    } else if tasks
        && task.is_some_and(|t| matches!(t.state, BotTaskState::Done | BotTaskState::Failed))
    {
        tr(
            state,
            "↑↓ select · Enter session · PgUp/PgDn details · w Workers · u reopen · n new · r refresh · Esc back",
            "↑↓ 选择 · Enter 会话 · PgUp/PgDn 详情 · w Worker · u 重开 · n 新建 · r 刷新 · Esc 返回",
        )
    } else if tasks {
        tr(
            state,
            "↑↓ select · Enter session · PgUp/PgDn details · w Workers · W dispatch · n new · e edit · v verify · a accept · c cancel · r refresh · Esc back",
            "↑↓ 选择 · Enter 会话 · PgUp/PgDn 详情 · w Worker · W 派发 · n 新建 · e 编辑 · v 核验 · a 人工验收 · c 取消 · r 刷新 · Esc 返回",
        )
    } else if worker.is_some_and(|w| w.state.is_active()) {
        tr(
            state,
            "↑↓ select · Enter session · PgUp/PgDn details · c cancel · t control · r refresh · Esc back",
            "↑↓ 选择 · Enter 会话 · PgUp/PgDn 详情 · c 取消 · t 切换控制权 · r 刷新 · Esc 返回",
        )
    } else {
        tr(
            state,
            "↑↓ select · Enter session · PgUp/PgDn details · m continue · t control · x release workspace · r refresh · Esc back",
            "↑↓ 选择 · Enter 会话 · PgUp/PgDn 详情 · m 继续 · t 切换控制权 · x 释放工作区 · r 刷新 · Esc 返回",
        )
    }
}

fn render_page(frame: &mut Frame, area: Rect, state: &mut AppState, tasks: bool) {
    let theme = state.theme.clone();
    let bot_ref = if tasks {
        state.bot_tasks.bot_ref.clone()
    } else {
        state.bot_workers.bot_ref.clone()
    };
    let page = crate::secondary::SecondaryPage {
        title: if tasks {
            tr(state, "Bot Tasks", "Bot 任务")
        } else {
            tr(state, "Bot Workers", "Bot Worker")
        },
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: page_hint(state, tasks),
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    if tasks && let Some(form) = state.bot_tasks.form.as_ref() {
        render_task_form(frame, body, state, form);
        return;
    }
    if tasks && state.bot_tasks.confirm_cancel {
        let title = selected_task(state)
            .map(|task| format!("{} — {}", task.id, task.title))
            .unwrap_or_default();
        let lines = vec![
            Line::from(Span::styled(
                tr(state, "Cancel this task?", "取消该任务？"),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(title),
            Line::from(tr(
                state,
                "Active Workers of this task will receive a Runtime cancellation request.",
                "该任务关联的活动 Worker 将收到 Runtime 取消请求。",
            )),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), body);
        return;
    }
    if !tasks && state.bot_workers.confirm_cancel {
        let title = selected_worker(state)
            .map(|worker| format!("{} — {}", worker.id, worker.title))
            .unwrap_or_default();
        let lines = vec![
            Line::from(Span::styled(
                tr(state, "Cancel this Worker?", "取消该 Worker？"),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(title),
            Line::from(tr(
                state,
                "The Runtime settles the Worker's active turn; other Workers are unaffected.",
                "Runtime 将结算该 Worker 的活跃回合；其他 Worker 不受影响。",
            )),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), body);
        return;
    }
    if !tasks && state.bot_workers.confirm_cleanup {
        let title = selected_worker(state)
            .map(|worker| format!("{} — {}", worker.id, worker.workspace.path))
            .unwrap_or_default();
        let lines = vec![
            Line::from(Span::styled(
                tr(
                    state,
                    "Release this Worker's workspace?",
                    "释放该 Worker 的工作空间？",
                ),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(title),
            Line::from(tr(
                state,
                "Uncommitted changes and unmerged commits block cleanup; user directories are never deleted.",
                "未提交修改或未合并提交会阻止清理；用户目录不会被删除。",
            )),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), body);
        return;
    }
    if !tasks && let Some(prompt) = state.bot_workers.continue_prompt.as_ref() {
        let [heading, input] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(body);
        let target = state
            .bot_workers
            .workers
            .iter()
            .find(|w| w.id == prompt.worker_id)
            .map_or(prompt.worker_id.as_str(), |w| w.title.as_str());
        let title = format!("{} · {target}", tr(state, "Continue Worker", "继续 Worker"));
        frame.render_widget(
            Paragraph::new(truncate_display(&title, heading.width.into())).style(
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD),
            ),
            heading,
        );
        let lines = wrap(&format!("> {}▌", prompt.text), body.width.into())
            .into_iter()
            .map(Line::from)
            .collect();
        crate::render::render_pane_at_offset(frame, input, lines, usize::MAX, &theme);
        return;
    }
    let (selected, count, loading, message) = if tasks {
        let page = &state.bot_tasks;
        (
            page.selected,
            page.tasks.len(),
            page.list_query.is_some() || page.action_query.is_some(),
            page.error.as_ref().or(page.notice.as_ref()),
        )
    } else {
        let page = &state.bot_workers;
        (
            page.selected,
            page.workers.len(),
            page.list_query.is_some() || page.action_query.is_some(),
            page.error.as_ref().or(page.notice.as_ref()),
        )
    };
    let mut header = format!("Bot · {}", bot_name(state, &bot_ref));
    let task_scope = state.bot_workers.task_id.as_ref().filter(|_| !tasks);
    if let Some(id) = task_scope {
        let title = state
            .bot_tasks
            .tasks
            .iter()
            .find(|t| t.id == *id)
            .map_or(id.as_str(), |t| t.title.as_str());
        header.push_str(&format!(" › {title}"));
    }
    let [heading, content] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(body);
    frame.render_widget(
        Paragraph::new(truncate_display(&header, body.width.into()))
            .style(Style::default().fg(theme.text.secondary)),
        heading,
    );
    if count == 0 {
        let text = if let Some(message) = message {
            message.as_str()
        } else if loading {
            tr(state, "Loading…", "正在读取…")
        } else if tasks {
            tr(
                state,
                "No tasks yet. Press n to create one.",
                "还没有任务，按 n 新建。",
            )
        } else if task_scope.is_some() {
            tr(
                state,
                "No Workers for this task. Esc to return, then W to dispatch.",
                "此任务还没有 Worker。按 Esc 返回任务页，再按 W 派发。",
            )
        } else {
            tr(
                state,
                "No Workers yet. Select a task in /bot-tasks and press W.",
                "还没有 Worker。在 /bot-tasks 选择任务，按 W 派发。",
            )
        };
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), content);
        return;
    }
    let [list, _, detail] = if content.width >= 56 {
        Layout::horizontal([
            Constraint::Percentage(36),
            Constraint::Length(2),
            Constraint::Min(1),
        ])
        .areas(content)
    } else {
        Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(content)
    };
    let mut rows = Vec::new();
    let mut focus = 0;
    for index in 0..count {
        let row = if tasks {
            let task = &state.bot_tasks.tasks[index];
            ListRow::new(task.title.clone()).description(format!(
                "{} · Worker × {}",
                task_label(state, task.state),
                task.workers.len()
            ))
        } else {
            let worker = &state.bot_workers.workers[index];
            let pending = if worker.pending_count > 0 { "! " } else { "" };
            ListRow::new(worker.title.clone()).description(format!(
                "{pending}{} · #{}",
                worker_label(state, worker.state),
                worker.attempt
            ))
        };
        let paint = RowPaint {
            selected: index == selected,
            focused: true,
            hovered: false,
        };
        rows.extend(list_row_lines(&row, paint, &theme, list.width.into()));
        if index == selected {
            focus = rows.len().saturating_sub(1);
        }
    }
    render_list_focused(frame, list, rows, focus, &theme);
    let mut lines = if tasks {
        state
            .bot_tasks
            .tasks
            .get(selected)
            .map(|task| task_detail_lines(state, task, &theme))
    } else {
        state
            .bot_workers
            .workers
            .get(selected)
            .map(|worker| worker_detail_lines(state, worker, &theme))
    }
    .unwrap_or_default();
    if let Some(message) = message {
        lines.insert(
            0,
            Line::styled(message.clone(), Style::default().fg(theme.status.warning)),
        );
    }
    let mut wrapped = Vec::new();
    for line in lines {
        let style = line
            .spans
            .first()
            .map_or(line.style, |span| line.style.patch(span.style));
        wrapped.extend(
            wrap(&line.to_string(), usize::from(detail.width.max(1)))
                .into_iter()
                .map(|row| Line::styled(row, style)),
        );
    }
    state.screen_scroll = state
        .screen_scroll
        .min(wrapped.len().saturating_sub(detail.height.into()));
    render_scrolled(frame, detail, state, wrapped);
}
