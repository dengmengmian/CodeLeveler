//! Confirming the Plan page is an explicit user action that runs Chat.
//!
//! The Plan page is read-only. Enter on it confirms the declared plan for
//! execution; the command must carry the plan body and must not be a Goal
//! entry. Goal entry is `/goal` or the mode picker, never this key.

use super::*;
use crate::action::Effect;
use crate::screen::Screen;
use crate::state::Boot;
use leveler_client_protocol::{PlanStepStatus, SessionId, UiPlan, UiPlanStep};

fn state_with_plan() -> AppState {
    let mut state = AppState::new(
        crate::theme::Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: crate::i18n::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    state.size = (80, 40);
    state.collaboration = "plan".into();
    state.plan = Some(UiPlan {
        steps: vec![
            UiPlanStep {
                index: 1,
                description: "add power".into(),
                status: PlanStepStatus::Pending,
            },
            UiPlanStep {
                index: 2,
                description: "run the tests".into(),
                status: PlanStepStatus::Pending,
            },
        ],
        state: leveler_client_protocol::UiPlanState::Active,
    });
    state
}

#[test]
fn enter_on_the_plan_page_confirms_the_plan_for_chat() {
    let mut state = state_with_plan();
    state.active_screen = Screen::Plan;
    let effects = reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
    );
    match effects.as_slice() {
        [
            Effect::Send(ClientCommand::ConfirmPlan {
                session_id,
                content,
            }),
        ] => {
            assert_eq!(session_id, &state.session_id);
            assert!(
                content.contains("1. add power") && content.contains("2. run the tests"),
                "the confirmed plan must carry the declared steps: {content}"
            );
        }
        other => panic!("Enter on the Plan page must confirm it for Chat: {other:?}"),
    }
}

#[test]
fn enter_on_the_plan_page_without_a_plan_does_nothing() {
    let mut state = state_with_plan();
    state.plan = None;
    state.active_screen = Screen::Plan;
    let effects = reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
    );
    assert!(
        effects.is_empty(),
        "there is no proposal to confirm: {effects:?}"
    );
}

#[test]
fn enter_on_the_plan_page_is_inert_in_chat_and_goal() {
    for axis in ["chat", "goal"] {
        let mut state = state_with_plan();
        state.collaboration = axis.into();
        state.active_screen = Screen::Plan;
        let effects = reduce(
            &mut state,
            Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
        );
        assert!(
            effects.is_empty(),
            "{axis}: opening or Enter on the plan detail page must not confirm implementation: {effects:?}"
        );
    }
}

#[test]
fn enter_on_the_plan_page_is_inert_while_a_turn_is_running() {
    let mut state = state_with_plan();
    state.status = leveler_client_protocol::RuntimeStatus::Busy;
    state.active_screen = Screen::Plan;
    let effects = reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
    );
    assert!(
        effects.is_empty(),
        "a busy plan cannot be confirmed: {effects:?}"
    );
}

#[test]
fn an_archived_plan_in_plan_mode_still_confirms_the_latest_declared_steps() {
    let mut state = state_with_plan();
    let archived = state.plan.take().unwrap();
    state.transcript.push_plan(archived);
    state.active_screen = Screen::Plan;
    let effects = reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
    );
    match effects.as_slice() {
        [Effect::Send(ClientCommand::ConfirmPlan { content, .. })] => {
            assert!(content.contains("1. add power"), "{content}");
            assert!(content.contains("2. run the tests"), "{content}");
        }
        other => panic!("the latest declared plan is the proposal: {other:?}"),
    }
}

#[test]
fn a_historical_plan_detail_does_not_confirm_the_hidden_latest_plan() {
    let mut state = state_with_plan();
    let archived = state.plan.take().unwrap();
    state.transcript.push_plan(archived);
    state.plan_detail_item = Some(0);
    state.active_screen = Screen::Plan;
    let effects = reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::empty())),
    );
    assert!(
        effects.is_empty(),
        "viewing a historical plan must not confirm a different plan: {effects:?}"
    );
}
