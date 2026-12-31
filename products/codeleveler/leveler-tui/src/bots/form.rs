//! Local form drafts. Only a confirmed save sends a typed Bot command.
//!
//! A Bot has no capability allowlists: the user configures name, responsibility,
//! SOUL, optional default project, model and the one permission mode. Tools,
//! Skills, MCP and knowledge come from the same ordinary Agent composition.
use super::*;
use crate::composer::Composer;
use crate::overlay::{SelectionModel, SelectionOption, SelectionOutcome};
use crate::presentation::path::fit_path;
use leveler_client_protocol::{UiThinkingAccess, UiThinkingState};
use leveler_model::{ModelRef, ThinkingLevel, ThinkingOffMode};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Role,
    Workspace,
    Model,
    Thinking,
    Permission,
    Soul,
}

use Field::*;

const CREATE: [Field; 7] = [Role, Name, Workspace, Model, Thinking, Permission, Soul];
const EDIT: [Field; 6] = [Name, Role, Workspace, Model, Thinking, Permission];

#[derive(Debug, Clone)]
pub struct BotForm {
    pub editing: Option<(String, u64)>,
    pub focus: usize,
    pub submitting: bool,
    pub error: Option<String>,
    advanced: bool,
    name: Composer,
    manual: bool,
    role: Composer,
    workspace: Composer,
    workspace_original: String,
    soul: Composer,
    model: Option<ModelRef>,
    thinking: Option<ThinkingLevel>,
    thinking_original: Option<ThinkingLevel>,
    permission: Option<PermissionProfile>,
    picker: Option<SelectionModel>,
    confirm: Option<&'static str>,
    request_id: CommandId,
}

fn editor(value: &str) -> Composer {
    let mut c = Composer::new();
    c.replace(value);
    c
}

impl BotForm {
    pub(super) fn new(bot: Option<&BotView>) -> Self {
        let config = bot.map(|b| &b.config);
        Self {
            editing: bot.map(|b| (b.id.to_string(), b.config_version)),
            focus: 0,
            submitting: false,
            error: None,
            advanced: bot.is_some(),
            name: editor(bot.map_or("", |b| &b.name)),
            manual: bot.is_some(),
            role: editor(bot.map_or("", |b| &b.description)),
            workspace: editor(
                config
                    .and_then(|c| c.default_workspace.as_deref())
                    .unwrap_or(""),
            ),
            workspace_original: config
                .and_then(|c| c.default_workspace.clone())
                .unwrap_or_default(),
            soul: Composer::new(),
            model: config.and_then(|c| c.model.clone()),
            thinking: config.and_then(|c| c.thinking),
            thinking_original: config.and_then(|c| c.thinking),
            permission: config.map(|c| c.permission_mode),
            picker: None,
            confirm: None,
            request_id: CommandId::generate(),
        }
    }

