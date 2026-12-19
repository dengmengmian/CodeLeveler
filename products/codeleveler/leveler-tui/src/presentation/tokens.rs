//! Shared single-glyph presentation tokens.
//!
//! These are the markers that appear on many surfaces. Keeping them here means
//! "the current row" looks the same in a picker, a popup and a clarification
//! instead of each surface spelling it differently.

/// The one marker for **the current focus/selection row** on overlay surfaces:
/// picker cursors, popup selection, approval choices and clarification options
/// all use it.
///
/// Deliberately not `›` (the composer/list cursor, which stays distinct so an
/// open overlay cannot be confused with the composer prompt); tool-summary
/// disclosures anchor on the status dot and reveal their expand/collapse hint
/// only on hover or keyboard focus (see [`super::disclosure`]).
pub const FOCUS_CURSOR: &str = "❯";
