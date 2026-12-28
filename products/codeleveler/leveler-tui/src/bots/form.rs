//! Local form drafts. Only a confirmed save sends a typed Bot command.
use super::*;
use crate::composer::Composer;
use crate::overlay::{SelectionModel, SelectionOption, SelectionOutcome};
use crate::presentation::path::fit_path;
use leveler_model::ModelRef;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Role,
    Workspace,
    Model,
    Permission,
    Tools,
    Skills,
    Mcp,
    Read,
    Write,
    Soul,
}

use Field::*;

const CREATE: [Field; 11] = [
    Role, Name, Workspace, Model, Permission, Tools, Skills, Mcp, Read, Write, Soul,
];
const EDIT: [Field; 10] = [
    Name, Role, Workspace, Model, Permission, Tools, Skills, Mcp, Read, Write,
];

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
    permission: Option<PermissionProfile>,
    grants: [Option<Vec<String>>; 5],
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
            permission: config.map(|c| c.permission_mode),
            grants: [
                config.map(|c| c.allowed_tools.clone()),
                config.map(|c| c.allowed_skills.clone()),
                config.map(|c| c.allowed_mcp.clone()),
                config.map(|c| c.knowledge_read.clone()),
                config.map(|c| c.knowledge_write.clone()),
            ],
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
    fn scope(field: Field) -> Option<usize> {
        [Tools, Skills, Mcp, Read, Write]
            .iter()
            .position(|f| *f == field)
    }
    fn granted(&self, field: Field) -> Option<&[String]> {
        self.grants[Self::scope(field)?].as_deref()
    }
    fn name(&self, state: &AppState) -> String {
        if self.manual && !self.name.text().trim().is_empty() {
            return self.name.text().trim().to_owned();
        }
        let first = self
            .role
            .text()
            .trim()
            .split(['\n', '\r', '，', '。', '！', '？', '；', ',', '!', '?', ';'])
            .next()
            .unwrap_or_default()
            .trim();
        let first = first
            .strip_prefix("帮我")
            .or_else(|| first.strip_prefix("Please "))
            .unwrap_or(first)
            .trim();
        if first.is_empty() {
            return tr(state, "General assistant", "通用助手").into();
        }
        let limit = if first.is_ascii() { 32 } else { 12 };
        let mut words = first.chars().map(|c| if c.is_control() { ' ' } else { c });
        let mut name: String = words.by_ref().take(limit).collect();
        if words.next().is_some_and(|c| !c.is_whitespace())
            && let Some(end) = name.rfind(char::is_whitespace)
        {
            name.truncate(end);
        }
        name.trim().to_owned()
    }

    fn local(&self, state: &AppState) -> bool {
        state.repository.as_deref().is_some_and(|path| {
            self.workspace.text().trim().is_empty() || self.workspace.text().trim() == path
        })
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
        let [tools, skills, mcp, read, write] = self.grants.clone();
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
                        permission_mode: self.permission.expect("editing has an explicit profile"),
                        allowed_tools: tools.unwrap_or_default(),
                        allowed_skills: skills.unwrap_or_default(),
                        allowed_mcp: mcp.unwrap_or_default(),
                        knowledge_read: read.unwrap_or_default(),
                        knowledge_write: write.unwrap_or_default(),
                    },
                    default_workspace_change: change,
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
                    permission_mode: self.permission,
                    soul: (!soul.is_empty()).then(|| soul.to_owned()),
                    allowed_tools: tools,
                    allowed_skills: skills,
                    allowed_mcp: mcp,
                    knowledge_read: read,
                    knowledge_write: write,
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
        Permission => tr(state, "Permission", "权限"),
        Tools => tr(state, "Tools", "工具"),
        Skills => "Skills",
        Mcp => "MCP",
        Read => tr(state, "Read knowledge", "知识读取"),
        Write => tr(state, "Write knowledge", "知识写入"),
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
            }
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
        Tools => {
            for &name in &state.bots.tools.0 {
                rows.push(SelectionOption::new(name, name.replace('_', " ")));
            }
        }
        Skills if form.local(state) => {
            if let Some(registry) = crate::skills::registry_for(state) {
                for skill in crate::skills::rows(&registry) {
                    use crate::skills::SkillSection::*;
                    let status = match skill.section {
                        Available => "",
                        Disabled => state.t().skills.section_disabled,
                        Untrusted => state.t().skills.section_untrusted,
                        Invalid => state.t().skills.section_invalid,
                        Problem => continue,
                    };
                    rows.push(SelectionOption::new(
                        &skill.name,
                        format!("{} {status}", skill.name),
                    ));
                }
            }
        }
        Mcp if form.local(state) => {
            for server in &state.mcp.servers {
                rows.push(SelectionOption::new(
                    &server.name,
                    format!(
                        "{} · {}",
                        server.name,
                        if server.enabled {
                            tr(state, "Enabled", "已启用")
                        } else {
                            tr(state, "Disabled", "已停用")
                        }
                    ),
                ));
            }
        }
        Read | Write => {
            rows.push(SelectionOption::new(
                "*",
                tr(state, "Entire MindSpace", "整个知识空间"),
            ));
            if form.local(state)
                && let Some(status) = &state.mindspace.status
            {
                for dir in &status.directories {
                    if dir.path.is_empty() {
                        continue;
                    }
                    rows.push(SelectionOption::new(
                        format!("{}/", dir.path.trim_end_matches('/')),
                        &dir.path,
                    ));
                }
            }
        }
        _ => {}
    }
    for value in form.granted(field).unwrap_or_default() {
        if !rows.iter().any(|r| r.key == *value) {
            let fixed = field == Tools && state.bots.tools.1.contains(&value.as_str());
            let status = if fixed {
                tr(state, "Always enabled", "始终启用")
            } else {
                tr(state, "Unavailable, kept", "未发现，已保留")
            };
            let row = SelectionOption::new(value, format!("{value} · {status}"));
            rows.push(if fixed { row.disabled(status) } else { row });
        }
    }
    SelectionModel::new(label(state, field), rows, field != Permission)
        .without_quick_select()
        .focus_key(&current)
}