    fn fields(&self) -> &'static [Field] {
        if self.editing.is_some() {
            &EDIT
        } else if self.advanced {
            &CREATE
        } else {
            &CREATE[..3]
        }
    }
    fn field(&self) -> Field {
        self.fields()[self.focus]
    }
    fn text_mut(&mut self) -> Option<&mut Composer> {
        match self.field() {
            Name => {
                self.manual = true;
                Some(&mut self.name)
            }
            Role => Some(&mut self.role),
            Workspace => Some(&mut self.workspace),
            Soul => Some(&mut self.soul),
            _ => None,
        }
    }
    fn name(&self, state: &AppState) -> String {
        if self.manual && !self.name.text().trim().is_empty() {
            return self.name.text().trim().to_owned();
        }
        // The role description is user prose: derive a generic display name
        // from its first line by character count only. No prefix word list,
        // script-specific branch, or semantic interpretation of the text.
        let first = self
            .role
            .text()
            .trim()
            .split(['\n', '\r'])
            .next()
            .unwrap_or_default()
            .trim();
        if first.is_empty() {
            return tr(state, "General assistant", "通用助手").into();
        }
        const GENERIC_NAME_CHARS: usize = 32;
        let mut words = first.chars().map(|c| if c.is_control() { ' ' } else { c });
        let mut name: String = words.by_ref().take(GENERIC_NAME_CHARS).collect();
        if words.next().is_some_and(|c| !c.is_whitespace())
            && let Some(end) = name.rfind(char::is_whitespace)
        {
            name.truncate(end);
        }
        let name = name.trim().to_owned();
        if name.is_empty() {
            tr(state, "General assistant", "通用助手").into()
        } else {
            name
        }
    }

    fn submit(mut self, state: &mut AppState) -> Vec<Effect> {
        let name = self.name(state);
        let description = self.role.text().trim().to_owned();
        let workspace = self.workspace.text().trim().to_owned();
        let soul = self.soul.text().trim();
        if self.editing.is_some() && self.name.text().trim().is_empty() {
            self.error = Some(tr(state, "Check the name", "请确认名称").into());
            state.bots.form = Some(self);
            return vec![];
        }
        if [&name[..], &description, soul]
            .iter()
            .any(|text| !leveler_core::detect_secrets(text).is_empty())
        {
            self.error = Some(
                tr(
                    state,
                    "Remove credentials before saving",
                    "请先从输入中移除凭据",
                )
                .into(),
            );
            state.bots.form = Some(self);
            return vec![];
        }
        let request = if let Some((id, version)) = &self.editing {
            let change = if workspace == self.workspace_original {
                leveler_client_protocol::bot::BotDefaultWorkspaceChange::Keep
            } else if workspace.is_empty() {
                leveler_client_protocol::bot::BotDefaultWorkspaceChange::Clear
            } else {
                leveler_client_protocol::bot::BotDefaultWorkspaceChange::Set {
                    path: workspace.clone(),
                }
            };
            BotRequest::Update {
                bot_ref: id.clone(),
                expected_version: *version,
                update: BotUpdate {
                    name,
                    description,
                    config: leveler_client_protocol::bot::BotConfig {
                        default_workspace: (!workspace.is_empty()).then_some(workspace.clone()),
                        model: self.model.clone(),
                        thinking: self.thinking,
                        permission_mode: self.permission.expect("editing has an explicit profile"),
                    },
                    default_workspace_change: change,
                    clear_thinking: self.thinking.is_none() && self.thinking_original.is_some(),
                },
            }
        } else {
            BotRequest::Create {
                request_id: Some(self.request_id.clone()),
                create: BotCreate {
                    name,
                    description,
                    default_workspace: (!workspace.is_empty()).then_some(workspace),
                    model: self.model.clone(),
                    thinking: self.thinking,
                    permission_mode: self.permission,
                    soul: (!soul.is_empty()).then(|| soul.to_owned()),
                },
            }
        };
        self.submitting = true;
        self.error = None;
        state.bots.form = Some(self);
        vec![action_effect(state, request)]
    }
}

fn label(state: &AppState, f: Field) -> &'static str {
    match f {
        Name => tr(state, "Name", "名称"),
        Role => tr(state, "Responsibility", "职责"),
        Workspace => tr(state, "Default project (optional)", "默认项目（可选）"),
        Model => tr(state, "Model", "模型"),
        Thinking => tr(state, "Thinking level", "思考强度"),
        Permission => tr(state, "Permission", "权限"),
        Soul => "SOUL",
    }
}

pub(crate) fn permission_label(state: &AppState, p: PermissionProfile) -> &'static str {
    match p {
        PermissionProfile::RequestApproval => tr(state, "Request approval", "请求批准"),
        PermissionProfile::Assisted => tr(state, "Auto", "自动审批"),
        PermissionProfile::FullAccess => tr(state, "Full access", "完全访问"),
    }
}

