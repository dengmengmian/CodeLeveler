//! Conversation view state: everything the viewport and its interactions own.
//!
//! This is PRESENTATION state — none of it enters the canonical transcript,
//! the event log, or resume/replay. Domain state (transcript items, plan,
//! runtime status) stays on `AppState`; this struct holds only "how the user
//! is currently looking at / touching the conversation".

use ratatui::text::Line;

/// Everything `build_conversation_lines` reads that can change its output.
/// When unchanged, the previously wrapped lines are reused verbatim. The
/// transcript is captured by its monotonic `version`, so any in-place item
/// edit invalidates the cache.
#[derive(Debug, PartialEq, Clone)]
pub struct ConvKey {
    pub(crate) version: u64,
    pub(crate) width: usize,
    pub(crate) theme_id: crate::theme::ThemeId,
    pub(crate) monochrome: bool,
    pub(crate) locale: crate::i18n::Locale,
    pub(crate) tools_expanded: bool,
    /// The call an open approval is holding. Part of the key because opening or
    /// answering an approval changes a transcript ROW (§11), and a cache that
    /// did not notice would keep painting `◌` over a command nobody has
    /// authorised — or `等待批准` after it was allowed.
    pub(crate) awaiting_approval: Option<leveler_client_protocol::ToolCallId>,
    /// The app's turn clock. Running rows (a command's elapsed, a sub-agent's
    /// run time) are painted from it, so a new second is a new frame even when
    /// no transcript event arrived. Constant while idle.
    pub(crate) elapsed_secs: u64,
    pub(crate) model_processing_secs: Option<u64>,
    /// Bumped whenever a view-time exploration fold is opened or closed. The
    /// fold set itself lives on the view; the cache key reads this counter so
    /// a toggle repaints without the transcript changing.
    pub(crate) fold_version: u64,
    /// The command row holding the keyboard focus, when the Command workbench
    /// focus is active. Part of the key because focus paints the row's opener
    /// (§11), and a cache that did not notice would keep two rows marked.
    pub(crate) focused_command: Option<leveler_client_protocol::ToolCallId>,
    /// The user shell row holding the same focus. A `!command` is stoppable
    /// from the keyboard too, and its live row wears the same `→` marker.
    pub(crate) focused_user_shell: Option<leveler_core::UserShellId>,
    /// Whole elapsed seconds of the live user shell. A running record's
    /// header prints the runtime, so a new second is a new frame; the
    /// higher-frequency rail/spinner motion is a paint-time overlay only.
    pub(crate) shell_elapsed_secs: u64,
    /// Whether an open clarification card owns the live question. Part of the
    /// key because it paints a transcript ROW (§35): the running call's row
    /// stops restating the question while the card is asking it.
    pub(crate) question_card_open: bool,
    /// The session workspace and user home used to simplify displayed paths.
    /// Part of the key so a historical session or workspace switch never
    /// reuses lines painted against another workspace.
    pub(crate) workspace: Option<String>,
    pub(crate) home: Option<String>,
    /// Whether the last painted frame actually showed the input-area Plan
    /// entry. Historical-plan dedupe keys on this painted fact, not on
    /// `open_plan`: a status focus, short terminal or narrow width can hide
    /// the bar, and the conversation entry must then take over.
    pub(crate) plan_entry_visible: bool,
    /// Whether the durable goal projection marks the plan as waiting for the
    /// user. The history label reads it; part of the key so a pause change
    /// rebuilds without a transcript edit.
    pub(crate) plan_waiting: bool,
}

/// One memoized conversation build: cache key, wrapped lines, the disclosure
/// hit rows (absolute line index → transcript item index), the command rows,
/// the absolute line where the last Final answer begins, and every transcript
/// item's line span (for fold anchoring). Everything is rebuilt under the same
/// key, so no derived index can go stale relative to what is painted.
pub type ConvCacheEntry = (
    ConvKey,
    std::rc::Rc<Vec<Line<'static>>>,
    std::rc::Rc<Vec<(usize, usize)>>,
    std::rc::Rc<Vec<CommandHit>>,
    Option<usize>,
    std::rc::Rc<Vec<(usize, usize)>>,
    std::rc::Rc<Vec<SourceSpan>>,
    std::rc::Rc<Vec<crate::selection::PlainRow>>,
);

