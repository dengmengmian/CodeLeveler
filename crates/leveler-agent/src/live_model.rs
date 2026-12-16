//! The turn-scoped channel that carries a committed model selection into the
//! running loop.
//!
//! The PERSISTED session row is the authority for "which model the user
//! chose". This channel is not a second truth: it only carries the newest
//! committed selection that the live turn has not adopted yet, so the loop can
//! pick it up at the next safe request boundary instead of waiting for the
//! turn to end. The host writes it after the row is committed; the loop takes
//! it at a boundary and reports back whether the switch took effect.

use std::sync::Mutex;

use leveler_model::ModelRef;

use crate::coding::policy::ExecutionOverrides;

/// One committed selection offered to the live turn.
#[derive(Debug, Clone)]
pub struct ModelSwitchRequest {
    /// The model the user committed. The session row already names it.
    pub model: ModelRef,
    /// The host's model-scoped configuration facts (soft-compaction percent,
    /// the session Thinking Level, ...), resolved when the selection was
    /// committed. The loop must never read the configuration database itself.
    pub overrides: Option<ExecutionOverrides>,
}

/// Why a committed selection could not take effect in the running turn.
///
/// A rejection is a fact the host must surface: the selection stays committed
/// for later turns, and this turn continues on the model it is already using.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchRejection {
    /// The new route cannot call tools, and this turn's next request must
    /// advertise them. Continuing would send a request the route cannot honour.
    ToolCallingUnsupported,
    /// The transcript already carries images and the new route cannot receive
    /// them. Dropping them silently would lose content the user supplied.
    ImagesUnsupported,
    /// The runtime could not resolve the new route's profile.
    ProfileUnavailable(String),
}

impl SwitchRejection {
    /// The rejection in diagnostic English. Product wording belongs to the
    /// host that shows it.
    pub fn reason(&self) -> String {
        match self {
            Self::ToolCallingUnsupported => {
                "the selected model does not support tool calling".to_string()
            }
            Self::ImagesUnsupported => {
                "the selected model does not accept images the conversation already contains"
                    .to_string()
            }
            Self::ProfileUnavailable(error) => {
                format!("the selected model's profile could not be resolved: {error}")
            }
        }
    }
}

/// How the host hears about the outcome of an offered selection.
pub struct LiveModelSwitchHost {
    /// The switch took effect: the NEXT request was assembled for `model`.
    pub applied: Box<dyn Fn(&ModelRef) + Send + Sync>,
    /// The switch could not take effect in this turn; the reason is explicit.
    pub rejected: Box<dyn Fn(&ModelRef, SwitchRejection) + Send + Sync>,
}

/// The turn-scoped next-model channel.
///
/// One owner writes ([`Self::offer`], the runtime, after the session row
/// committed), one reader takes ([`Self::take`], the loop, at a request
/// boundary). A newer offer replaces an unread older one, which is exactly the
/// required A→B→C linearization: the boundary reads the LATEST committed
/// selection, never a stale one that arrived earlier.
#[derive(Default)]
pub struct LiveModelSwitch {
    pending: Mutex<Option<ModelSwitchRequest>>,
    host: Mutex<Option<LiveModelSwitchHost>>,
}

impl LiveModelSwitch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Offer the newest committed selection to the running turn. Callers hold
    /// the host's settings-edit lock until the session row committed, so two
    /// offers cannot arrive out of commit order.
    pub fn offer(&self, request: ModelSwitchRequest) {
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(request);
    }

    /// Take the latest unadopted selection. Called at a model request boundary.
    pub fn take(&self) -> Option<ModelSwitchRequest> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Attach the host that reports adoption or rejection. Set once, when the
    /// turn starts; the loop never calls it while holding the offer lock.
    pub fn attach_host(&self, host: LiveModelSwitchHost) {
        *self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
    }

    pub fn applied(&self, model: &ModelRef) {
        let host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(host) = host.as_ref() {
            (host.applied)(model);
        }
    }

    pub fn rejected(&self, model: &ModelRef, reason: SwitchRejection) {
        let host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(host) = host.as_ref() {
            (host.rejected)(model, reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn model(id: &str) -> ModelRef {
        ModelRef::new("p", id)
    }

    /// The channel carries only the newest unread selection: A→B→C leaves C,
    /// and a boundary after C's commit uses C — never the older B.
    #[test]
    fn the_newest_offer_wins_and_is_taken_once() {
        let switch = LiveModelSwitch::new();
        switch.offer(ModelSwitchRequest {
            model: model("b"),
            overrides: None,
        });
        switch.offer(ModelSwitchRequest {
            model: model("c"),
            overrides: None,
        });
        let taken = switch.take().expect("the boundary sees the latest offer");
        assert_eq!(taken.model, model("c"), "B must not overwrite C");
        assert!(switch.take().is_none(), "one offer is adopted once");
    }

    /// The host hears which model was adopted and, separately, a rejection
    /// with its structured reason. Nothing is reported before it happens.
    #[test]
    fn the_host_reports_applied_and_rejected_outcomes() {
        let switch = LiveModelSwitch::new();
        let applied = Arc::new(AtomicUsize::new(0));
        let rejected = Arc::new(AtomicUsize::new(0));
        {
            let applied = applied.clone();
            let rejected = rejected.clone();
            switch.attach_host(LiveModelSwitchHost {
                applied: Box::new(move |_| {
                    applied.fetch_add(1, Ordering::SeqCst);
                }),
                rejected: Box::new(move |_, _| {
                    rejected.fetch_add(1, Ordering::SeqCst);
                }),
            });
        }
        switch.applied(&model("b"));
        switch.rejected(&model("c"), SwitchRejection::ToolCallingUnsupported);
        assert_eq!(applied.load(Ordering::SeqCst), 1);
        assert_eq!(rejected.load(Ordering::SeqCst), 1);
    }
}