/// What the open form knows about the selected model's Thinking capability.
#[derive(Clone, Copy)]
enum ThinkingLookup<'a> {
    /// The form's one capability query is still unanswered.
    Pending,
    /// The runtime answered, but this workspace has no projection for the
    /// effective model. No option may be invented in that case.
    Unavailable,
    /// The runtime's capability projection for the effective model.
    Known(&'a UiThinkingState),
}

enum ThinkingStatus {
    Inherit,
    Compatible,
    Incompatible {
        level: ThinkingLevel,
        available: Vec<ThinkingLevel>,
    },
    Unverified {
        level: ThinkingLevel,
    },
}

/// The effective model the Bot will use: its explicit model, else the runtime's
/// resolved default model. An unresolved default is never guessed.
fn thinking_capability<'a>(state: &'a AppState, form: &BotForm) -> ThinkingLookup<'a> {
    let Some(snapshot) = state.bots.form_settings.as_ref() else {
        // No latch means no query was sent (for example a disconnected
        // runtime), so the options are unavailable rather than "still loading".
        return if state.bots.form_settings_query.is_some() {
            ThinkingLookup::Pending
        } else {
            ThinkingLookup::Unavailable
        };
    };
    let model = form
        .model
        .clone()
        .or_else(|| snapshot.resolved_default_model.clone());
    let Some(model) = model else {
        return ThinkingLookup::Unavailable;
    };
    match snapshot
        .thinking_by_model
        .iter()
        .find(|entry| entry.model == model)
    {
        Some(entry) => match entry.ui_thinking_state.as_ref() {
            Some(capability) => ThinkingLookup::Known(capability),
            None => ThinkingLookup::Unavailable,
        },
        None => ThinkingLookup::Unavailable,
    }
}

fn thinking_level_compatible(capability: &UiThinkingState, level: ThinkingLevel) -> bool {
    // `auto` requests no reasoning override and is expressible on every model,
    // including one whose thinking is fixed or unsupported.
    if level == ThinkingLevel::Auto {
        return true;
    }
    // A level can also be proven expressible by the runtime actually putting
    // it in effect for this model, even when the selector does not show that
    // spelling (for example `high` when the model's strongest level is called
    // `max` in the selector).
    capability.access == UiThinkingAccess::Adjustable
        && (capability.choices.contains(&level) || capability.effective == level)
}

fn thinking_status(state: &AppState, form: &BotForm) -> ThinkingStatus {
    let Some(level) = form.thinking else {
        return ThinkingStatus::Inherit;
    };
    // Explicit `auto` requests no override and is valid without capability data.
    if level == ThinkingLevel::Auto {
        return ThinkingStatus::Compatible;
    }
    match thinking_capability(state, form) {
        ThinkingLookup::Known(capability) if thinking_level_compatible(capability, level) => {
            ThinkingStatus::Compatible
        }
        ThinkingLookup::Known(capability) => ThinkingStatus::Incompatible {
            level,
            available: if capability.access == UiThinkingAccess::Adjustable {
                capability.choices.clone()
            } else {
                Vec::new()
            },
        },
        ThinkingLookup::Pending | ThinkingLookup::Unavailable => {
            ThinkingStatus::Unverified { level }
        }
    }
}

fn thinking_level_label(
    state: &AppState,
    level: ThinkingLevel,
    off_mode: Option<ThinkingOffMode>,
) -> String {
    let t = state.t();
    let description = match level {
        ThinkingLevel::Auto => t.thinking_lv_auto,
        ThinkingLevel::Off if off_mode == Some(ThinkingOffMode::BetweenTools) => {
            t.thinking_lv_between_tools
        }
        ThinkingLevel::Off => t.thinking_lv_off,
        ThinkingLevel::Minimal => t.thinking_lv_minimal,
        ThinkingLevel::Low => t.thinking_lv_low,
        ThinkingLevel::Medium => t.thinking_lv_medium,
        ThinkingLevel::High => t.thinking_lv_high,
        ThinkingLevel::Max => t.thinking_lv_max,
    };
    format!("{} · {}", level.as_str(), description)
}

