//! `/bot-tasks` and `/bot-workers` — Bot business tasks and persistent Worker
//! management over `ManageBots`. The pages are projections: they own no task
//! or Worker data, never write the Bot store directly, and submit only typed
//! `BotRequest` commands through the runtime.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use leveler_client_protocol::bot::{BotInteractionKind, BotRequest, BotResponse};
use leveler_client_protocol::bot_work::{
    BotTaskCheck, BotTaskState, BotTaskView, BotWorkerId, BotWorkerResultView, BotWorkerView,
};
use leveler_client_protocol::{ClientCommand, CommandId, SessionId};

use crate::action::Effect;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct BotTasksState {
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
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: tr(
                state,
                "Usage: /bot-tasks <bot name-or-id> (or open from /bots with t)",
                "用法: /bot-tasks <Bot 名称或 ID>（或在 /bots 页按 t 打开）",
            )
            .to_owned(),
        });
        return Vec::new();
    };
    open_tasks(state, bot_ref)
}

pub fn open_workers_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let Some(bot_ref) = bot_ref_from_command(state, command) else {
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: tr(
                state,
                "Usage: /bot-workers <bot name-or-id> (or open from /bots with w)",
                "用法: /bot-workers <Bot 名称或 ID>（或在 /bots 页按 w 打开）",
            )
            .to_owned(),
        });
        return Vec::new();
    };
    open_workers(state, bot_ref)
}

pub fn open_tasks_for_bot(state: &mut AppState, bot_ref: &str) -> Vec<Effect> {
    open_tasks(state, bot_ref.to_owned())
}

pub fn open_workers_for_bot(state: &mut AppState, bot_ref: &str) -> Vec<Effect> {
    open_workers(state, bot_ref.to_owned())
}

fn open_tasks(state: &mut AppState, bot_ref: String) -> Vec<Effect> {
    state.bot_tasks = BotTasksState {
        bot_ref,
        ..BotTasksState::default()
    };
    state.active_screen = Screen::BotTasks;
    state.screen_scroll = 0;
    state.bot_tasks.last_refresh = Some(Instant::now());
    vec![tasks_list_effect(state)]
}

fn open_workers(state: &mut AppState, bot_ref: String) -> Vec<Effect> {
    state.bot_workers = BotWorkersState {
        bot_ref,
        ..BotWorkersState::default()
    };
    state.active_screen = Screen::BotWorkers;
    state.screen_scroll = 0;
    state.bot_workers.last_refresh = Some(Instant::now());
    vec![workers_list_effect(state)]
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
            task_id: None,
            include_closed: true,
        }),
    })
}

