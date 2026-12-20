//! `leveler-server` — the Server Mode product host.
//!
//! This crate is the HTTP REST + SSE adapter over the existing CodeLeveler
//! runtime. It never implements a second Agent Runtime, Session/Turn state
//! machine, persistence layer or execution authority: every operation maps to
//! the public `leveler-app` / `leveler-local-transport` / `leveler-client-protocol`
//! contracts, with its own authentication, authorization and lifecycle policy.
#![forbid(unsafe_code)]

pub mod auth;
pub mod bootstrap;
pub mod config;
pub mod host;
pub mod http;
pub mod lock;
pub mod policy;
pub mod state;

pub use config::{ServerConfig, ServerOptions};
pub use host::{ServerHost, ShutdownOutcome, run};