fn inherited_thinking_text(state: &AppState, capability: &UiThinkingState) -> String {
    let inherit = tr(state, "Follow model default", "跟随模型默认");
    if capability.effective != capability.configured {
        format!(
            "{inherit} ({} → {})",
            capability.configured, capability.effective
        )
    } else {
        format!("{inherit} ({})", capability.configured)
    }
}

fn thinking_value(state: &AppState, form: &BotForm) -> String {
    let inherit = tr(state, "Follow model default", "跟随模型默认");
    let capability = thinking_capability(state, form);
    let off_mode = match capability {
        ThinkingLookup::Known(capability) => capability.off_mode,
        ThinkingLookup::Pending | ThinkingLookup::Unavailable => None,
    };
    match form.thinking {
        Some(level) => thinking_level_label(state, level, off_mode),
        None => match capability {
            ThinkingLookup::Known(capability) => inherited_thinking_text(state, capability),
            ThinkingLookup::Pending | ThinkingLookup::Unavailable => inherit.to_owned(),
        },
    }
}

fn thinking_warning(state: &AppState, form: &BotForm) -> Option<String> {
    match thinking_status(state, form) {
        ThinkingStatus::Inherit | ThinkingStatus::Compatible => None,
        ThinkingStatus::Incompatible { level, available } => {
            let keep = tr(
                state,
                "Choose a compatible level or follow the model default; your explicit value is kept.",
                "请选择兼容级别或跟随模型默认；你的显式配置会保留。",
            );
            Some(if available.is_empty() {
                format!(
                    "{} {} · {}",
                    tr(
                        state,
                        "Thinking is not adjustable on this model:",
                        "当前模型的 Thinking 不可调整："
                    ),
                    level.as_str(),
                    keep
                )
            } else {
                let list = available
                    .iter()
                    .map(|level| level.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{} {} · {}: {} · {}",
                    tr(
                        state,
                        "Thinking is not offered by this model:",
                        "当前模型不提供 Thinking 级别："
                    ),
                    level.as_str(),
                    tr(state, "available", "可选"),
                    list,
                    keep
                )
            })
        }
        ThinkingStatus::Unverified { level } => {
            let pending = matches!(thinking_capability(state, form), ThinkingLookup::Pending);
            Some(if pending {
                format!(
                    "{} {}",
                    tr(
                        state,
                        "Checking Thinking options… current value:",
                        "正在读取 Thinking 选项… 当前值："
                    ),
                    level.as_str()
                )
            } else {
                format!(
                    "{} {} · {}",
                    tr(
                        state,
                        "Thinking options unavailable for this model; current value kept:",
                        "无法获取当前模型的 Thinking 选项；当前值保留："
                    ),
                    level.as_str(),
                    tr(
                        state,
                        "saving keeps your explicit value",
                        "保存时保留你的显式配置"
                    )
                )
            })
        }
    }
}