fn workers_action_effect(state: &mut AppState, request: BotRequest) -> Effect {
    let query_id = CommandId::generate();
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

pub fn handle_tasks_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bot_tasks.confirm_cancel {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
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
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.bot_tasks.selected = state.bot_tasks.selected.saturating_sub(1);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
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
        KeyCode::Char('w') => {
            let bot_ref = state.bot_tasks.bot_ref.clone();
            open_workers(state, bot_ref)
        }
        KeyCode::Char('s') => {
            let Some(task) = selected_task(state) else {
                return Vec::new();
            };
            if state.bot_tasks.action_query.is_some() {
                return Vec::new();
            }
            if task.state != BotTaskState::Planned {
                state.bot_tasks.notice = Some(format!(
                    "{} {}",
                    tr(state, "Task is not Planned:", "任务不是 Planned 状态:"),
                    task.state.as_str()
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
                        task.state.as_str()
                    ));
                    return Vec::new();
                }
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
                        "Only a Done or Failed task can be reopened (state:",
                        "只有 Done 或 Failed 任务可以重新打开（当前:"
                    ),
                    task.state.as_str()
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
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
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
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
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
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.bot_workers.selected = state.bot_workers.selected.saturating_sub(1);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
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
                        worker.state.as_str()
                    ));
                    return Vec::new();
                }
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
                            "Worker 仍在运行；请等待、取消，或进入会话 steer",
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
                            "已 dismiss 的 Worker 不能继续",
                        )
                        .to_owned(),
                    );
                    return Vec::new();
                }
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
        state.bot_tasks.tasks.insert(0, task);
    }
    if state.bot_tasks.tasks.is_empty() {
        state.bot_tasks.selected = 0;
    } else {
        state.bot_tasks.selected = state
            .bot_tasks
            .selected
            .min(state.bot_tasks.tasks.len() - 1);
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
            state.bot_tasks.error = Some(text.clone());
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: text,
            });
            return true;
        }
        match response {
            BotResponse::Tasks { tasks } => {
                if state.bot_tasks.list_query.as_ref() == Some(query_id) {
                    state.bot_tasks.tasks = tasks.clone();
                    state.bot_tasks.selected = state
                        .bot_tasks
                        .selected
                        .min(state.bot_tasks.tasks.len().saturating_sub(1));
                    state.bot_tasks.list_query = None;
                    state.bot_tasks.last_refresh = Some(Instant::now());
                    state.bot_tasks.error = None;
                }
            }
            BotResponse::Task { task } => {
                if state.bot_tasks.action_query.as_ref() == Some(query_id) {
                    let summary = format!("{} {}", task.id, task.state.as_str());
                    upsert_task(state, (**task).clone());
                    state.bot_tasks.action_query = None;
                    state.bot_tasks.error = None;
                    state.bot_tasks.notice = Some(summary);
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
                    state.bot_workers.workers = workers.clone();
                    state.bot_workers.selected = state
                        .bot_workers
                        .selected
                        .min(state.bot_workers.workers.len().saturating_sub(1));
                    state.bot_workers.list_query = None;
                    state.bot_workers.last_refresh = Some(Instant::now());
                    state.bot_workers.error = None;
                }
            }
            BotResponse::Worker { worker } => {
                if state.bot_workers.action_query.as_ref() == Some(query_id) {
                    let summary = format!("{} {}", worker.id, worker.state.as_str());
                    upsert_worker(state, (**worker).clone());
                    state.bot_workers.action_query = None;
                    state.bot_workers.error = None;
                    state.bot_workers.notice = Some(summary);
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
    if state.active_screen == Screen::BotTasks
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

fn task_detail_lines(
    state: &AppState,
    task: &BotTaskView,
    theme: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "{}  [{} v{}]",
            task.title,
            task.state.as_str(),
            task.version
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!(
        "{}  ·  created {} by {}",
        task.id, task.created_at, task.created_by
    )));
    if let Some(reason) = &task.reason {
        lines.push(Line::from(format!("reason: {reason}")));
    }
    if !task.description.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Description", "任务说明"),
            Style::default().fg(theme.text.muted),
        )));
        lines.push(Line::from(task.description.clone()));
    }
    if !task.acceptance.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Acceptance", "验收要求"),
            Style::default().fg(theme.text.muted),
        )));
        for item in &task.acceptance {
            let check = match &item.check {
                Some(BotTaskCheck::WorkerCompleted { worker_id }) => {
                    format!("worker_completed {worker_id}")
                }
                Some(BotTaskCheck::DeliverableFile {
                    worker_id,
                    path,
                    min_bytes,
                }) => format!("file {path} in {worker_id} >= {min_bytes}B"),
                Some(BotTaskCheck::WorkspaceFile { path, min_bytes }) => {
                    format!("workspace file {path} >= {min_bytes}B")
                }
                Some(BotTaskCheck::Manual { .. }) | None => "manual / user acceptance".into(),
            };
            lines.push(Line::from(format!(
                "  [{}] {} — {check}",
                item.id, item.description
            )));
        }
    }
    if let Some(completion) = &task.completion {
        lines.push(Line::from(""));
        lines.push(Line::from(format!(
            "{}: {} at {} (user_acceptance={})",
            tr(state, "Completed", "已完成"),
            completion.completed_by,
            completion.completed_at,
            completion.user_acceptance
        )));
        for check in &completion.checks {
            lines.push(Line::from(format!(
                "  {} [{}] {}",
                if check.passed { "✓" } else { "✗" },
                check.id,
                check.detail
            )));
        }
        for item in &completion.evidence {
            lines.push(Line::from(format!("  · {} {}", item.kind, item.detail)));
        }
    }
    if !task.pending.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "{}: {}",
                tr(state, "Pending items", "待处理事项"),
                task.pending.len()
            ),
            Style::default().fg(theme.status.warning),
        )));
        for item in &task.pending {
            let kind = match item.kind {
                BotInteractionKind::Approval => tr(state, "approval", "审批"),
                BotInteractionKind::Clarification => tr(state, "question", "提问"),
            };
            lines.push(Line::from(format!(
                "  {kind} · {:?} · {} · {}",
                item.state, item.summary, item.session_id
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            "{} ({})",
            tr(state, "Workers", "关联 Workers"),
            task.workers.len()
        ),
        Style::default().fg(theme.text.muted),
    )));
    if task.workers.is_empty() {
        lines.push(Line::from(tr(state, "  (none yet)", "  （暂无）")));
    }
    for worker in &task.workers {
        lines.push(Line::from(format!(
            "  {} [{}] attempt {} · {}",
            worker.id,
            worker.state.as_str(),
            worker.attempt,
            worker.title
        )));
        if let Some(result) = &worker.result {
            lines.extend(worker_result_lines(state, result));
        }
    }
    lines
}

