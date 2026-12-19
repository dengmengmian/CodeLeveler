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
    /// The host could not resolve the model-scoped execution overrides the
    /// live switch needs; the committed choice remains for later turns.
    ExecutionOverridesUnavailable(String),
    /// The new route's context window cannot safely host the next request,
    /// even after the normal compaction mechanism ran.
    ContextWindowInsufficient(String),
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
            Self::ExecutionOverridesUnavailable(error) => {
                format!("the selected model's execution overrides could not be resolved: {error}")
            }
            Self::ContextWindowInsufficient(detail) => {
                format!("the selected model's context window cannot fit the next request: {detail}")
            }
        }
    }
}

/// The turn-scoped state of the newest committed model selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSwitchStatus {
    /// Committed and offered; no request boundary has taken it yet.
    Pending(ModelRef),
    /// Taken at a boundary; its target request has not actually started yet.
    Applying(ModelRef),
    /// The selection was consumed (or could not be offered) and this turn
    /// cannot apply it. Later turns use the committed choice.
    Rejected(ModelRef, SwitchRejection),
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
struct Channel {
    /// Incremented for every committed selection handed to this channel
    /// (offer or a rejected commit). A boundary that took an older generation
    /// can see a newer selection superseded it before it writes the shape.
    generation: u64,
    pending: Option<(u64, ModelSwitchRequest)>,
    applying: Option<(u64, ModelRef)>,
    rejected: Option<(ModelRef, SwitchRejection)>,
}

