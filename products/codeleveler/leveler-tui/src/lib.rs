//! `leveler-tui` — the CodeLeveler interactive terminal UI .
//!
//! A Ratatui/Crossterm/Tokio terminal shell built on a single-direction data
//! flow: terminal + runtime events become [`Action`]s, the [`reduce`] function
//! folds them into [`AppState`], and [`render`] draws it. The UI talks to the
//! runtime **only** through [`leveler_client_protocol`] — never provider, tool,
//! or storage internals .
//!
//! [`Action`]: action::Action
//! [`reduce`]: reducer::reduce
//! [`AppState`]: state::AppState
//! [`render`]: render::render
#![forbid(unsafe_code)]

pub mod action;
pub mod active_goal;
pub mod activity;
mod activity_stream;
mod artifact_ref;
pub mod away_summary;
pub mod bot_automation;
pub mod bot_work;
pub mod bots;
pub mod btw;
pub mod clean;
pub mod clipboard;
mod code_block;
pub mod composer;
pub mod context;
pub mod context_grid;
#[cfg(test)]
mod context_statistics_contract;
pub mod conversation;
mod diff_view;
pub mod doctor;
pub mod exit;
pub mod external_editor;
pub mod find;
pub mod fold;
pub mod foreign_session;
pub mod help;
pub mod history_search;
pub mod i18n;
mod image_preview;
mod input_guard;
mod interactive_terminal;
mod issue;
pub mod layout;
pub mod markdown;
pub mod mcp;
pub mod memory;
pub mod mindspace;
pub mod motion;
pub mod multi_agent;
mod observability;
pub mod output_view;
pub mod overlay;
pub mod pending_inputs;
mod pending_steer;
#[cfg(test)]
mod perf_bench;
mod plan_cell;
mod presentation;
pub mod profile;
pub mod query_track;
pub mod record;
pub mod reducer;
pub mod render;
pub(crate) mod review_result;
mod runtime_status;
pub mod schedules;
pub mod screen;
mod secondary;
mod selection;
pub mod shell_mode;
pub(crate) mod shell_render;

/// Rows one user-shell output window shows before it scrolls. Public because it
/// is the product's fixed window height: a client test asserting "the record
/// stopped growing" must describe the same bound the renderer paints.
pub use shell_render::SHELL_OUTPUT_WINDOW_ROWS;
pub mod settings;
pub mod skills;
mod splash;
pub mod state;
mod status_line;
pub mod suggestion;
pub mod tasks;
pub mod terminal;
pub mod terminal_diagnostics;
mod terminal_title;
pub mod theme;
mod theme_config;
mod tool_cell;
mod tool_result;
pub mod tool_taxonomy;
pub mod transcript;
/// `/trust`: the human surface over project definition trust.
pub mod trust;
pub mod unfinished_goals;
pub mod update;
mod url_link;
pub mod usage;
#[cfg(test)]
mod ux_experiment;
mod wait_status;
mod workbench;
pub(crate) mod workspace;

mod run;

pub use action::{CleanHost, UrlOpener};
pub use exit::ClientExitScope;
pub use i18n::Locale;
pub use observability::LIVE_REFRESH_INTERVAL;
pub use run::{TuiError, TuiExit, run, run_with_bot_tools};
pub use state::Boot;
pub use theme::{Theme, ThemeId, preview_theme};
pub use theme_config::{load_theme_id, save_theme_id};
