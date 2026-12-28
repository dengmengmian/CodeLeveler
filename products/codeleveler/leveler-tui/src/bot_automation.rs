//! `/bot-automations` — one Bot's R3 automation rules, runs and controls over
//! `ManageBots`. The page is a projection over the host's durable state: it
//! owns no rule or run data, never guesses execution status, and submits only
//! typed `BotRequest` commands.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use leveler_client_protocol::bot::BotExecutionTarget;
use leveler_client_protocol::bot::{BotRequest, BotResponse};
use leveler_client_protocol::bot_automation::{
    BotAutomationBudget, BotAutomationCreate, BotAutomationId, BotAutomationRunState,
    BotAutomationRunView, BotAutomationSource, BotAutomationTrigger, BotAutomationTriggerInput,
    BotAutomationUpdate, BotAutomationView, BotEventKind, BotEventRule,
};
use leveler_client_protocol::schedule::ScheduleTriggerWire;
use leveler_client_protocol::{ClientCommand, CommandId, SessionId};

use crate::action::Effect;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

mod grant;

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct AutomationFormField {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct AutomationForm {
    editing: Option<Box<BotAutomationView>>,
    review_grant: Option<grant::Review>,
    request_id: CommandId,
    pub fields: Vec<AutomationFormField>,
    pub focus: usize,
    pub submitting: bool,
    pub error: Option<String>,
}

fn target_input(target: &BotExecutionTarget) -> String {
    match target {
        BotExecutionTarget::Projectless => "projectless".into(),
        BotExecutionTarget::Project { path } => format!("project:{path}"),
    }
}

fn parse_target(raw: &str) -> Result<BotExecutionTarget, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("projectless") {
        return Ok(BotExecutionTarget::Projectless);
    }
    let path = trimmed.strip_prefix("project:").unwrap_or(trimmed).trim();
    if path.is_empty() {
        return Err("target must be projectless or project:<absolute path>".into());
    }
    Ok(BotExecutionTarget::Project {
        path: path.to_owned(),
    })
}

impl AutomationForm {
    fn new(state: &AppState, rule: Option<BotAutomationView>) -> Self {
        let budget = rule.as_ref().map(|r| r.budget.clone()).unwrap_or_default();
        let field = |key, label, value| AutomationFormField { key, label, value };
        let target_default = rule
            .as_ref()
            .map(|r| target_input(&r.target))
            .unwrap_or_else(|| {
                state
                    .bots
                    .list
                    .iter()
                    .find(|bot| bot.id.as_str() == state.bot_automations.bot_ref)
                    .and_then(|bot| bot.config.default_workspace.as_deref())
                    .map(|path| format!("project:{path}"))
                    .unwrap_or_else(|| "projectless".into())
            });
        let mut fields = vec![
            field(
                "name",
                tr(state, "Name", "名称"),
                rule.as_ref().map(|r| r.name.clone()).unwrap_or_default(),
            ),
            field(
                "prompt",
                tr(state, "Prompt", "提示词"),
                rule.as_ref().map(|r| r.prompt.clone()).unwrap_or_default(),
            ),
        ];
        fields.push(field(
            "trigger",
            tr(
                state,
                "Trigger ← → presets · once:RFC3339 · cron:5 fields",
                "触发器 ← → 切换预设 · once:RFC3339 · 高级 cron:五段表达式",
            ),
            rule.as_ref()
                .map(|r| trigger_input(&r.trigger))
                .unwrap_or_else(|| "event:task_state_changed".into()),
        ));
        fields.push(field(
            "grant",
            tr(
                state,
                "Authorize unattended schedules and external effects ← → yes/no (not read-only)",
                "授权定时任务无人值守及外部操作 ← → yes/no（无只读保证）",
            ),
            "no".into(),
        ));
        fields.extend([
            field(
                "requests",
                tr(
                    state,
                    "Total model requests including Workers",
                    "总模型请求上限（含 Worker）",
                ),
                budget.max_model_requests.to_string(),
            ),
            field(
                "tokens",
                tr(state, "Total token budget", "总 Token 上限"),
                budget.max_model_tokens.to_string(),
            ),
            field(
                "seconds",
                tr(state, "Maximum runtime (seconds)", "运行时限（秒）"),
                budget.max_duration_secs.to_string(),
            ),
        ]);
        fields.insert(
            4,
            field(
                "target",
                tr(
                    state,
                    "Target (projectless or project:<absolute path>, fixed after create)",
                    "执行目标（projectless 或 project:<绝对路径>，创建后固定）",
                ),
                target_default,
            ),
        );
        Self {
            fields,
            editing: rule.map(Box::new),
            review_grant: None,
            request_id: CommandId::generate(),
            focus: 0,
            submitting: false,
            error: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct BotAutomationsState {
    pub bot_ref: String,
    from_bots: bool,
    attention_target: Option<(BotAutomationId, bool)>,
    // Only a manual trigger can request navigation on its matching reply.
    reveal_trigger: Option<BotAutomationId>,
    pub automations: Vec<BotAutomationView>,
    pub runs: Vec<BotAutomationRunView>,
    pub show_runs: bool,
    pub runs_for: Option<BotAutomationId>,
    pub runs_title: String,
    pub selected: usize,
    pub run_selected: usize,
    pub list_query: Option<CommandId>,
    pub runs_query: Option<CommandId>,
    pub action_query: Option<CommandId>,
    pub confirm_delete: bool,
    pub confirm_cancel_run: bool,
    pub form: Option<AutomationForm>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
    pub last_runs_refresh: Option<Instant>,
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

pub fn open_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let Some(bot_ref) = bot_ref_from_command(state, command) else {
        return crate::bots::open_picker(state, Screen::BotAutomations);
    };
    open_for_bot(state, &bot_ref)
}

pub fn open_for_bot(state: &mut AppState, bot_ref: &str) -> Vec<Effect> {
    state.bot_automations = BotAutomationsState {
        bot_ref: bot_ref.to_owned(),
        from_bots: state.active_screen == Screen::Bots,
        ..BotAutomationsState::default()
    };
    state.active_screen = Screen::BotAutomations;
    state.screen_scroll = 0;
    state.bot_automations.last_refresh = Some(Instant::now());
    vec![list_effect(state)]
}

pub(crate) fn open_for_attention(
    state: &mut AppState,
    bot_ref: &str,
    rule: String,
    grant: bool,
) -> Vec<Effect> {
    let effects = open_for_bot(state, bot_ref);
    state.bot_automations.attention_target = Some((BotAutomationId::new(rule), grant));
    effects
}

fn list_effect(state: &mut AppState) -> Effect {
    let query_id = CommandId::generate();
    state.bot_automations.list_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(BotRequest::AutomationList {
            bot_ref: state.bot_automations.bot_ref.clone(),
        }),
    })
}

fn runs_effect(state: &mut AppState) -> Option<Effect> {
    let automation_id = state.bot_automations.runs_for.clone()?;
    let query_id = CommandId::generate();
    state.bot_automations.runs_query = Some(query_id.clone());
    Some(Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(BotRequest::AutomationRuns {
            bot_ref: state.bot_automations.bot_ref.clone(),
            automation_id: Some(automation_id),
            limit: Some(50),
        }),
    }))
}