#[derive(Default)]
pub struct LiveModelSwitch {
    channel: Mutex<Channel>,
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
        let mut channel = self
            .channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        channel.generation = channel.generation.wrapping_add(1);
        channel.pending = Some((channel.generation, request));
        // A new committed selection supersedes the previous selection's
        // failure: its own outcome is what the person waits for.
        channel.rejected = None;
    }

    /// Take the latest unadopted selection. Called at a model request boundary.
    pub fn take(&self) -> Option<ModelSwitchRequest> {
        self.take_with_generation().map(|(_, request)| request)
    }

    /// Take the latest unadopted selection together with the commit
    /// generation it was offered under. The boundary must verify
    /// [`Self::is_current`] after any await before committing the new shape: a
    /// newer committed selection supersedes it.
    pub fn take_with_generation(&self) -> Option<(u64, ModelSwitchRequest)> {
        let mut channel = self
            .channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, request) = channel.pending.take()?;
        channel.applying = Some((generation, request.model.clone()));
        Some((generation, request))
    }

    /// Whether `generation` is still the newest committed selection offered
    /// to this channel. `false` means a newer committed selection exists and
    /// this boundary must not adopt the older one.
    pub fn is_current(&self, generation: u64) -> bool {
        self.channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
            == generation
    }

    /// Give up an adopted-into-shape attempt that a newer committed selection
    /// superseded before its request started. Only clears the matching
    /// in-progress mark; the newer pending state remains.
    pub fn abandon(&self, generation: u64, model: &ModelRef) {
        let mut channel = self
            .channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if channel.applying.as_ref() == Some(&(generation, model.clone())) {
            channel.applying = None;
        }
    }

    /// The structured state of the selection `configured` describes.
    ///
    /// `None` means this turn has no live switch state for that selection: it
    /// was never offered, or this turn already adopted it.
    pub fn status_for(&self, configured: &ModelRef) -> Option<ModelSwitchStatus> {
        let channel = self
            .channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, pending)) = &channel.pending
            && pending.model == *configured
        {
            return Some(ModelSwitchStatus::Pending(pending.model.clone()));
        }
        if let Some((_, applying)) = &channel.applying
            && applying == configured
        {
            return Some(ModelSwitchStatus::Applying(configured.clone()));
        }
        if let Some((model, reason)) = &channel.rejected
            && model == configured
        {
            return Some(ModelSwitchStatus::Rejected(model.clone(), reason.clone()));
        }
        None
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
        {
            let mut channel = self
                .channel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if channel
                .applying
                .as_ref()
                .is_some_and(|(_, applying)| applying == model)
            {
                channel.applying = None;
            }
            if channel
                .rejected
                .as_ref()
                .is_some_and(|(rejected, _)| rejected == model)
            {
                channel.rejected = None;
            }
        }
        let host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(host) = host.as_ref() {
            (host.applied)(model);
        }
    }

    pub fn rejected(&self, model: &ModelRef, reason: SwitchRejection) {
        {
            let mut channel = self
                .channel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if channel
                .applying
                .as_ref()
                .is_some_and(|(_, applying)| applying == model)
            {
                channel.applying = None;
            }
            channel.rejected = Some((model.clone(), reason.clone()));
        }
        let host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(host) = host.as_ref() {
            (host.rejected)(model, reason);
        }
    }

    /// Reject a committed selection that could not even be offered to this
    /// turn (for example its execution overrides failed to resolve).
    ///
    /// Any older unread offer is dropped and any older adoption still in
    /// flight is superseded: the row now names this newer selection, so an
    /// older one must never be adopted in its place.
    pub fn reject_without_offer(&self, model: &ModelRef, reason: SwitchRejection) {
        {
            let mut channel = self
                .channel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            channel.generation = channel.generation.wrapping_add(1);
            channel.pending = None;
            channel.rejected = Some((model.clone(), reason.clone()));
        }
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

    /// One selection's lifecycle: offered -> pending, taken -> applying,
    /// reported applied or rejected. Another selection's state cannot answer
    /// for the configured one.
    #[test]
    fn status_tracks_one_selection_from_offer_to_outcome() {
        let switch = LiveModelSwitch::new();
        switch.offer(ModelSwitchRequest {
            model: model("b"),
            overrides: None,
        });
        assert_eq!(
            switch.status_for(&model("b")),
            Some(ModelSwitchStatus::Pending(model("b")))
        );
        assert_eq!(switch.status_for(&model("c")), None);

        assert_eq!(switch.take().map(|request| request.model), Some(model("b")));
        assert_eq!(
            switch.status_for(&model("b")),
            Some(ModelSwitchStatus::Applying(model("b")))
        );
        switch.rejected(&model("b"), SwitchRejection::ImagesUnsupported);
        assert_eq!(
            switch.status_for(&model("b")),
            Some(ModelSwitchStatus::Rejected(
                model("b"),
                SwitchRejection::ImagesUnsupported
            ))
        );

        switch.offer(ModelSwitchRequest {
            model: model("c"),
            overrides: None,
        });
        assert_eq!(
            switch.status_for(&model("c")),
            Some(ModelSwitchStatus::Pending(model("c"))),
            "a newer committed selection clears the previous rejection"
        );
        assert_eq!(
            switch.status_for(&model("b")),
            None,
            "the superseded selection has no live state"
        );
    }

    /// A selection committed while an older one is still being adopted leaves
    /// the newer pending offer untouched when the older one reports applied;
    /// the newer one is taken at the next boundary.
    #[test]
    fn a_newer_offer_survives_an_older_adoption_report() {
        let switch = LiveModelSwitch::new();
        switch.offer(ModelSwitchRequest {
            model: model("b"),
            overrides: None,
        });
        assert!(switch.take().is_some());
        switch.offer(ModelSwitchRequest {
            model: model("c"),
            overrides: None,
        });
        switch.applied(&model("b"));
        assert_eq!(
            switch.status_for(&model("c")),
            Some(ModelSwitchStatus::Pending(model("c")))
        );
        assert_eq!(switch.take().map(|request| request.model), Some(model("c")));
    }

    /// A committed selection whose overrides cannot be resolved drops any
    /// older unread offer: the older model must never be adopted in place of
    /// the newer committed row.
    #[test]
    fn a_rejected_commit_drops_an_older_offer() {
        let switch = LiveModelSwitch::new();
        switch.offer(ModelSwitchRequest {
            model: model("b"),
            overrides: None,
        });
        switch.reject_without_offer(
            &model("c"),
            SwitchRejection::ExecutionOverridesUnavailable("bad".into()),
        );
        assert!(
            switch.take().is_none(),
            "the stale offer must not be adopted"
        );
        assert_eq!(
            switch.status_for(&model("c")),
            Some(ModelSwitchStatus::Rejected(
                model("c"),
                SwitchRejection::ExecutionOverridesUnavailable("bad".into())
            ))
        );
    }
}