/// Painted source ranges share the line cache and preserve exact reading positions.
#[derive(Debug, Clone)]
pub struct SourceSpan {
    pub(crate) gallery: Option<crate::image_preview::gallery::Strip>,
    pub receipt: bool,
    pub item: usize,
    pub call: Option<leveler_client_protocol::ToolCallId>,
    pub start: usize,
    pub end: usize,
}

/// A command call's clickable row in the built conversation: absolute line,
/// transcript item, call index within its group, and whether the call is
/// stoppable right now (running and not already stopped by this client).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandHit {
    /// This row owns a view-time receipt instead of a call body.
    pub receipt: bool,
    pub line: usize,
    pub item: usize,
    pub call: usize,
    pub stoppable: bool,
}

/// Render inputs shared by every cacheable transcript unit. A unit is
/// re-wrapped only when one of these changes or when the item itself changes.
/// Live inputs (turn clock, approval, focus) are deliberately absent: a
/// cacheable item never reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitEnv {
    pub width: usize,
    pub theme_id: crate::theme::ThemeId,
    pub monochrome: bool,
    pub locale: crate::i18n::Locale,
    pub tools_expanded: bool,
    /// Whether the session owes a goal the user paused. An archived plan's
    /// label is read from the durable goal projection, not from the item, so a
    /// pause that is set or released must re-wrap it — otherwise a released
    /// pause keeps claiming the user is still holding the work back.
    pub plan_waiting: bool,
    /// Path-display base; changing it must re-render cached units.
    pub(crate) workspace: Option<String>,
    pub(crate) home: Option<String>,
}

/// A command row in unit-relative coordinates (resolved against the assembled
/// conversation when the unit is placed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedCommand {
    pub line: usize,
    pub item_offset: usize,
    pub call: usize,
    pub stoppable: bool,
}

/// Wrapped lines for one immutable transcript item, plus its disclosure hit
/// rows and command rows in item-relative coordinates. `items` is kept so the
/// next build can tell whether the unit still matches what it wrapped.
#[derive(Debug, Clone)]
pub struct CachedUnit {
    pub items: Vec<crate::transcript::TranscriptItem>,
    pub env: UnitEnv,
    pub lines: std::rc::Rc<Vec<Line<'static>>>,
    pub hits: Vec<(usize, usize)>,
    pub commands: Vec<CachedCommand>,
    /// Copy policy aligned 1:1 with `lines`.
    pub copy: Vec<crate::selection::PlainRow>,
}

/// Per-item memo of wrapped transcript lines. Positional: entry N is the Nth
/// cacheable unit of the last build. A unit is reused only when its items and
/// env compare equal, so an insertion (compaction) or an in-place edit simply
/// misses rather than reusing the wrong lines.
#[derive(Debug, Default)]
pub struct ItemLineCache {
    pub units: Vec<CachedUnit>,
}