fn worker_result_lines(state: &AppState, result: &BotWorkerResultView) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(format!(
        "    result: {} outcome={} files={} commits={} dirty={:?}",
        result.state.as_str(),
        result.outcome,
        result.modified_files.len(),
        result.commits.len(),
        result.workspace_dirty
    )));
    if let Some(error) = &result.error {
        lines.push(Line::from(format!("    error: {error}")));
    }
    if let Some(summary) = &result.summary {
        let excerpt: String = summary.chars().take(240).collect();
        lines.push(Line::from(format!(
            "    {}: {}",
            tr(state, "summary", "摘要"),
            excerpt.replace('\n', " ")
        )));
    }
    if let Some(head) = &result.head_commit {
        lines.push(Line::from(format!(
            "    head {} (base {})",
            &head[..head.len().min(12)],
            result
                .base_commit
                .as_deref()
                .map(|base| &base[..base.len().min(12)])
                .unwrap_or("-")
        )));
    }
    lines
}

fn worker_detail_lines(
    state: &AppState,
    worker: &BotWorkerView,
    theme: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "{}  [{}]  attempt {}",
            worker.title,
            worker.state.as_str(),
            worker.attempt
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!(
        "{}  ·  task {}  ·  v{}",
        worker.id, worker.task_id, worker.version
    )));
    lines.push(Line::from(format!(
        "{}: {}",
        tr(state, "Control", "控制权"),
        worker.controlled_by
    )));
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
            tr(state, "Dismissed", "已 dismiss"),
            worker.dismissed_reason.as_deref().unwrap_or("-")
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(format!(
        "{}: {}",
        tr(state, "Session", "会话"),
        worker
            .session_id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "-".into())
    )));
    lines.push(Line::from(format!(
        "{}: {}  ·  {}  ·  read_only={}",
        tr(state, "Model", "模型"),
        worker
            .model
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "(default)".into()),
        worker.permission_mode.as_str(),
        worker.read_only
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        tr(state, "Workspace", "工作空间"),
        Style::default().fg(theme.text.muted),
    )));
    lines.push(Line::from(format!(
        "  {}  state={}",
        worker.workspace.path, worker.workspace.state
    )));
    lines.push(Line::from(format!(
        "  kind={} branch={} base={}",
        worker.workspace.kind.as_str(),
        worker.workspace.branch.as_deref().unwrap_or("-"),
        worker
            .workspace
            .base_commit
            .as_deref()
            .map(|base| &base[..base.len().min(12)])
            .unwrap_or("-")
    )));
    if !worker.brief.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Brief", "任务说明"),
            Style::default().fg(theme.text.muted),
        )));
        lines.push(Line::from(worker.brief.clone()));
    }
    if let Some(result) = &worker.result {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Latest result", "最近结果"),
            Style::default().fg(theme.text.muted),
        )));
        lines.extend(worker_result_lines(state, result));
        if !result.modified_files.is_empty() {
            lines.push(Line::from(format!(
                "    modified: {}",
                result.modified_files.join(", ")
            )));
        }
        if !result.commits.is_empty() {
            lines.push(Line::from(format!(
                "    commits: {}",
                result
                    .commits
                    .iter()
                    .map(|commit| &commit[..commit.len().min(10)])
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    lines
}

pub fn render_tasks_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    render_page(frame, area, state, true);
}

pub fn render_workers_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    render_page(frame, area, state, false);
}

fn render_page(frame: &mut Frame, area: Rect, state: &mut AppState, tasks: bool) {
    let theme = state.theme.clone();
    let bot_ref = if tasks {
        state.bot_tasks.bot_ref.clone()
    } else {
        state.bot_workers.bot_ref.clone()
    };
    let page = crate::secondary::SecondaryPage {
        title: if tasks { "Bot Tasks" } else { "Bot Workers" },
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: if tasks {
            tr(
                state,
                "↑↓ select · s start · c cancel · u reopen · w Workers · r refresh · Esc back",
                "↑↓ 选择 · s 开始 · c 取消 · u 重新打开 · w Workers · r 刷新 · Esc 返回",
            )
        } else {
            tr(
                state,
                "↑↓ select · Enter open session · m continue · c cancel · t takeover · x release workspace · r refresh · Esc back",
                "↑↓ 选择 · Enter 打开会话 · m 继续 · c 取消 · t 接管 · x 释放工作空间 · r 刷新 · Esc 返回",
            )
        },
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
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
        let lines = vec![
            Line::from(Span::styled(
                format!(
                    "{} {} (attempt +1, same session)",
                    tr(state, "Continue Worker", "继续 Worker"),
                    prompt.worker_id
                ),
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(format!("> {}▌", prompt.text)),
            Line::from(""),
            Line::from(tr(
                state,
                "Enter submit · Esc cancel",
                "Enter 提交 · Esc 取消",
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        return;
    }
    let header = Line::from(Span::styled(
        format!("{}: {bot_ref}", tr(state, "Bot", "Bot")),
        Style::default().fg(theme.text.muted),
    ));
    let detail = if tasks {
        state
            .bot_tasks
            .error
            .clone()
            .or_else(|| state.bot_tasks.notice.clone())
    } else {
        state
            .bot_workers
            .error
            .clone()
            .or_else(|| state.bot_workers.notice.clone())
    };
    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(body);
    frame.render_widget(Paragraph::new(header), inner[0]);
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(40),
            Constraint::Length(2),
            Constraint::Percentage(58),
        ])
        .split(inner[1]);
    let list_area = columns[0];
    let detail_area = columns[2];
    let list_height = list_area.height.max(1) as usize;

    if tasks {
        let visible = state.bot_tasks.tasks.len();
        let selected = state.bot_tasks.selected.min(visible.saturating_sub(1));
        let mut lines: Vec<Line<'static>> = Vec::new();
        if visible == 0 {
            let text = if state.bot_tasks.list_query.is_some() {
                tr(state, "Loading tasks…", "正在读取任务…")
            } else {
                tr(state, "No tasks for this Bot yet.", "该 Bot 暂无业务任务。")
            };
            lines.push(Line::from(Span::styled(
                text,
                Style::default().fg(theme.text.muted),
            )));
        }
        for (index, task) in state.bot_tasks.tasks.iter().enumerate() {
            let is_selected = index == selected;
            let style = if is_selected {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    " {}  [{}]  {}  ({} W)",
                    task.title,
                    task.state.as_str(),
                    task.id,
                    task.workers.len()
                ),
                style,
            )));
        }
        let offset = selected
            .saturating_sub(list_height / 2)
            .min(lines.len().saturating_sub(list_height));
        frame.render_widget(Paragraph::new(lines).scroll((offset as u16, 0)), list_area);
        let mut detail_lines = Vec::new();
        if let Some(task) = state.bot_tasks.tasks.get(selected) {
            detail_lines.extend(task_detail_lines(state, task, &theme));
        }
        if let Some(message) = detail {
            detail_lines.insert(
                0,
                Line::from(Span::styled(
                    message,
                    Style::default().fg(theme.status.warning),
                )),
            );
        }
        frame.render_widget(
            Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
            detail_area,
        );
    } else {
        let visible = state.bot_workers.workers.len();
        let selected = state.bot_workers.selected.min(visible.saturating_sub(1));
        let mut lines: Vec<Line<'static>> = Vec::new();
        if visible == 0 {
            let text = if state.bot_workers.list_query.is_some() {
                tr(state, "Loading Workers…", "正在读取 Workers…")
            } else {
                tr(
                    state,
                    "No Workers for this Bot yet.",
                    "该 Bot 暂无 Worker。",
                )
            };
            lines.push(Line::from(Span::styled(
                text,
                Style::default().fg(theme.text.muted),
            )));
        }
        for (index, worker) in state.bot_workers.workers.iter().enumerate() {
            let is_selected = index == selected;
            let style = if is_selected {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            let pending = if worker.pending_count > 0 {
                format!(" [{}!]", worker.pending_count)
            } else {
                String::new()
            };
            let control = if worker.controlled_by != "bot" {
                " [user]"
            } else {
                ""
            };
            lines.push(Line::from(Span::styled(
                format!(
                    " {}  [{}]  {}  a{}{}{}",
                    worker.title,
                    worker.state.as_str(),
                    worker.id,
                    worker.attempt,
                    pending,
                    control
                ),
                style,
            )));
        }
        let offset = selected
            .saturating_sub(list_height / 2)
            .min(lines.len().saturating_sub(list_height));
        frame.render_widget(Paragraph::new(lines).scroll((offset as u16, 0)), list_area);
        let mut detail_lines = Vec::new();
        if let Some(worker) = state.bot_workers.workers.get(selected) {
            detail_lines.extend(worker_detail_lines(state, worker, &theme));
        }
        if let Some(message) = detail {
            detail_lines.insert(
                0,
                Line::from(Span::styled(
                    message,
                    Style::default().fg(theme.status.warning),
                )),
            );
        }
        frame.render_widget(
            Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
            detail_area,
        );
    }
}