fn action_effect(state: &mut AppState, request: BotRequest) -> Effect {
    // A list snapshot requested before this action cannot supersede its result.
    state.bot_automations.list_query = None;
    state.bot_automations.runs_query = None;
    state.bot_automations.reveal_trigger = match &request {
        BotRequest::AutomationTrigger {
            automation_id,
            origin: BotAutomationTriggerInput::Manual,
            ..
        } => Some(automation_id.clone()),
        _ => None,
    };
    let query_id = CommandId::generate();
    state.bot_automations.action_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(request),
    })
}

fn selected_automation(state: &AppState) -> Option<BotAutomationView> {
    state
        .bot_automations
        .automations
        .get(state.bot_automations.selected)
        .cloned()
}

fn selected_run(state: &AppState) -> Option<BotAutomationRunView> {
    state
        .bot_automations
        .runs
        .get(state.bot_automations.run_selected)
        .cloned()
}

fn open_runs(state: &mut AppState, automation: &BotAutomationView) -> Vec<Effect> {
    state.screen_scroll = 0;
    state.bot_automations.reveal_trigger = None;
    state.bot_automations.show_runs = true;
    state.bot_automations.runs_for = Some(automation.id.clone());
    state.bot_automations.runs_title = automation.name.clone();
    state.bot_automations.runs.clear();
    state.bot_automations.run_selected = 0;
    state.bot_automations.last_runs_refresh = Some(Instant::now());
    runs_effect(state).into_iter().collect()
}