fn picker(state: &AppState, form: &BotForm) -> SelectionModel {
    let field = form.field();
    let mut rows = Vec::new();
    let mut current = String::new();
    match field {
        Model => {
            rows.push(SelectionOption::new(
                "",
                tr(state, "Use default model", "跟随默认模型"),
            ));
            for model in &state.available_models {
                rows.push(SelectionOption::new(model.to_string(), model.to_string()));
            }
            if let Some(model) = &form.model {
                current = model.to_string();
                if !state.available_models.contains(model) {
                    // Keep a saved model this workspace does not list visible
                    // and selectable, so Enter on the focused row cannot clear it.
                    rows.push(SelectionOption::new(
                        current.clone(),
                        format!(
                            "{current} · {}",
                            tr(state, "saved, not listed here", "已保存，当前环境未列出")
                        ),
                    ));
                }
            }
        }
        Thinking => {
            let inherit = tr(state, "Follow model default", "跟随模型默认");
            let capability = thinking_capability(state, form);
            let default_label = match capability {
                ThinkingLookup::Known(capability) => inherited_thinking_text(state, capability),
                ThinkingLookup::Pending => format!(
                    "{inherit} — {}",
                    tr(state, "checking options…", "正在读取选项…")
                ),
                ThinkingLookup::Unavailable => format!(
                    "{inherit} — {}",
                    tr(state, "options unavailable", "选项不可用")
                ),
            };
            rows.push(SelectionOption::new("", default_label));
            let off_mode = match capability {
                ThinkingLookup::Known(capability) => capability.off_mode,
                ThinkingLookup::Pending | ThinkingLookup::Unavailable => None,
            };
            if let ThinkingLookup::Known(capability) = capability
                && capability.access == UiThinkingAccess::Adjustable
            {
                for level in &capability.choices {
                    rows.push(SelectionOption::new(
                        level.as_str(),
                        thinking_level_label(state, *level, capability.off_mode),
                    ));
                }
            }
            // `auto` requests no reasoning override and is expressible on every
            // model, including a fixed or unsupported one.
            if !rows
                .iter()
                .any(|row| row.key == ThinkingLevel::Auto.as_str())
            {
                rows.push(SelectionOption::new(
                    ThinkingLevel::Auto.as_str(),
                    thinking_level_label(state, ThinkingLevel::Auto, None),
                ));
            }
            // Keep an explicit saved value visible even when the effective
            // model cannot express it. It stays disabled so Enter cannot
            // silently rewrite it; the user can still move to inherit or a
            // compatible level.
            if let Some(current_level) = form.thinking
                && !rows.iter().any(|row| row.key == current_level.as_str())
            {
                let label = thinking_level_label(state, current_level, off_mode);
                let compatible = matches!(
                    capability,
                    ThinkingLookup::Known(state) if thinking_level_compatible(state, current_level)
                );
                if compatible {
                    rows.push(SelectionOption::new(current_level.as_str(), label));
                } else {
                    let reason = match capability {
                        ThinkingLookup::Known(_) => {
                            tr(state, "not offered by this model", "该模型不提供此选项")
                        }
                        ThinkingLookup::Pending | ThinkingLookup::Unavailable => {
                            tr(state, "options unavailable", "选项不可用")
                        }
                    };
                    rows.push(
                        SelectionOption::new(current_level.as_str(), format!("{label} ({reason})"))
                            .disabled(reason),
                    );
                }
            }
            current = form
                .thinking
                .map(|level| level.as_str())
                .unwrap_or("")
                .to_owned();
        }
        Permission => {
            for mode in [
                PermissionProfile::RequestApproval,
                PermissionProfile::Assisted,
                PermissionProfile::FullAccess,
            ] {
                rows.push(SelectionOption::new(
                    mode.as_str(),
                    permission_label(state, mode),
                ));
            }
            current = form
                .permission
                .unwrap_or(PermissionProfile::RequestApproval)
                .as_str()
                .into();
        }
        _ => {}
    }
    SelectionModel::new(label(state, field), rows, false)
        .without_quick_select()
        .focus_key(&current)
}

pub(super) fn open(state: &mut AppState, bot: Option<&BotView>) -> Vec<Effect> {
    state.bots.form = Some(BotForm::new(bot));
    state.bots.form_settings = None;
    state.bots.form_settings_query = None;
    if !state.runtime_connected {
        return Vec::new();
    }
    // One capability query per form open, never a poll. The projection carries
    // every configured model of THIS runtime, so selecting another model in the
    // form needs no second request.
    let query_id = CommandId::generate();
    state.bots.form_settings_query = Some(query_id.clone());
    vec![Effect::Send(ClientCommand::QuerySettings {
        requester_session_id: state.session_id.clone(),
        query_id,
    })]
}

