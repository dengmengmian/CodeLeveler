//! Transient unattended-grant review. A read can only release the exact
//! request confirmed by the user, never synthesize a new grant.
use super::*;
use leveler_client_protocol::bot::{BotConfig, BotLifecycle, BotView};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    id: String,
    name: String,
    version: u64,
    config: BotConfig,
}

#[derive(Debug, Clone)]
pub(super) struct Review {
    request: Box<BotRequest>,
    scope: Option<Scope>,
    draft: bool,
    verified: bool,
}

pub(super) fn begin(state: &mut AppState, request: BotRequest, draft: bool) {
    let Some(form) = state.bot_automations.form.as_mut() else {
        return;
    };
    form.review_grant = Some(Review {
        request: Box::new(request),
        scope: None,
        draft,
        verified: false,
    });
    form.submitting = false;
    form.error = None;
    state.bot_automations.list_query = None;
    state.bot_automations.last_refresh = Some(Instant::now());
    state.screen_scroll = 0;
}

pub(super) fn active(state: &AppState) -> bool {
    state
        .bot_automations
        .form
        .as_ref()
        .is_some_and(|f| f.review_grant.is_some())
}

pub(super) fn cancel(state: &mut AppState, invalid: bool) {
    let error = invalid.then(|| {
        tr(
            state,
            "Scope changed or unavailable. Review again before granting.",
            "权限或规则已变更，或暂时不可用，请重新确认授权。",
        )
        .to_string()
    });
    let page = &mut state.bot_automations;
    let Some(form) = page.form.as_mut() else {
        return;
    };
    let Some(review) = form.review_grant.take() else {
        return;
    };
    page.action_query = None;
    state.screen_scroll = 0;
    if review.draft {
        form.submitting = false;
        form.error = error;
        if let Some(choice) = form.fields.iter_mut().find(|f| f.key == "grant") {
            choice.value = "no".into();
        }
    } else {
        page.form = None;
        page.error = error;
    }
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) {
    if !state.runtime_connected || state.bot_automations.last_refresh.is_none() {
        cancel(state, true);
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('n' | 'N') => cancel(state, false),
        KeyCode::Char('y' | 'Y') if state.bot_automations.action_query.is_none() => {
            if let Some(form) = state.bot_automations.form.as_mut()
                && form
                    .review_grant
                    .as_ref()
                    .is_some_and(|review| review.scope.is_some())
            {
                form.submitting = true;
            }
        }
        _ => {}
    }
}

pub(super) fn response(state: &mut AppState, bot: &BotView) {
    let Some(form) = state.bot_automations.form.as_mut() else {
        return;
    };
    let Some(review) = form.review_grant.as_mut() else {
        return;
    };
    let scope = Scope {
        id: bot.id.to_string(),
        name: bot.name.clone(),
        version: bot.config_version,
        config: bot.config.clone(),
    };
    if bot.lifecycle != BotLifecycle::Active
        || form
            .editing
            .as_ref()
            .is_some_and(|rule| rule.bot_id != bot.id)
        || (form.editing.is_none()
            && state.bot_automations.bot_ref != scope.id
            && state.bot_automations.bot_ref != scope.name)
    {
        cancel(state, true);
    } else if !form.submitting {
        review.scope = Some(scope);
    } else if review.scope.as_ref() == Some(&scope) {
        review.verified = true;
    } else {
        cancel(state, true);
    }
}

pub(super) fn next(state: &mut AppState) -> Option<Effect> {
    if !state.runtime_connected
        || state.bot_automations.last_refresh.is_none()
        || state.active_screen != Screen::BotAutomations
    {
        cancel(state, true);
        return None;
    }
    let page = &mut state.bot_automations;
    if page.action_query.is_some() {
        return None;
    }
    let form = page.form.as_mut()?;
    let review = form.review_grant.as_ref()?;
    if review.verified {
        let mut review = form.review_grant.take()?;
        let scope = review.scope?;
        match review.request.as_mut() {
            BotRequest::AutomationCreate {
                bot_ref, create, ..
            } => {
                *bot_ref = scope.id;
                create.expected_bot_version = Some(scope.version);
            }
            BotRequest::AutomationUpdate { update, .. } => {
                update.expected_bot_version = Some(scope.version)
            }
            _ => unreachable!("only automation writes require an unattended grant"),
        }
        // A rejected or interrupted write retains the draft, never its authorization.
        if let Some(choice) = form.fields.iter_mut().find(|f| f.key == "grant") {
            choice.value = "no".into();
        }
        if !review.draft {
            page.form = None;
        }
        state.screen_scroll = 0;
        return Some(action_effect(state, *review.request));
    }
    if review.scope.is_none() || form.submitting {
        let bot_ref = review
            .scope
            .as_ref()
            .map(|s| s.id.clone())
            .or_else(|| form.editing.as_ref().map(|r| r.bot_id.to_string()))
            .unwrap_or_else(|| page.bot_ref.clone());
        return Some(action_effect(state, BotRequest::Get { bot_ref }));
    }
    None
}

pub(super) fn lines(
    state: &AppState,
    form: &AutomationForm,
    review: &Review,
) -> Vec<Line<'static>> {
    let Some(scope) = &review.scope else {
        return vec![Line::from(tr(
            state,
            "Reading current permissions…",
            "正在读取当前权限…",
        ))];
    };
    let config = &scope.config;
    let mut lines = vec![
        Line::styled(
            tr(
                state,
                "Allow unattended runs and external effects?",
                "授权无人值守运行与外部操作？",
            ),
            Style::default()
                .fg(state.theme.status.error)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(if form.submitting {
            tr(state, "Verifying current permissions…", "正在核对当前权限…")
        } else {
            tr(
                state,
                "Tools may change files or contact external services. Press y to grant or Esc to cancel.",
                "工具可能写入文件或调用外部服务。按 y 授权，Esc 取消。",
            )
        }),
        Line::from(format!(
            "Bot · {} · v{} · {}",
            scope.name,
            scope.version,
            crate::bots::permission_label(state, config.permission_mode)
        )),
        Line::from(format!(
            "{} · {}",
            config
                .default_workspace
                .as_deref()
                .unwrap_or(tr(state, "No project", "无项目")),
            config
                .model
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| tr(state, "Default model", "默认模型").into())
        )),
    ];
    if review.draft {
        for field in &form.fields {
            if field.key != "grant" {
                lines.push(Line::from(format!("{} · {}", field.label, field.value)));
            }
        }
    }
    let mut capabilities = vec![];
    for (label, values) in [
        (tr(state, "Tools", "工具"), &config.allowed_tools),
        ("Skills", &config.allowed_skills),
        ("MCP", &config.allowed_mcp),
        (
            tr(state, "Knowledge read", "知识读取"),
            &config.knowledge_read,
        ),
        (
            tr(state, "Knowledge write", "知识写入"),
            &config.knowledge_write,
        ),
    ] {
        capabilities.push(Line::from(if values.is_empty() {
            format!("{label} (0)")
        } else {
            format!("{label} ({}) · {}", values.len(), values.join(" · "))
        }));
    }
    if !review.draft
        && let Some(rule) = form.editing.as_ref()
    {
        lines.extend(rule_lines(state, rule, &state.theme, capabilities));
    } else {
        lines.extend(capabilities);
        lines.push(Line::from(format!("Bot · {}", scope.id)));
    }
    lines
}