fn trigger_input(trigger: &BotAutomationTrigger) -> String {
    match trigger {
        BotAutomationTrigger::Event { rule } => format!(
            "event:{}",
            rule.kinds
                .iter()
                .map(|k| k.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
        BotAutomationTrigger::Schedule { trigger } => match trigger {
            ScheduleTriggerWire::Daily { time, .. } => format!("daily:{time}"),
            ScheduleTriggerWire::Weekly { weekdays, time, .. } => {
                format!("weekly:{weekdays}@{time}")
            }
            ScheduleTriggerWire::Once { at } => format!("once:{at}"),
            ScheduleTriggerWire::Every { every_secs, .. } => format!("every:{every_secs}"),
            ScheduleTriggerWire::Cron { expression, .. } => format!("cron:{expression}"),
        },
    }
}

fn parse_trigger(
    state: &AppState,
    text: &str,
    original: Option<&BotAutomationTrigger>,
) -> Result<BotAutomationTrigger, String> {
    let text = text.trim();
    // Retain non-editable filters, anchors and zones; the host validates the merged trigger.
    if let Some(old) = original
        && trigger_input(old) == text
    {
        return Ok(old.clone());
    }
    if let Some(rest) = text.strip_prefix("event:") {
        let mut kinds = Vec::new();
        for raw in rest.split(',') {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let kind = BotEventKind::parse(raw).ok_or_else(|| {
                format!(
                    "{} {raw}",
                    tr(state, "Unknown event type", "不支持的事件类型")
                )
            })?;
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        if kinds.is_empty() {
            return Err(tr(
                state,
                "Choose at least one event type",
                "请至少选择一种事件类型",
            )
            .into());
        }
        let mut rule = match original {
            Some(BotAutomationTrigger::Event { rule }) => rule.clone(),
            _ => BotEventRule::default(),
        };
        rule.kinds = kinds;
        return Ok(BotAutomationTrigger::Event { rule });
    }
    let (timezone, anchor) = match original {
        Some(BotAutomationTrigger::Schedule { trigger }) => match trigger {
            ScheduleTriggerWire::Daily { timezone, .. }
            | ScheduleTriggerWire::Weekly { timezone, .. }
            | ScheduleTriggerWire::Cron { timezone, .. } => (timezone.clone(), None),
            ScheduleTriggerWire::Every { anchor, .. } => (None, anchor.clone()),
            ScheduleTriggerWire::Once { .. } => (None, None),
        },
        _ => (None, None),
    };
    let trigger = if let Some(rest) = text.strip_prefix("every:") {
        let every_secs: u64 = rest.trim().parse().map_err(|_| {
            tr(state, "Enter a whole number of seconds", "间隔秒数应为整数").to_string()
        })?;
        ScheduleTriggerWire::Every { every_secs, anchor }
    } else if let Some(rest) = text.strip_prefix("daily:") {
        ScheduleTriggerWire::Daily {
            time: rest.trim().to_owned(),
            timezone,
        }
    } else if let Some(rest) = text.strip_prefix("weekly:") {
        let (weekdays, time) = rest.split_once('@').ok_or_else(|| {
            tr(
                state,
                "Use weekdays@HH:MM, e.g. weekly:mon-fri@09:00",
                "请填写星期与时间，例如 weekly:mon-fri@09:00",
            )
            .to_string()
        })?;
        ScheduleTriggerWire::Weekly {
            weekdays: weekdays.trim().to_owned(),
            time: time.trim().to_owned(),
            timezone,
        }
    } else if let Some(rest) = text.strip_prefix("cron:") {
        ScheduleTriggerWire::Cron {
            expression: rest.trim().to_owned(),
            timezone,
        }
    } else if let Some(rest) = text.strip_prefix("once:") {
        ScheduleTriggerWire::Once {
            at: rest.trim().to_owned(),
        }
    } else {
        return Err(tr(
            state,
            "Pick a trigger with ← → or use event:, every:, daily:, weekly:, cron: or once:",
            "按 ← → 切换触发方式，或输入 event:、every:、daily:、weekly:、cron: 或 once:",
        )
        .into());
    };
    Ok(BotAutomationTrigger::Schedule { trigger })
}

fn form_error(state: &mut AppState, message: String) -> Option<Effect> {
    if let Some(form) = state.bot_automations.form.as_mut() {
        form.submitting = false;
        form.error = Some(message);
    }
    None
}

fn submit_form(state: &mut AppState) -> Option<Effect> {
    let (
        name,
        prompt,
        target_text,
        trigger_text,
        grant_text,
        requests,
        tokens,
        seconds,
        editing,
        request_id,
    ) = {
        let form = state.bot_automations.form.as_ref()?;
        let value = |key: &str| {
            form.fields
                .iter()
                .find(|field| field.key == key)
                .map(|field| field.value.trim().to_owned())
                .unwrap_or_default()
        };
        (
            value("name"),
            value("prompt"),
            value("target"),
            value("trigger"),
            value("grant").to_ascii_lowercase(),
            value("requests"),
            value("tokens"),
            value("seconds"),
            form.editing.clone(),
            form.request_id.clone(),
        )
    };
    if name.is_empty() {
        return form_error(
            state,
            tr(state, "Name is required", "名称不能为空").to_owned(),
        );
    }
    if prompt.is_empty() {
        return form_error(
            state,
            tr(state, "Prompt is required", "Prompt 不能为空").to_owned(),
        );
    }
    let (Ok(max_model_requests), Ok(max_model_tokens), Ok(max_duration_secs)) =
        (requests.parse(), tokens.parse(), seconds.parse())
    else {
        return form_error(
            state,
            tr(
                state,
                "Budget limits must be whole numbers",
                "请填写整数预算上限",
            )
            .into(),
        );
    };
    let budget = BotAutomationBudget {
        max_model_requests,
        max_model_tokens,
        max_duration_secs,
    };
    let target = match parse_target(&target_text) {
        Ok(target) => target,
        Err(message) => return form_error(state, message),
    };
    if let Some(rule) = editing.as_ref()
        && rule.target != target
    {
        return form_error(
            state,
            tr(
                state,
                "A rule's execution target is immutable; delete and recreate it to retarget",
                "规则的执行目标创建后不可修改；如需更换请删除并重新创建",
            )
            .to_owned(),
        );
    }
    let trigger = match parse_trigger(state, &trigger_text, editing.as_ref().map(|r| &r.trigger)) {
        Ok(trigger) => trigger,
        Err(message) => return form_error(state, message),
    };
    if let BotAutomationTrigger::Schedule { trigger } = &trigger {
        let invalid = match trigger {
            ScheduleTriggerWire::Daily { time, .. } | ScheduleTriggerWire::Weekly { time, .. } => {
                time.len() != 5 || chrono::NaiveTime::parse_from_str(time, "%H:%M").is_err()
            }
            ScheduleTriggerWire::Once { at } => chrono::DateTime::parse_from_rfc3339(at).is_err(),
            ScheduleTriggerWire::Every { every_secs, .. } => *every_secs == 0,
            ScheduleTriggerWire::Cron { expression, .. } => {
                expression.split_whitespace().count() != 5
            }
        };
        if invalid {
            return form_error(
                state,
                tr(
                    state,
                    "Check time (HH:MM), instant (RFC3339), interval or cron expression",
                    "请检查时间（HH:MM）、单次执行时间（RFC3339）、间隔或 Cron 表达式",
                )
                .into(),
            );
        }
    }
    let grant = match grant_text.as_str() {
        "" | "no" | "false" | "0" => false,
        "yes" | "true" | "1" => true,
        _ => {
            return form_error(
                state,
                tr(
                    state,
                    "Choose yes or no for the grant",
                    "授权选项请输入 yes 或 no",
                )
                .into(),
            );
        }
    };
    let is_schedule = matches!(trigger, BotAutomationTrigger::Schedule { .. });
    if grant && !is_schedule {
        return form_error(
            state,
            tr(
                state,
                "A schedule grant only applies to schedule triggers",
                "无人值守授权仅适用于定时触发规则",
            )
            .to_owned(),
        );
    }
    let was_schedule = editing
        .as_ref()
        .is_some_and(|r| matches!(r.trigger, BotAutomationTrigger::Schedule { .. }));
    if is_schedule && !grant && !was_schedule {
        return form_error(
            state,
            tr(
                state,
                "A schedule trigger needs `grant` = yes to authorize unattended execution",
                "定时触发需要将 grant 设为 yes 以明确授权无人值守执行",
            )
            .to_owned(),
        );
    }
    if let Some(form) = state.bot_automations.form.as_mut() {
        form.submitting = true;
        form.error = None;
    }
    let request = if let Some(rule) = editing {
        let changed = rule.trigger != trigger
            || rule.name != name
            || rule.prompt != prompt
            || rule.budget != budget;
        BotRequest::AutomationUpdate {
            bot_ref: rule.bot_id.to_string(),
            automation_id: rule.id,
            expected_version: rule.version,
            update: BotAutomationUpdate {
                name: Some(name),
                prompt: Some(prompt),
                budget: Some(budget),
                trigger: (trigger != rule.trigger).then_some(trigger),
                enabled: (is_schedule && changed && !grant).then_some(false),
                grant_unattended: grant.then_some(true),
                allow_external_side_effects: grant.then_some(true),
                ..Default::default()
            },
        }
    } else {
        BotRequest::AutomationCreate {
            bot_ref: state.bot_automations.bot_ref.clone(),
            request_id: Some(request_id),
            create: BotAutomationCreate {
                expected_bot_version: None,
                target,
                name,
                description: String::new(),
                trigger,
                prompt,
                task_title: None,
                create_task: true,
                budget,
                enabled: true,
                grant_unattended: grant,
                allow_external_side_effects: grant,
            },
        }
    };
    if grant {
        grant::begin(state, request, true);
        grant::next(state)
    } else {
        Some(action_effect(state, request))
    }
}

pub(crate) fn insert_text(state: &mut AppState, text: &str) {
    let Some(form) = &mut state.bot_automations.form else {
        return;
    };
    if form.submitting || form.review_grant.is_some() {
        return;
    }
    let field = &mut form.fields[form.focus];
    // A paste never toggles a grant or drives a confirmation.
    if field.key == "grant" {
        return;
    }
    field.value.extend(
        text.chars()
            .filter(|ch| !ch.is_control() || (*ch == '\n' && field.key == "prompt")),
    );
    form.error = None;
}

fn handle_form_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(form) = state.bot_automations.form.as_mut() else {
        return Vec::new();
    };
    if form.review_grant.is_some() {
        grant::key(state, key);
        return grant::next(state).into_iter().collect();
    }
    if form.submitting {
        return vec![];
    }
    match key.code {
        KeyCode::Left | KeyCode::Right => {
            let field = &mut form.fields[form.focus];
            if field.key == "trigger" {
                let presets = [
                    "event:task_state_changed",
                    "every:3600",
                    "daily:09:00",
                    "weekly:mon-fri@09:00",
                    "once:",
                    "cron:0 9 * * 1-5",
                ];
                let kind = field.value.split(':').next();
                let index = presets
                    .iter()
                    .position(|v| v.split(':').next() == kind)
                    .unwrap_or(0);
                let step = if key.code == KeyCode::Right {
                    1
                } else {
                    presets.len() - 1
                };
                field.value = presets[(index + step) % presets.len()].to_owned();
            } else if field.key == "grant" {
                field.value = if field.value == "yes" { "no" } else { "yes" }.into();
            }
            vec![]
        }
        KeyCode::Esc => {
            state.bot_automations.form = None;
            Vec::new()
        }
        KeyCode::Tab | KeyCode::Down => {
            form.focus = (form.focus + 1) % form.fields.len();
            Vec::new()
        }
        KeyCode::BackTab | KeyCode::Up => {
            form.focus = (form.focus + form.fields.len() - 1) % form.fields.len();
            Vec::new()
        }
        KeyCode::Enter => submit_form(state).into_iter().collect(),
        KeyCode::Char('u')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if form.editing.is_some() && form.fields[form.focus].key == "target" {
                return Vec::new();
            }
            form.fields[form.focus].value.clear();
            Vec::new()
        }
        KeyCode::Backspace => {
            if form.editing.is_some() && form.fields[form.focus].key == "target" {
                return Vec::new();
            }
            form.fields[form.focus].value.pop();
            Vec::new()
        }
        KeyCode::Char(ch)
            if !key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if form.editing.is_some() && form.fields[form.focus].key == "target" {
                return Vec::new();
            }
            form.fields[form.focus].value.push(ch);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn review_grant(state: &mut AppState, rule: BotAutomationView) {
    let request = BotRequest::AutomationUpdate {
        bot_ref: rule.bot_id.to_string(),
        automation_id: rule.id.clone(),
        expected_version: rule.version,
        update: BotAutomationUpdate {
            grant_unattended: Some(true),
            allow_external_side_effects: Some(true),
            ..Default::default()
        },
    };
    state.bot_automations.form = Some(AutomationForm::new(state, Some(rule)));
    grant::begin(state, request, false);
}

pub fn handle_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state
        .bot_automations
        .form
        .as_ref()
        .is_none_or(|form| form.review_grant.is_some())
    {
        match key.code {
            KeyCode::PageDown => {
                state.screen_scroll = state.screen_scroll.saturating_add(5);
                return vec![];
            }
            KeyCode::PageUp => {
                state.screen_scroll = state.screen_scroll.saturating_sub(5);
                return vec![];
            }
            KeyCode::Home => {
                state.screen_scroll = 0;
                return vec![];
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Esc | KeyCode::Char('j' | 'k') => {
                state.screen_scroll = 0
            }
            _ => {}
        }
    }
    if state.bot_automations.form.is_some() {
        return handle_form_key(state, key);
    }
    if state.bot_automations.confirm_delete {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                state.bot_automations.confirm_delete = false;
                let Some(automation) = selected_automation(state) else {
                    return Vec::new();
                };
                if state.bot_automations.action_query.is_some() {
                    return Vec::new();
                }
                return vec![action_effect(
                    state,
                    BotRequest::AutomationDelete {
                        bot_ref: state.bot_automations.bot_ref.clone(),
                        automation_id: automation.id,
                        expected_version: automation.version,
                    },
                )];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bot_automations.confirm_delete = false;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if state.bot_automations.confirm_cancel_run {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                state.bot_automations.confirm_cancel_run = false;
                let Some(run) = selected_run(state) else {
                    return Vec::new();
                };
                if state.bot_automations.action_query.is_some() {
                    return Vec::new();
                }
                return vec![action_effect(
                    state,
                    BotRequest::AutomationCancelRun {
                        bot_ref: state.bot_automations.bot_ref.clone(),
                        run_id: run.id,
                        request_id: Some(CommandId::generate()),
                        reason: Some("cancelled from TUI".into()),
                    },
                )];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bot_automations.confirm_cancel_run = false;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if state.bot_automations.show_runs {
        return match key.code {
            KeyCode::Esc => {
                state.bot_automations.show_runs = false;
                state.bot_automations.runs.clear();
                state.bot_automations.runs_for = None;
                state.bot_automations.runs_query = None;
                state.bot_automations.run_selected = 0;
                Vec::new()
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.bot_automations.run_selected =
                    state.bot_automations.run_selected.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if state.bot_automations.run_selected + 1 < state.bot_automations.runs.len() {
                    state.bot_automations.run_selected += 1;
                }
                Vec::new()
            }
            KeyCode::Enter => {
                if let Some(session_id) = selected_run(state).and_then(|run| run.session_id) {
                    state.active_screen = Screen::Conversation;
                    state.screen_scroll = 0;
                    vec![Effect::Send(ClientCommand::OpenSessionFor {
                        requester_session_id: state.session_id.clone(),
                        session_id,
                    })]
                } else {
                    state.bot_automations.notice =
                        Some(tr(state, "Run has no session yet", "本次运行尚无会话").into());
                    vec![]
                }
            }
            KeyCode::Char('c') => {
                if state.bot_automations.action_query.is_some() {
                    return vec![];
                }
                if let Some(run) = selected_run(state)
                    && !run.state.is_terminal()
                {
                    state.screen_scroll = 0;
                    state.bot_automations.runs_query = None;
                    state.bot_automations.confirm_cancel_run = true;
                } else if let Some(run) = selected_run(state) {
                    state.bot_automations.notice = Some(format!(
                        "{} {}",
                        tr(state, "Run is already settled:", "运行已结束:"),
                        run_label(state, &run)
                    ));
                }
                Vec::new()
            }
            KeyCode::Char('r') => {
                state.bot_automations.error = None;
                if state.bot_automations.runs_query.is_none()
                    && state.bot_automations.action_query.is_none()
                {
                    runs_effect(state).into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
    }
    match key.code {
        KeyCode::Esc => {
            state.bot_automations.reveal_trigger = None;
            state.active_screen = if state.bot_automations.from_bots {
                Screen::Bots
            } else {
                Screen::Conversation
            };
            state.screen_scroll = 0;
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if state.bot_automations.selected > 0 {
                state.bot_automations.reveal_trigger = None;
                state.bot_automations.selected -= 1;
            }
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if state.bot_automations.selected + 1 < state.bot_automations.automations.len() {
                state.bot_automations.reveal_trigger = None;
                state.bot_automations.selected += 1;
            }
            Vec::new()
        }
        KeyCode::Enter => selected_automation(state)
            .map(|automation| open_runs(state, &automation))
            .unwrap_or_default(),
        KeyCode::Char('r') => {
            state.bot_automations.error = None;
            if state.bot_automations.list_query.is_none()
                && state.bot_automations.action_query.is_none()
            {
                vec![list_effect(state)]
            } else {
                Vec::new()
            }
        }
        KeyCode::Char('n' | 'm') => {
            if state.bot_automations.action_query.is_some() {
                return Vec::new();
            }
            let rule = if key.code == KeyCode::Char('m') {
                let Some(rule) = selected_automation(state) else {
                    return Vec::new();
                };
                Some(rule)
            } else {
                None
            };
            state.bot_automations.list_query = None;
            state.bot_automations.form = Some(AutomationForm::new(state, rule));
            state.bot_automations.error = None;
            state.bot_automations.notice = None;
            Vec::new()
        }
        KeyCode::Char('e') => {
            let Some(automation) = selected_automation(state) else {
                return Vec::new();
            };
            if state.bot_automations.action_query.is_some() {
                return Vec::new();
            }
            vec![action_effect(
                state,
                BotRequest::AutomationSetEnabled {
                    bot_ref: state.bot_automations.bot_ref.clone(),
                    automation_id: automation.id,
                    expected_version: automation.version,
                    enabled: !automation.enabled,
                },
            )]
        }
        KeyCode::Char('t') => {
            let Some(automation) = selected_automation(state) else {
                return Vec::new();
            };
            if state.bot_automations.action_query.is_some() {
                return Vec::new();
            }
            vec![action_effect(
                state,
                BotRequest::AutomationTrigger {
                    bot_ref: state.bot_automations.bot_ref.clone(),
                    automation_id: automation.id,
                    request_id: CommandId::generate(),
                    origin: BotAutomationTriggerInput::Manual,
                },
            )]
        }
        KeyCode::Char('g') => {
            let Some(automation) = selected_automation(state) else {
                return Vec::new();
            };
            if state.bot_automations.action_query.is_some() {
                return Vec::new();
            }
            if !matches!(automation.trigger, BotAutomationTrigger::Schedule { .. }) {
                state.bot_automations.notice = Some(
                    tr(
                        state,
                        "Only scheduled rules use an unattended grant.",
                        "仅定时规则需要无人值守授权。",
                    )
                    .into(),
                );
                return vec![];
            }
            state.bot_automations.list_query = None;
            state.screen_scroll = 0;
            review_grant(state, automation);
            grant::next(state).into_iter().collect()
        }
        KeyCode::Char('d') => {
            if selected_automation(state).is_some() && state.bot_automations.action_query.is_none()
            {
                // Freeze the reviewed target, including any prior in-flight refresh.
                state.screen_scroll = 0;
                state.bot_automations.list_query = None;
                state.bot_automations.confirm_delete = true;
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn error_text(state: &AppState, response: &BotResponse) -> Option<String> {
    match response {
        BotResponse::Error {
            code,
            current_version: Some(version),
            ..
        } if code == "conflict" => Some(format!(
            "{} (v{version})",
            tr(
                state,
                "Bot or rule changed. Review again before submitting.",
                "Bot 配置或规则已变更。请重新核对权限与规则后再提交。",
            )
        )),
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

fn upsert_automation(state: &mut AppState, automation: BotAutomationView) {
    if let Some(existing) = state
        .bot_automations
        .automations
        .iter_mut()
        .find(|existing| existing.id == automation.id)
    {
        *existing = automation;
    } else {
        state.bot_automations.automations.push(automation);
    }
}

pub fn apply_response(
    state: &mut AppState,
    requester_session_id: &SessionId,
    query_id: &CommandId,
    response: &BotResponse,
) -> bool {
    let ours = state.bot_automations.list_query.as_ref() == Some(query_id)
        || state.bot_automations.runs_query.as_ref() == Some(query_id)
        || state.bot_automations.action_query.as_ref() == Some(query_id);
    if !ours {
        return false;
    }
    if grant::active(state) && state.bot_automations.action_query.as_ref() == Some(query_id) {
        state.bot_automations.action_query = None;
        if let BotResponse::Bot { bot } = response
            && requester_session_id == &state.session_id
            && state.runtime_connected
        {
            grant::response(state, bot);
        } else {
            grant::cancel(state, true);
        }
        return true;
    }
    let reveal_trigger = if state.bot_automations.action_query.as_ref() == Some(query_id) {
        state.bot_automations.reveal_trigger.take()
    } else {
        None
    };
    if requester_session_id != &state.session_id {
        if state.bot_automations.list_query.as_ref() == Some(query_id) {
            state.bot_automations.list_query = None;
        }
        if state.bot_automations.runs_query.as_ref() == Some(query_id) {
            state.bot_automations.runs_query = None;
        }
        if state.bot_automations.action_query.as_ref() == Some(query_id) {
            state.bot_automations.action_query = None;
        }
        return true;
    }
    if let Some(text) = error_text(state, response) {
        if state.bot_automations.list_query.as_ref() == Some(query_id) {
            state.bot_automations.list_query = None;
        }
        if state.bot_automations.runs_query.as_ref() == Some(query_id) {
            state.bot_automations.runs_query = None;
        }
        if state.bot_automations.action_query.as_ref() == Some(query_id) {
            state.bot_automations.action_query = None;
        }
        if let Some(form) = state.bot_automations.form.as_mut() {
            form.submitting = false;
            form.error = Some(text.clone());
        }
        state.bot_automations.error = Some(text.clone());
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: text,
        });
        return true;
    }
    match response {
        BotResponse::Automations { automations } => {
            if state.bot_automations.list_query.as_ref() == Some(query_id) {
                let selected_id = selected_automation(state).map(|automation| automation.id);
                state.bot_automations.automations = automations.clone();
                if let Some(id) = selected_id
                    && let Some(index) = state
                        .bot_automations
                        .automations
                        .iter()
                        .position(|automation| automation.id == id)
                {
                    state.bot_automations.selected = index;
                }
                state.bot_automations.selected = state
                    .bot_automations
                    .selected
                    .min(state.bot_automations.automations.len().saturating_sub(1));
                state.bot_automations.list_query = None;
                state.bot_automations.last_refresh = Some(Instant::now());
                state.bot_automations.error = None;
                if let Some((id, grant)) = state.bot_automations.attention_target.take()
                    && state.active_screen == Screen::BotAutomations
                {
                    if let Some(index) = automations.iter().position(|a| a.id == id) {
                        state.bot_automations.selected = index;
                        let rule = &automations[index];
                        if grant
                            && rule.grant_valid == Some(false)
                            && matches!(rule.trigger, BotAutomationTrigger::Schedule { .. })
                        {
                            review_grant(state, rule.clone());
                        }
                    } else {
                        state.bot_automations.automations.clear();
                        state.bot_automations.notice =
                            Some(tr(state, "Rule no longer available", "规则已不可用").into());
                    }
                }
            }
        }
        BotResponse::Automation { automation } => {
            if state.bot_automations.action_query.as_ref() == Some(query_id) {
                let was_create = state.bot_automations.form.is_some();
                if was_create {
                    state.bot_automations.form = None;
                }
                upsert_automation(state, (**automation).clone());
                state.bot_automations.action_query = None;
                state.bot_automations.error = None;
                state.bot_automations.notice = Some(format!(
                    "{} {} [{}]",
                    tr(state, "Automation", "自动化"),
                    automation.name,
                    rule_label(state, &automation.state)
                ));
                state.bot_automations.last_refresh = None;
            }
        }
        BotResponse::AutomationDeleted { automation_id } => {
            if state.bot_automations.action_query.as_ref() == Some(query_id) {
                state
                    .bot_automations
                    .automations
                    .retain(|automation| &automation.id != automation_id);
                state.bot_automations.selected = state
                    .bot_automations
                    .selected
                    .min(state.bot_automations.automations.len().saturating_sub(1));
                state.bot_automations.action_query = None;
                state.bot_automations.error = None;
                state.bot_automations.notice = Some(format!(
                    "{} {automation_id}",
                    tr(state, "Deleted automation", "已删除自动化")
                ));
            }
        }
        BotResponse::AutomationRun { run } => {
            if state.bot_automations.action_query.as_ref() == Some(query_id) {
                state.bot_automations.action_query = None;
                state.bot_automations.error = None;
                state.bot_automations.notice = Some(format!(
                    "{} {} [{}]",
                    tr(state, "Run", "运行"),
                    run.id,
                    run_label(state, run)
                ));
                if state.bot_automations.show_runs
                    && state.bot_automations.runs_for.as_ref() == Some(&run.automation_id)
                {
                    state.bot_automations.last_runs_refresh = None;
                } else if state.active_screen == Screen::BotAutomations
                    && !state.bot_automations.show_runs
                    && reveal_trigger.as_ref() == Some(&run.automation_id)
                    && let Some(automation) = selected_automation(state)
                    && automation.id == run.automation_id
                    && automation.bot_id == run.bot_id
                {
                    // Opening runs gives the user the live state right away.
                    state.screen_scroll = 0;
                    state.bot_automations.runs_for = Some(automation.id.clone());
                    state.bot_automations.runs_title = automation.name.clone();
                    state.bot_automations.show_runs = true;
                    state.bot_automations.runs.clear();
                    state.bot_automations.run_selected = 0;
                    state.bot_automations.last_runs_refresh = None;
                }
            }
        }
        BotResponse::AutomationRuns { runs } => {
            if state.bot_automations.runs_query.as_ref() == Some(query_id) {
                let selected = selected_run(state).map(|r| r.id);
                state.bot_automations.runs = runs.clone();
                state.bot_automations.run_selected = selected
                    .and_then(|id| runs.iter().position(|r| r.id == id))
                    .unwrap_or(0);
                state.bot_automations.runs_query = None;
                state.bot_automations.last_runs_refresh = Some(Instant::now());
                state.bot_automations.error = None;
            }
        }
        _ => {}
    }
    true
}

pub fn tail_queries(state: &mut AppState, now: Instant) -> Vec<Effect> {
    if grant::active(state) {
        return grant::next(state).into_iter().collect();
    }
    if !state.runtime_connected {
        return vec![];
    }
    let mut effects = Vec::new();
    if state.active_screen != Screen::BotAutomations {
        return effects;
    }
    if state.bot_automations.form.is_some()
        || state.bot_automations.confirm_delete
        || state.bot_automations.confirm_cancel_run
    {
        return effects;
    }
    let due = state
        .bot_automations
        .last_refresh
        .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL);
    if state.bot_automations.list_query.is_none()
        && state.bot_automations.action_query.is_none()
        && due
    {
        effects.push(list_effect(state));
    }
    if state.bot_automations.show_runs
        && state.bot_automations.runs_query.is_none()
        && state.bot_automations.action_query.is_none()
        && state
            .bot_automations
            .last_runs_refresh
            .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL)
        && let Some(effect) = runs_effect(state)
    {
        effects.push(effect);
    }
    effects
}

pub fn observe_failure(state: &mut AppState, message: Option<&str>) {
    grant::cancel(state, true);
    let text = message.map(str::to_string).unwrap_or_else(|| {
        tr(
            state,
            "Bot automation request outcome is unknown",
            "Bot 自动化请求结果未知",
        )
        .to_owned()
    });
    if state.active_screen == Screen::BotAutomations {
        state.bot_automations.list_query = None;
        state.bot_automations.runs_query = None;
        state.bot_automations.action_query = None;
        state.bot_automations.reveal_trigger = None;
        if let Some(form) = state.bot_automations.form.as_mut() {
            form.submitting = false;
            form.error = Some(text.clone());
        }
        state.bot_automations.error = Some(text.clone());
    }
    state.notification = Some(Notification {
        level: leveler_client_protocol::NotificationLevel::Error,
        message: text,
    });
}

fn trigger_label(state: &AppState, automation: &BotAutomationView) -> String {
    let rule = match &automation.trigger {
        BotAutomationTrigger::Event { rule } => rule,
        BotAutomationTrigger::Schedule { trigger } => {
            return crate::schedules::trigger_label(trigger, &state.t().schedules);
        }
    };
    let kinds = rule
        .kinds
        .iter()
        .map(|kind| match kind {
            BotEventKind::WorkerTerminal => tr(state, "Worker finished", "Worker 结束"),
            BotEventKind::WorkerWaitingUser => tr(state, "Worker needs input", "Worker 需要处理"),
            BotEventKind::TaskStateChanged => tr(state, "Task state changed", "任务状态变更"),
            BotEventKind::InteractionResolved => {
                tr(state, "Interaction resolved", "待处理事项已解决")
            }
            BotEventKind::AutomationRunTerminal => {
                tr(state, "Automation finished", "自动化运行结束")
            }
        })
        .collect::<Vec<_>>();
    let mut parts = vec![kinds.join(", ")];
    parts.extend(
        rule.task_states
            .iter()
            .map(|value| crate::bot_work::task_label(state, *value).to_owned()),
    );
    parts.extend(
        rule.worker_states
            .iter()
            .map(|value| crate::bot_work::worker_label(state, *value).to_owned()),
    );
    parts.extend(rule.interaction_kinds.iter().map(|kind| match kind {
        leveler_client_protocol::bot::BotInteractionKind::Approval => {
            tr(state, "Approval", "审批").to_owned()
        }
        leveler_client_protocol::bot::BotInteractionKind::Clarification => {
            tr(state, "Question", "提问").to_owned()
        }
    }));
    parts.extend(
        rule.interaction_states
            .iter()
            .map(|value| crate::bots::interaction_label(state, *value).to_owned()),
    );
    parts.join(" · ")
}

fn rule_lines(
    state: &AppState,
    automation: &BotAutomationView,
    theme: &crate::theme::Theme,
    grant_scope: Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "{}  [{}]",
            automation.name,
            rule_label(state, &automation.state)
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(trigger_label(state, automation)));
    if let Some(next) = &automation.next_run_at {
        lines.push(Line::from(format!(
            "{} · {next}",
            tr(state, "Next run", "下次运行")
        )));
    }
    if matches!(automation.trigger, BotAutomationTrigger::Schedule { .. }) {
        let grant = match automation.grant_valid {
            Some(true) => tr(state, "Authorized", "已授权"),
            Some(false) => tr(state, "Needs grant", "需要授权"),
            None => tr(state, "Grant unknown", "授权未知"),
        };
        lines.push(Line::from(format!(
            "{} · {grant}",
            tr(state, "Schedule", "定时任务")
        )));
    }
    lines.push(Line::from(format!(
        "{} · {} s · {} {} · {} tokens",
        tr(state, "Aggregate budget", "聚合预算"),
        automation.budget.max_duration_secs,
        automation.budget.max_model_requests,
        tr(state, "requests", "次请求"),
        automation.budget.max_model_tokens
    )));
    lines.push(Line::from(format!(
        "{} · {}",
        tr(state, "Instruction", "任务指令"),
        automation.prompt
    )));
    lines.extend(grant_scope);
    if automation.create_task {
        lines.push(Line::from(format!(
            "{} · {}",
            tr(state, "Creates task", "创建任务"),
            automation.task_title
        )));
    }
    lines.push(Line::from(format!(
        "{} {} · {} {} · {} {}",
        tr(state, "Active", "运行中"),
        automation.active_runs,
        tr(state, "Queued", "排队中"),
        automation.queued_runs,
        tr(state, "Consecutive failures", "连续失败"),
        automation.failure_streak
    )));
    if let Some(error) = &automation.last_error {
        lines.push(Line::from(Span::styled(
            format!("{} · {error}", tr(state, "Last error", "上次错误")),
            Style::default().fg(theme.status.error),
        )));
    }
    if !automation.description.is_empty() {
        lines.push(Line::from(format!(
            "{} · {}",
            tr(state, "Description", "说明"),
            automation.description
        )));
    }
    if let Some(run) = &automation.last_run {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Last run", "最近运行"),
            Style::default().fg(theme.text.muted),
        )));
        lines.extend(run_lines(state, run, theme));
    }
    lines.push(Line::styled(
        tr(state, "Technical details", "技术详情"),
        Style::default().fg(theme.text.muted),
    ));
    lines.push(Line::from(format!("Bot · {}", automation.bot_id)));
    lines.push(Line::from(format!(
        "{} · {} · v{}",
        tr(state, "Rule", "规则"),
        automation.id,
        automation.version
    )));
    if let Some(id) = &automation.schedule_id {
        lines.push(Line::from(format!(
            "{} · {id}",
            tr(state, "Schedule", "定时任务")
        )));
    }
    lines
}

fn rule_label(state: &AppState, value: &str) -> &'static str {
    match value {
        "active" => tr(state, "Active", "已启用"),
        "disabled" => tr(state, "Disabled", "已禁用"),
        "paused" => tr(state, "Paused", "已暂停"),
        "archived" => tr(state, "Archived", "已归档"),
        "needs_grant" => tr(state, "Needs grant", "需要授权"),
        "backoff" => tr(state, "Retry delayed", "延迟重试"),
        _ => tr(state, "Unknown", "未知"),
    }
}

fn run_label(state: &AppState, run: &BotAutomationRunView) -> &'static str {
    use BotAutomationRunState::*;
    if run.state == Failed
        && (run.outcome.as_deref() == Some("budget_exhausted")
            || run.stop.as_deref() == Some("budget_exhausted"))
    {
        return tr(state, "Budget exhausted", "预算耗尽");
    }
    if run.cancel_requested && !run.state.is_terminal() {
        return tr(state, "Cancelling", "取消中");
    }
    match run.state {
        Queued => tr(state, "Queued", "排队中"),
        Paused => tr(state, "Paused", "已暂停"),
        Running => tr(state, "Running", "运行中"),
        WaitingApproval => tr(state, "Needs approval", "等待审批"),
        WaitingClarification => tr(state, "Needs clarification", "等待答复"),
        WaitingWorkers => tr(state, "Waiting for Workers", "等待 Worker"),
        Completed => tr(state, "Completed", "已完成"),
        Failed => tr(state, "Failed", "失败"),
        Cancelled => tr(state, "Cancelled", "已取消"),
        Interrupted => tr(state, "Interrupted", "已中断"),
        Unknown => tr(state, "Unknown", "未知"),
    }
}
fn run_lines(
    state: &AppState,
    run: &BotAutomationRunView,
    theme: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "{}  [{}]  {} {}",
            run.id,
            run_label(state, run),
            tr(state, "Attempt", "尝试次数"),
            run.attempt
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!(
        "{} · {} ({})",
        tr(state, "Rule", "规则"),
        run.automation_name,
        run.automation_id
    )));
    let source = match &run.source {
        BotAutomationSource::Manual => tr(state, "Manual", "手动").to_owned(),
        BotAutomationSource::Schedule {
            schedule_id,
            occurrence_id,
            ..
        } => format!(
            "{} {schedule_id} / {occurrence_id}",
            tr(state, "Schedule", "定时")
        ),
        BotAutomationSource::Event { event_id } => {
            format!("{} {event_id}", tr(state, "Event", "事件"))
        }
    };
    lines.push(Line::from(format!(
        "{} · {source}",
        tr(state, "Source", "来源")
    )));
    lines.push(Line::from(format!(
        "{} · {}   {} · {}",
        tr(state, "Task", "任务"),
        run.task_id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "-".into()),
        tr(state, "Session", "会话"),
        run.session_id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "-".into())
    )));
    lines.push(Line::from(format!(
        "{} · {} {} · {} {}",
        crate::bots::runtime_state_label(state, run.runtime_state),
        tr(state, "Pending", "待处理"),
        run.pending_count,
        tr(state, "Trigger depth", "触发深度"),
        run.chain_depth
    )));
    lines.push(Line::from(format!(
        "{} · {} s · {} {} · {} tokens",
        tr(state, "Aggregate budget", "聚合预算"),
        run.budget.max_duration_secs,
        run.budget.max_model_requests,
        tr(state, "requests", "次请求"),
        run.budget.max_model_tokens
    )));
    if let Some(reason) = &run.reason {
        lines.push(Line::from(format!(
            "{} · {reason}",
            tr(state, "Reason", "原因")
        )));
    }
    if let Some(error) = &run.error {
        lines.push(Line::from(Span::styled(
            format!("{} · {error}", tr(state, "Error", "错误")),
            Style::default().fg(theme.status.error),
        )));
    }
    if let Some(usage) = &run.usage {
        lines.push(Line::from(format!(
            "{} · {} {} · {} ↑ ({} {}) · {} ↓ ({} {})",
            tr(state, "Usage", "用量"),
            usage.requests,
            tr(state, "requests", "次请求"),
            usage.input_tokens,
            usage.cached_input_tokens,
            tr(state, "cached", "缓存"),
            usage.output_tokens,
            usage.reasoning_tokens,
            tr(state, "reasoning", "推理"),
        )));
        if usage.estimated_tokens > 0 || usage.unmeasured_requests > 0 || usage.unknown_requests > 0
        {
            lines.push(Line::from(format!(
                "{} · {} {} · {} {} · {} {}",
                tr(state, "Usage incomplete", "用量不完整"),
                usage.estimated_tokens,
                tr(state, "estimated tokens", "估算 Token"),
                usage.unmeasured_requests,
                tr(state, "unmeasured requests", "未报告请求"),
                usage.unknown_requests,
                tr(state, "unknown requests", "未知请求"),
            )));
        }
    }
    lines.push(Line::from(format!(
        "{} {} · {} {} · {} {}",
        tr(state, "Created", "创建"),
        run.created_at,
        tr(state, "Started", "开始"),
        run.started_at.as_deref().unwrap_or("-"),
        tr(state, "Finished", "结束"),
        run.finished_at.as_deref().unwrap_or("-")
    )));
    if let Some(summary) = &run.summary {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Summary", "摘要"),
            Style::default().fg(theme.text.muted),
        )));
        for line in summary.lines() {
            lines.push(Line::from(line.to_owned()));
        }
    }
    lines
}