/// Accept the form's settings answer. A closed form, another session or an
/// answer for a superseded query is ignored without touching any state.
pub(super) fn apply_settings_loaded(
    state: &mut AppState,
    query_id: &CommandId,
    snapshot: &UiSettingsSnapshot,
) {
    if state.bots.form.is_none() || state.bots.form_settings_query.as_ref() != Some(query_id) {
        return;
    }
    state.bots.form_settings_query = None;
    state.bots.form_settings = Some(snapshot.clone());
    // If the Thinking picker is already open, rebuild its rows from the real
    // projection while keeping the row the person is on. This is still the
    // answer to the one query the form opened with — never a poll.
    let rebuild = state
        .bots
        .form
        .as_ref()
        .is_some_and(|form| form.field() == Thinking && form.picker.is_some());
    if rebuild {
        let focused = state
            .bots
            .form
            .as_ref()
            .and_then(|form| form.picker.as_ref())
            .and_then(|picker| picker.focused_key())
            .map(str::to_owned)
            .unwrap_or_default();
        let mut refreshed = {
            let form = state.bots.form.as_ref().expect("form is open");
            picker(state, form)
        };
        refreshed = refreshed.focus_key(&focused);
        if let Some(form) = state.bots.form.as_mut() {
            form.picker = Some(refreshed);
        }
    }
}

pub(crate) fn insert_text(state: &mut AppState, text: &str) {
    if state.bots.nav.searching {
        navigation::insert(state, text);
        return;
    }
    if let Some(form) = &mut state.bots.form {
        if form.submitting || form.confirm.is_some() {
            return;
        }
        if let Some(picker) = &mut form.picker {
            picker.insert_query_text(text);
        } else if let Some(input) = form.text_mut() {
            input.insert_str(text);
        }
    } else {
        group::insert_text(state, text);
    }
}

fn select(state: &AppState, form: &mut BotForm, key: KeyEvent) {
    let field = form.field();
    let picker = form.picker.as_mut().unwrap();
    if key.code == KeyCode::Tab {
        form.picker = None;
        return;
    }
    let result = picker.on_key(key);
    let value = match result {
        SelectionOutcome::None => return,
        SelectionOutcome::Cancel => {
            form.picker = None;
            return;
        }
        SelectionOutcome::Confirm(value) => value,
    };
    match field {
        Model => {
            if value.is_empty() {
                form.model = None;
            } else if let Some(model) = state
                .available_models
                .iter()
                .find(|m| m.to_string() == value)
                .cloned()
            {
                form.model = Some(model);
            }
            // Selecting the saved model (or any unknown key) keeps the current
            // model; only the explicit inherit row clears it.
            form.picker = None;
        }
        Thinking => {
            // The inherit row clears the override; an explicit level sets it.
            // An unknown key never rewrites the saved value.
            if value.is_empty() {
                form.thinking = None;
            } else if let Some(level) = ThinkingLevel::parse(&value) {
                form.thinking = Some(level);
            }
            form.picker = None;
        }
        Permission => {
            let p = PermissionProfile::parse(&value);
            if p == Some(PermissionProfile::FullAccess) && p != form.permission {
                form.confirm = Some(tr(
                    state,
                    "Full access bypasses sandbox limits and approvals. y confirm / Esc cancel",
                    "完全访问将跳过沙箱限制和审批。y 确认 / Esc 取消",
                ));
            } else {
                form.permission = p;
            }
            form.picker = None;
        }
        _ => {}
    }
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(mut form) = state.bots.form.take() else {
        return vec![];
    };
    if form.submitting {
        state.bots.form = Some(form);
        return vec![];
    }
    if form.confirm.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char('n' | 'N') => form.confirm = None,
            KeyCode::Char('y' | 'Y') => {
                if form.field() == Permission {
                    form.permission = Some(PermissionProfile::FullAccess);
                }
                form.confirm = None;
            }
            _ => {}
        }
    } else if form.picker.is_some() {
        select(state, &mut form, *key);
    } else {
        match key.code {
            KeyCode::Esc => {
                state.bots.form_settings_query = None;
                state.bots.form_settings = None;
                return vec![];
            }
            KeyCode::F(2) if form.editing.is_none() => {
                form.advanced = !form.advanced;
                form.focus = form.focus.min(form.fields().len() - 1);
            }
            KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % form.fields().len(),
            KeyCode::BackTab | KeyCode::Up => form.focus = form.focus.saturating_sub(1),
            KeyCode::Enter => return form.submit(state),
            KeyCode::Char(' ') if matches!(form.field(), Model | Thinking | Permission) => {
                form.picker = Some(picker(state, &form));
            }
            _ => {
                if let Some(input) = form.text_mut() {
                    input.apply_editing_key(*key);
                }
            }
        }
    }
    state.bots.form = Some(form);
    vec![]
}