fn catalogs(state: &mut AppState) -> Vec<Effect> {
    if !state.runtime_connected
        || !state
            .bots
            .form
            .as_ref()
            .is_some_and(|form| form.local(state))
    {
        return vec![];
    }
    let mut effects = crate::mcp::reload(state);
    if state.mindspace.status_query.is_none() {
        effects.push(crate::mindspace::send_status_query(state, Instant::now()));
    }
    effects
}

pub(super) fn open(state: &mut AppState, bot: Option<&BotView>) -> Vec<Effect> {
    state.bots.form = Some(BotForm::new(bot));
    if bot.is_some() {
        catalogs(state)
    } else {
        vec![]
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
            form.model = state
                .available_models
                .iter()
                .find(|m| m.to_string() == value)
                .cloned();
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
        _ => {
            let Some(i) = BotForm::scope(field) else {
                return;
            };
            let list = form.grants[i].get_or_insert_default();
            if list.contains(&value) {
                list.retain(|v| *v != value);
            } else if value == "*" && matches!(field, Read | Write) {
                form.confirm = Some(if field == Write {
                    tr(
                        state,
                        "Allow writing all knowledge? y / Esc",
                        "允许写入整个知识空间？y 确认 / Esc 取消",
                    )
                } else {
                    tr(
                        state,
                        "Allow reading all knowledge? y / Esc",
                        "允许读取整个知识空间？y 确认 / Esc 取消",
                    )
                });
            } else {
                list.retain(|v| v != "*");
                list.push(value);
            }
        }
    }
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(mut form) = state.bots.form.take() else {
        return vec![];
    };
    let mut load = false;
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
                } else if let Some(i) = BotForm::scope(form.field()) {
                    form.grants[i] = Some(vec!["*".into()]);
                }
                form.confirm = None;
            }
            _ => {}
        }
    } else if form.picker.is_some() {
        select(state, &mut form, *key);
    } else {
        match key.code {
            KeyCode::Esc => return vec![],
            KeyCode::F(2) if form.editing.is_none() => {
                form.advanced = !form.advanced;
                form.focus = form.focus.min(form.fields().len() - 1);
                load = form.advanced;
            }
            KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % form.fields().len(),
            KeyCode::BackTab | KeyCode::Up => form.focus = form.focus.saturating_sub(1),
            KeyCode::Enter => return form.submit(state),
            KeyCode::Char(' ')
                if matches!(
                    form.field(),
                    Model | Permission | Tools | Skills | Mcp | Read | Write
                ) =>
            {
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
    if load { catalogs(state) } else { vec![] }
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
        Permission => permission_label(
            state,
            form.permission
                .unwrap_or(PermissionProfile::RequestApproval),
        )
        .into(),
        Soul => form.soul.text().into(),
        _ => form
            .granted(field)
            .map(|v| format!("{}  {}", v.len(), v.join(" · ")))
            .unwrap_or_else(|| default.into()),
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
        let selected = form.granted(form.field()).unwrap_or_default();
        for (_, row, on) in rows {
            if on {
                focus = lines.len();
            }
            let marker = if on { "›" } else { " " };
            let check = if BotForm::scope(form.field()).is_none() {
                ""
            } else if selected.contains(&row.key) {
                "[x] "
            } else {
                "[ ] "
            };
            lines.push(Line::styled(
                format!("{marker} {check}{}", row.label),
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
        let info = if form.editing.is_some() {
            tr(
                state,
                "Description leaves SOUL intact. s edits SOUL separately.",
                "职责不会覆盖 SOUL，可在列表按 s 单独编辑。",
            )
        } else if form.advanced {
            tr(
                state,
                "Space selects options. A custom tool set replaces defaults.",
                "空格选择选项。自选工具将替换默认工具。",
            )
        } else if form.model.is_some()
            || form.permission.is_some()
            || form.grants.iter().any(Option::is_some)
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