pub(crate) fn page_hint(state: &AppState) -> &'static str {
    let page = &state.bot_automations;
    if page.confirm_cancel_run
        || page.confirm_delete
        || page
            .form
            .as_ref()
            .is_some_and(|form| form.review_grant.is_some())
    {
        tr(
            state,
            "y confirm · PgUp/PgDn details · Esc cancel",
            "y 确认 · PgUp/PgDn 详情 · Esc 取消",
        )
    } else if page.form.is_some() {
        tr(
            state,
            "Tab/↑↓ field · ←→ presets · Ctrl+U clear · Enter save · Esc cancel",
            "Tab/↑↓ 切换 · ←→ 预设 · Ctrl+U 清空 · Enter 保存 · Esc 取消",
        )
    } else if state.bot_automations.show_runs {
        tr(
            state,
            "↑↓ select · Enter session · c cancel run · PgUp/PgDn details · r refresh · Esc back",
            "↑↓ 选择 · Enter 会话 · c 取消运行 · PgUp/PgDn 详情 · r 刷新 · Esc 返回",
        )
    } else {
        tr(
            state,
            "↑↓ select · Enter runs · n new · m edit · e toggle · t run · g grant · d delete · PgUp/PgDn details · r refresh · Esc back",
            "↑↓ 选择 · Enter 历史 · n 新建 · m 编辑 · e 启停 · t 触发 · g 授权 · d 删除 · PgUp/PgDn 详情 · r 刷新 · Esc 返回",
        )
    }
}

