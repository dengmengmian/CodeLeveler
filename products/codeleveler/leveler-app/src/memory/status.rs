//! Content-free memory activity projections for the UI.
//!
//! Under MSM the durable long-term memory authority is MindSpace Vault
//! Markdown; the process-side activity record stays here because the UI and
//! the capture worker share one in-process handle.

/// What the memory pipeline is doing for one session right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MemoryActivityKind {
    #[default]
    Idle,
    Capturing,
    Dreaming,
    Failed,
}

impl MemoryActivityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Capturing => "capturing",
            Self::Dreaming => "dreaming",
            Self::Failed => "failed",
        }
    }
}

/// Content-free progress the UI may show. Never includes observation text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryActivity {
    pub kind: MemoryActivityKind,
    /// A worker of this kind is running right now. `kind` records the last
    /// activity even after it finishes, so the UI can say what happened.
    pub active: bool,
    pub last_error: Option<String>,
    pub last_captured_range: Option<(u32, u32)>,
    pub last_dream_at: Option<i64>,
}

impl MemoryActivity {
    pub(crate) fn merge(&mut self, update: Self) {
        if update.kind != MemoryActivityKind::Idle {
            self.kind = update.kind;
        }
        self.active = update.active;
        if update.last_error.is_some() {
            self.last_error = update.last_error;
        }
        if update.last_captured_range.is_some() {
            self.last_captured_range = update.last_captured_range;
        }
        if update.last_dream_at.is_some() {
            self.last_dream_at = update.last_dream_at;
        }
    }
}