pub(super) fn hint(state: &AppState) -> &'static str {
    let form = state.bots.form.as_ref().unwrap();
    if form.confirm.is_some() {
        tr(state, "y confirm · Esc cancel", "y 确认 · Esc 取消")
    } else if form.picker.is_some() {
        tr(
            state,
            "↑↓ move · Enter choose · Esc back",
            "↑↓ 选择 · Enter 确认 · Esc 返回",
        )
    } else if form.editing.is_some() {
        tr(
            state,
            "Enter save · Tab/↓ next · Space choose · Esc cancel",
            "Enter 保存 · Tab/↓ 下一项 · 空格选择 · Esc 取消",
        )
    } else {
        tr(
            state,
            "Enter create & chat · Tab/↓ next · F2 more · Esc cancel",
            "Enter 创建并对话 · Tab/↓ 下一项 · F2 高级 · Esc 取消",
        )
    }
}

// Keep the cursor and its neighbors on screen even for a long pasted line.
pub(super) fn input_line(input: &Composer, width: usize) -> String {
    let (before, after) = input.text().split_at(input.cursor_byte());
    let before = before.replace(['\t', '\r', '\n'], " ");
    let after = after.replace(['\t', '\r', '\n'], " ");
    let mut left = width.saturating_sub(1 + after.width().min(width / 3));
    let mut start = before.len();
    for (i, g) in before.grapheme_indices(true).rev() {
        let Some(remaining) = left.checked_sub(g.width()) else {
            break;
        };
        start = i;
        left = remaining;
    }
    format!("{}▏{after}", &before[start..])
}

fn display(state: &AppState, form: &BotForm, field: Field, width: usize) -> String {
    if field == form.field() {
        match field {
            Role => return input_line(&form.role, width),
            Name if form.editing.is_some() || !form.name.text().is_empty() => {
                return input_line(&form.name, width);
            }
            Workspace if !form.workspace.text().is_empty() => {
                return input_line(&form.workspace, width);
            }
            Soul => return input_line(&form.soul, width),
            _ => {}
        }
    }
    let value = value(state, form, field).replace(['\r', '\n', '\t'], " ");
    if matches!(field, Model | Thinking) {
        return crate::render::truncate_display(&value, width);
    }
    if field == Workspace {
        let lead = if field == form.field() { "▏" } else { "" };
        format!(
            "{lead}{}",
            fit_path(&value, width.saturating_sub(lead.width()))
        )
    } else if field == Name && field == form.field() {
        format!("▏{value}")
    } else {
        value
    }
}