// Wrap before clipping so the scroll offset counts physical rows, including
// wide text and explicit line breaks in the prompt.
fn draw_detail(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>, scroll: &mut usize) {
    if area.is_empty() {
        return;
    }
    let mut rows = vec![];
    for line in lines {
        let style = line
            .spans
            .first()
            .map_or(line.style, |span| line.style.patch(span.style));
        for row in crate::render::wrap(&line.to_string(), usize::from(area.width)) {
            rows.push(Line::styled(row, style));
        }
    }
    *scroll = (*scroll).min(rows.len().saturating_sub(usize::from(area.height)));
    frame.render_widget(Paragraph::new(rows.split_off(*scroll)), area);
}

pub fn render_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let theme = state.theme.clone();
    let bot_ref = crate::bot_work::bot_name(state, &state.bot_automations.bot_ref);
    let hint = page_hint(state);
    let title = if state.bot_automations.show_runs {
        format!(
            "{} · {}",
            tr(state, "Bot Automations", "Bot 自动化"),
            state.bot_automations.runs_title
        )
    } else {
        tr(state, "Bot Automations", "Bot 自动化").to_owned()
    };
    let page = crate::secondary::SecondaryPage {
        title: title.as_str(),
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    if let Some(form) = state.bot_automations.form.as_ref() {
        if let Some(review) = &form.review_grant {
            let lines = grant::lines(state, form, review);
            draw_detail(frame, body, lines, &mut state.screen_scroll);
            return;
        }
        let mut lines = vec![Line::from(format!("Bot · {bot_ref}"))];
        lines.push(Line::from(Span::styled(
            if form.editing.is_some() {
                tr(
                    state,
                    "Edit rule · Regrant to keep a changed schedule running",
                    "编辑规则 · 定时规则变更后需重新授权才能继续运行",
                )
            } else {
                tr(state, "New automation rule", "新建自动化规则")
            },
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD),
        )));
        if let Some(rule) = form.editing.as_ref() {
            lines.push(Line::from(format!(
                "{} · {}",
                tr(state, "Original", "原触发器"),
                trigger_label(state, rule)
            )));
        }
        let mut focus_end = 0;
        for (index, field) in form.fields.iter().enumerate() {
            let focused = index == form.focus;
            let style = if focused {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            let value = format!(
                "{}: {}{}",
                field.label,
                field.value,
                if focused { "▌" } else { "" }
            );
            for row in crate::render::wrap(&value, usize::from(body.width)) {
                lines.push(Line::styled(row, style));
            }
            if focused {
                focus_end = lines.len();
            }
        }
        let mut available = body;
        if let Some(error) = &form.error {
            let rows = crate::render::wrap(error, usize::from(body.width));
            let height = rows
                .len()
                .min(usize::from(body.height.saturating_sub(1)))
                .min(3) as u16;
            available.height -= height;
            let area = Rect::new(body.x, available.bottom(), body.width, height);
            frame.render_widget(
                Paragraph::new(rows.join("\n")).style(Style::default().fg(theme.status.error)),
                area,
            );
        }
        let offset = focus_end.saturating_sub(usize::from(available.height));
        frame.render_widget(Paragraph::new(lines.split_off(offset)), available);
        return;
    }
    if state.bot_automations.confirm_delete {
        let title = selected_automation(state)
            .map(|automation| format!("{} — {}", automation.name, automation.id))
            .unwrap_or_default();
        let lines = vec![
            Line::from(Span::styled(
                tr(state, "Delete this automation rule?", "删除该自动化规则？"),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(title),
            Line::from(tr(
                state,
                "Run history and linked BotTasks stay as history. The linked schedule definition is removed.",
                "运行历史与关联 BotTask 保留为历史记录；关联的定时定义会被移除。",
            )),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        draw_detail(frame, body, lines, &mut state.screen_scroll);
        return;
    }
    if state.bot_automations.confirm_cancel_run {
        let title = selected_run(state)
            .map(|run| format!("{} — {}", run.automation_name, run.id))
            .unwrap_or_default();
        let lines = vec![
            Line::from(Span::styled(
                tr(state, "Cancel this automation run?", "取消该自动化运行？"),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(title),
            Line::from(tr(
                state,
                "The Runtime settles the active turn; a queued run is cancelled before it starts.",
                "Runtime 将结算该运行的活动回合；排队中的运行会在开始前取消。",
            )),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        draw_detail(frame, body, lines, &mut state.screen_scroll);
        return;
    }
    let header = Line::from(Span::styled(
        format!("{}: {bot_ref}", tr(state, "Bot", "Bot")),
        Style::default().fg(theme.text.muted),
    ));
    let detail_message = state
        .bot_automations
        .error
        .clone()
        .or_else(|| state.bot_automations.notice.clone());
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
    let mut detail_lines: Vec<Line<'static>> = Vec::new();
    if let Some(message) = detail_message {
        detail_lines.push(Line::from(Span::styled(
            message,
            Style::default().fg(theme.status.error),
        )));
        detail_lines.push(Line::from(""));
    }
    let mut list_lines: Vec<Line<'static>> = Vec::new();
    if state.bot_automations.show_runs {
        if state.bot_automations.runs.is_empty() {
            let text = if state.bot_automations.runs_query.is_some() {
                tr(state, "Loading runs…", "正在读取运行…")
            } else {
                tr(state, "No runs for this rule yet.", "该规则暂无运行记录。")
            };
            list_lines.push(Line::from(Span::styled(
                text,
                Style::default().fg(theme.text.muted),
            )));
        }
        for (index, run) in state.bot_automations.runs.iter().enumerate() {
            let style = if index == state.bot_automations.run_selected {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            list_lines.push(Line::from(Span::styled(
                format!(
                    " [{}]  {}  {}",
                    run_label(state, run),
                    run.id,
                    run.created_at,
                ),
                style,
            )));
        }
        if let Some(run) = state
            .bot_automations
            .runs
            .get(state.bot_automations.run_selected)
        {
            detail_lines.extend(run_lines(state, run, &theme));
        }
    } else {
        if state.bot_automations.automations.is_empty() {
            let text = if state.bot_automations.list_query.is_some() {
                tr(state, "Loading automations…", "正在读取自动化…")
            } else {
                tr(
                    state,
                    "No automation rules configured for this Bot. Press n to create one.",
                    "该 Bot 暂无自动化规则。按 n 新建。",
                )
            };
            list_lines.push(Line::from(Span::styled(
                text,
                Style::default().fg(theme.text.muted),
            )));
        }
        for (index, automation) in state.bot_automations.automations.iter().enumerate() {
            let style = if index == state.bot_automations.selected {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            list_lines.push(Line::from(Span::styled(
                format!(
                    " {}  [{}]  {}  ({}↻/{}⏳)",
                    automation.name,
                    rule_label(state, &automation.state),
                    trigger_label(state, automation),
                    automation.active_runs,
                    automation.queued_runs
                ),
                style,
            )));
        }
        if let Some(automation) = state
            .bot_automations
            .automations
            .get(state.bot_automations.selected)
        {
            detail_lines.extend(rule_lines(state, automation, &theme, vec![]));
        }
    }
    if (state.bot_automations.show_runs && state.bot_automations.runs.is_empty())
        || (!state.bot_automations.show_runs && state.bot_automations.automations.is_empty())
    {
        detail_lines.extend(list_lines);
        draw_detail(frame, inner[1], detail_lines, &mut state.screen_scroll);
        return;
    }
    let selected = if state.bot_automations.show_runs {
        state.bot_automations.run_selected
    } else {
        state.bot_automations.selected
    };
    let offset = selected
        .saturating_sub(list_height / 2)
        .min(list_lines.len().saturating_sub(list_height));
    frame.render_widget(
        Paragraph::new(list_lines).scroll((offset as u16, 0)),
        list_area,
    );
    draw_detail(frame, detail_area, detail_lines, &mut state.screen_scroll);
}