/// Viewport + interaction state for the Conversation.
#[derive(Debug)]
pub struct ConversationView {
    /// Scroll offset (in content lines) from the top.
    pub scroll: usize,
    /// When true, stick to the bottom as new activity arrives.
    pub auto_scroll: bool,
    /// Content ticks observed while pinned away from bottom (for the
    /// scroll-to-bottom badge, which counts content LINES).
    pub unread: usize,
    /// Last seen conversation line count (to detect growth while scrolled up).
    pub last_len: usize,
    /// Bumped whenever a view-time exploration fold opens or closes. The fold
    /// set is presentation state, and the conversation cache key reads this
    /// counter so a toggle repaints without a transcript change.
    pub fold_version: u64,
    /// Last painted Conversation rect (x, y, w, h) — the authoritative
    /// viewport for every geometry computation.
    pub rect: Option<(u16, u16, u16, u16)>,
    /// Last painted scroll-to-bottom button rect, if visible.
    pub scroll_bottom_rect: Option<(u16, u16, u16, u16)>,
    /// Text selection (mouse drag copy).
    pub selection: crate::selection::TextSelection,
    pub(crate) reply_copy: super::reply_copy::ReplyCopyView,
    /// Edge auto-scroll while dragging a selection: `-1` up, `0` none, `1` down.
    pub selection_edge_dir: i8,
    /// Consecutive edge-scroll ticks (accelerates step size).
    pub selection_edge_streak: u32,
    /// Last mouse cell while dragging (screen col/row), for remapping after scroll.
    pub selection_last_mouse: Option<(u16, u16)>,
    /// Cached plain-text of conversation lines for the last render width
    /// (backs selection extraction and URL hit-testing).
    pub plain: Vec<String>,
    /// Copy layout aligned 1:1 with `plain`: a prompt's marker gutter and
    /// vertical padding are decoration and must not reach the clipboard.
    pub(crate) plain_layout: Vec<crate::selection::PlainRow>,
    /// Content width used when `plain` was built.
    pub plain_width: usize,
    /// Memoized wrapped conversation lines + disclosure hit rows. Interior
    /// mutability so read-only render/measure paths can populate it.
    pub cache: std::cell::RefCell<Option<ConvCacheEntry>>,
    /// Memoized wrapped lines per immutable transcript item. This is what keeps
    /// a long finalized history from being re-wrapped on every streaming frame:
    /// only the item whose content changed is recomputed.
    pub item_cache: std::cell::RefCell<ItemLineCache>,
    /// Prefix rows a conversation build proved final for a live assistant
    /// message, waiting for the caller that owns the mutable transcript.
    ///
    /// A build only borrows the state, and the rows belong on the transcript
    /// item, so the projection parks them here and `sync_scroll` installs them
    /// right after. Never read by the renderer: this is a hand-off, not a view.
    pub(crate) pending_prefixes: std::cell::RefCell<
        Vec<(
            leveler_client_protocol::MessageId,
            crate::transcript::StreamPrefix,
        )>,
    >,
    /// View-time process folds the reader opened, keyed by the run's
    /// anchor call id (the first exploration call of the run's first group).
    ///
    /// PRESENTATION ONLY. It never enters the transcript, the event log or
    /// resume: a fold is re-derived from the same semantic items every build,
    /// and an unopened run is simply collapsed.
    pub(crate) process_folds:
        std::cell::RefCell<std::collections::HashSet<leveler_client_protocol::ToolCallId>>,
    /// Runs the reader explicitly CLOSED.
    ///
    /// A running background task's run is open by default, because its progress
    /// is the point of showing it. Without this set, closing it would fall back
    /// to that default and reopen on the next frame — the reader's choice has to
    /// beat the default, and the default has to beat nothing.
    pub(crate) process_folds_closed:
        std::cell::RefCell<std::collections::HashSet<leveler_client_protocol::ToolCallId>>,
    /// Pointer hover over a foldable tool summary. Temporary interaction
    /// state only: validated against the current frame's projection at paint
    /// time (see `interaction::SummaryHover`), never cached into the
    /// conversation projection and never persisted.
    pub(crate) summary_hover: Option<super::interaction::SummaryHover>,
    /// Whether the Conversation region currently owns keyboard focus reached
    /// through keyboard input (not a mouse click or wheel). Only keyboard
    /// focus paints the summary disclosure hint; pointer hover is separate.
    pub(crate) keyboard_focus: bool,
    /// Whether the last painted workbench frame showed the input-area Plan
    /// entry (see [`ConvKey::plan_entry_visible`]). Presentation state only.
    pub(crate) plan_entry_visible: bool,
}

impl Default for ConversationView {
    fn default() -> Self {
        Self {
            scroll: 0,
            auto_scroll: true,
            unread: 0,
            last_len: 0,
            fold_version: 0,
            rect: None,
            scroll_bottom_rect: None,
            selection: crate::selection::TextSelection::default(),
            reply_copy: Default::default(),
            selection_edge_dir: 0,
            selection_edge_streak: 0,
            selection_last_mouse: None,
            pending_prefixes: std::cell::RefCell::new(Vec::new()),
            plain: Vec::new(),
            plain_layout: Vec::new(),
            plain_width: 0,
            cache: std::cell::RefCell::new(None),
            item_cache: std::cell::RefCell::new(ItemLineCache::default()),
            process_folds: std::cell::RefCell::new(std::collections::HashSet::new()),
            process_folds_closed: std::cell::RefCell::new(std::collections::HashSet::new()),
            summary_hover: None,
            keyboard_focus: false,
            plan_entry_visible: false,
        }
    }
}