fn value(state: &AppState, form: &BotForm, field: Field) -> String {
    let default = tr(state, "Default", "默认");
    match field {
        Role => form.role.text().into(),
        Name if form.editing.is_some() => form.name.text().into(),
        Name => form.name(state),
        Workspace if form.workspace.text().is_empty() => {
            tr(state, "No project (optional default)", "无项目（可选默认）").into()
        }
        Workspace => form.workspace.text().into(),
        Model => form
            .model
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| default.into()),
        Thinking => thinking_value(state, form),
        Permission => permission_label(
            state,
            form.permission
                .unwrap_or(PermissionProfile::RequestApproval),
        )
        .into(),
        Soul => form.soul.text().into(),
    }
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let Some(form) = state.bots.form.as_ref() else {
        return;
    };
    let page = crate::secondary::SecondaryPage {
        title: if form.editing.is_some() {
            tr(state, "Edit Bot", "编辑 Bot")
        } else {
            tr(state, "Create Bot", "新建 Bot")
        },
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: hint(state),
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let Some(form) = state.bots.form.as_ref() else {
        return;
    };
    let body = layout.content;
    let theme = &state.theme;
    if let Some(msg) = form.confirm {
        frame.render_widget(
            Paragraph::new(msg)
                .style(Style::default().fg(theme.status.warning))
                .wrap(Wrap { trim: true }),
            body,
        );
        return;
    }
    let mut lines = vec![];
    let active = Style::default()
        .fg(theme.accent.primary)
        .add_modifier(Modifier::BOLD);
    let mut focus = 0;
    if let Some(p) = &form.picker {
        lines.push(Line::styled(format!("{}  {}", p.title, p.query()), active));
        let rows = p.visible_rows();
        if rows.is_empty() {
            lines.push(Line::from(tr(state, "No choices available", "暂无可选项")));
        }
        for (_, row, on) in rows {
            if on {
                focus = lines.len();
            }
            let marker = if on { "›" } else { " " };
            let label = crate::render::truncate_display(
                &row.label,
                (body.width as usize).saturating_sub(2).max(1),
            );
            lines.push(Line::styled(
                format!("{marker} {label}"),
                if on { active } else { Style::default() },
            ));
        }
    } else {
        for (i, &field) in form.fields().iter().enumerate() {
            let on = i == form.focus;
            if on {
                focus = i
            }
            let marker = if on { "›" } else { " " };
            let prefix = format!("{marker} {}  ", label(state, field));
            let v = display(
                state,
                form,
                field,
                (body.width as usize).saturating_sub(prefix.width()),
            );
            lines.push(Line::styled(
                format!("{prefix}{v}"),
                if on { active } else { Style::default() },
            ));
        }
        if (form.editing.is_some() || form.advanced)
            && let Some(warning) = thinking_warning(state, form)
        {
            for line in crate::render::wrap(&warning, (body.width as usize).max(1)) {
                lines.push(Line::styled(
                    line,
                    Style::default().fg(theme.status.warning),
                ));
            }
        }
        let info = if form.editing.is_some() {
            tr(
                state,
                "Description leaves SOUL intact. s edits SOUL separately. Tools, Skills, MCP and knowledge follow the ordinary Agent.",
                "职责不会覆盖 SOUL，可在列表按 s 单独编辑。工具、Skills、MCP 与知识沿用普通 Agent 能力。",
            )
        } else if form.advanced {
            tr(
                state,
                "Space selects model, thinking or permission.",
                "空格选择模型、Thinking 或权限。",
            )
        } else if form.model.is_some()
            || form.thinking.is_some()
            || form.permission.is_some()
            || !form.soul.text().trim().is_empty()
        {
            tr(
                state,
                "Custom settings · F2 to review",
                "已自定义高级设置 · F2 查看",
            )
        } else {
            tr(
                state,
                "Optional role · Default model · Request approval",
                "职责选填 · 默认模型 · 请求批准",
            )
        };
        lines.push(Line::styled(
            info,
            Style::default().fg(theme.text.secondary),
        ));
        if form.submitting {
            lines.push(Line::from(tr(state, "Saving…", "正在保存…")));
            focus = lines.len() - 1;
        }
        if let Some(msg) = &form.error {
            lines.push(Line::styled(
                msg.replace('\n', " "),
                Style::default().fg(theme.status.error),
            ));
            focus = lines.len() - 1;
        }
    }
    let start = focus.saturating_add(1).saturating_sub(body.height as usize);
    frame.render_widget(Paragraph::new(lines).scroll((start as u16, 0)), body);
}
