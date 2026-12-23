//! Browser identity, capability negotiation and on-demand verification facts.
//!
//! Discovery answers which programs exist; verification answers which ones
//! really expose a supported automation protocol and what that connection can
//! do. The two facts are kept separate and cached independently so a verified
//! browser never makes an unverified sibling look usable, and a replaced
//! executable can never inherit the previous program's verification.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::BrowserProduct;

/// Signature state read from the platform's code identity mechanism.
///
/// `Unknown` means the discovery metadata carried no signature fact (for
/// example deterministic test inputs); it is never produced by the macOS
/// reader for an actual bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureState {
    Valid,
    AdHoc,
    Unsigned,
    Invalid,
    #[default]
    Unknown,
}

impl SignatureState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::AdHoc => "ad_hoc",
            Self::Unsigned => "unsigned",
            Self::Invalid => "invalid",
            Self::Unknown => "unknown",
        }
    }
}

/// Signature facts for one application/executable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignatureInfo {
    pub state: SignatureState,
    /// Signing identifier (bundle identifier or binary identifier).
    pub identifier: Option<String>,
    /// Platform publisher identity (TeamIdentifier on macOS, signer on Windows).
    pub publisher: Option<String>,
}

/// Identity facts for a candidate, preserved for UI/diagnostics and trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityTrust {
    pub signature: SignatureState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub source: String,
    /// Eligible for automatic selection after origin, trust and signature rules.
    pub auto_trusted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One negotiated capability fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Supported,
    Unsupported,
    Unverified,
}

impl CapabilityState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Unsupported => "unsupported",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityFact {
    pub name: String,
    pub state: CapabilityState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The negotiated capability set of one verified protocol/backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCapabilities {
    pub protocol: String,
    pub facts: Vec<CapabilityFact>,
}

impl BrowserCapabilities {
    pub fn for_protocol(protocol: &str) -> Self {
        let mut facts = Vec::new();
        let all = [
            "navigate",
            "tabs",
            "snapshot",
            "click",
            "fill",
            "type",
            "press",
            "select",
            "scroll",
            "screenshot",
            "console",
            "page_errors",
            "network",
            "headless",
            "shutdown",
        ];
        let webdriver = protocol == "webdriver";
        for name in all {
            let state = if webdriver
                && matches!(name, "console" | "page_errors" | "network" | "headless")
            {
                CapabilityState::Unsupported
            } else if webdriver && name == "snapshot" {
                // WebDriver implements snapshot through execute/sync and its
                // own element lookup; it is confirmed by a real session, not a
                // static protocol claim.
                CapabilityState::Supported
            } else {
                CapabilityState::Supported
            };
            facts.push(CapabilityFact {
                name: name.to_string(),
                state,
                detail: (state == CapabilityState::Unsupported).then(|| {
                    if name == "headless" {
                        "WebDriver starts Safari's non-headless Automation Window".to_string()
                    } else {
                        "WebDriver has no console, page-error or network channel".to_string()
                    }
                }),
            });
        }
        Self {
            protocol: protocol.to_string(),
            facts,
        }
    }

    pub fn set(&mut self, name: &str, state: CapabilityState, detail: Option<String>) {
        if let Some(fact) = self.facts.iter_mut().find(|f| f.name == name) {
            fact.state = state;
            fact.detail = detail;
        } else {
            self.facts.push(CapabilityFact {
                name: name.to_string(),
                state,
                detail,
            });
        }
    }

    pub fn supports(&self, name: &str) -> bool {
        self.facts
            .iter()
            .any(|f| f.name == name && f.state == CapabilityState::Supported)
    }

    pub fn unsupported(&self) -> Vec<&CapabilityFact> {
        self.facts
            .iter()
            .filter(|f| f.state == CapabilityState::Unsupported)
            .collect()
    }

    /// True when the negotiated capability set is not fully supported:
    /// either a capability is explicitly unsupported or probe left it
    /// unverified.
    pub fn is_partial(&self) -> bool {
        self.facts
            .iter()
            .any(|fact| fact.state != CapabilityState::Supported)
    }
}

/// Compact identity surfaced to the model and the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserIdentity {
    pub candidate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<BrowserProduct>,
    pub display_name: String,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl std::fmt::Display for BrowserIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({}, {})",
            self.display_name, self.candidate, self.protocol
        )?;
        if let Some(version) = &self.version {
            write!(f, " {version}")?;
        }
        Ok(())
    }
}

/// Failure categories for verification. Distinct mechanical causes are never
/// collapsed into a single "not available" state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationFailureKind {
    NotFound,
    IdentityChanged,
    NotExecutable,
    IdentityUnverified,
    AuthorizationRequired,
    LaunchArgsIncompatible,
    ProcessExited,
    LaunchTimeout,
    ProtocolNotEstablished,
    ProtocolIncompatible,
    PartialCapabilities,
    SessionDisconnected,
    Cancelled,
    EnvironmentError,
}

impl VerificationFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::IdentityChanged => "identity_changed",
            Self::NotExecutable => "not_executable",
            Self::IdentityUnverified => "identity_unverified",
            Self::AuthorizationRequired => "authorization_required",
            Self::LaunchArgsIncompatible => "launch_args_incompatible",
            Self::ProcessExited => "process_exited",
            Self::LaunchTimeout => "launch_timeout",
            Self::ProtocolNotEstablished => "protocol_not_established",
            Self::ProtocolIncompatible => "protocol_incompatible",
            Self::PartialCapabilities => "partial_capabilities",
            Self::SessionDisconnected => "session_disconnected",
            Self::Cancelled => "cancelled",
            Self::EnvironmentError => "environment_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationFailure {
    pub candidate_id: String,
    pub fingerprint: String,
    pub kind: VerificationFailureKind,
    pub message: String,
    /// Whether a later attempt may legitimately try again.
    pub retryable: bool,
}

/// A completed verification of one concrete executable identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationFact {
    pub candidate_id: String,
    pub fingerprint: String,
    pub identity: IdentityTrust,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub capabilities: BrowserCapabilities,
    pub verified_at_ms: u64,
    /// True when verification ran against the live session being started,
    /// false for a standalone test connection.
    pub via_live_session: bool,
}

/// What the host knows about a candidate right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VerificationState {
    Unverified { reason: Option<String> },
    Verifying,
    Verified(VerificationFact),
    Partial(VerificationFact),
    Unsupported(VerificationFailure),
    Failed(VerificationFailure),
}

impl VerificationState {
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified(_) | Self::Partial(_))
    }
}

/// Result of an explicit test connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VerificationResult {
    Verified(VerificationFact),
    Partial(VerificationFact),
    Unsupported(VerificationFailure),
    Failed(VerificationFailure),
}

impl VerificationResult {
    pub fn state(&self) -> VerificationState {
        match self {
            Self::Verified(fact) => VerificationState::Verified(fact.clone()),
            Self::Partial(fact) => VerificationState::Partial(fact.clone()),
            Self::Unsupported(failure) => VerificationState::Unsupported(failure.clone()),
            Self::Failed(failure) => VerificationState::Failed(failure.clone()),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Outcome of one verification probe before it is bound to a candidate.
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    pub protocol: String,
    pub version: Option<String>,
    pub capabilities: BrowserCapabilities,
}

/// In-process verification cache and single-flight coordinator.
///
/// - Keyed by executable identity fingerprint, so replacing/upgrading a
///   program cannot reuse its old success.
/// - Concurrent callers for the same fingerprint serialize on one lock and
///   reuse the first caller's result (success or failure) if it completed
///   after they entered; a later, sequential call retries a failed one.
/// - Cancellation of the caller that happened to run first releases the lock;
///   waiters then perform their own verification instead of inheriting a
///   cancelled result.
pub(crate) struct VerificationStore {
    locks: std::sync::Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    results: std::sync::Mutex<VerificationResults>,
    seq: AtomicU64,
}

#[derive(Default)]
struct VerificationResults {
    /// fingerprint -> (completion sequence, outcome)
    by_fingerprint: HashMap<String, (u64, VerificationRecord)>,
    /// candidate id -> (fingerprint, state)
    current: HashMap<String, (String, VerificationState)>,
    /// candidate ids that are currently verifying (for UI state)
    verifying: HashMap<String, String>,
    /// Latest verification attempt token per candidate; a late result from a
    /// superseded attempt must not overwrite a newer one.
    attempts: HashMap<String, u64>,
}

#[derive(Clone)]
enum VerificationRecord {
    Verified(VerificationFact),
    Partial(VerificationFact),
    Unsupported(VerificationFailure),
    Failed(VerificationFailure),
}

impl VerificationRecord {
    fn into_state(self) -> VerificationState {
        match self {
            Self::Verified(f) => VerificationState::Verified(f),
            Self::Partial(f) => VerificationState::Partial(f),
            Self::Unsupported(f) => VerificationState::Unsupported(f),
            Self::Failed(f) => VerificationState::Failed(f),
        }
    }
}

impl VerificationStore {
    pub(crate) fn new() -> Self {
        Self {
            locks: std::sync::Mutex::new(HashMap::new()),
            results: std::sync::Mutex::new(VerificationResults::default()),
            seq: AtomicU64::new(0),
        }
    }

    fn results(&self) -> std::sync::MutexGuard<'_, VerificationResults> {
        self.results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fingerprint_lock(&self, fingerprint: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks
            .entry(fingerprint.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Current state for a candidate if the cached fact still belongs to its
    /// present fingerprint. Invocation with a different fingerprint is stale
    /// and reports `Unverified`.
    pub(crate) fn state_for(&self, candidate_id: &str, fingerprint: &str) -> VerificationState {
        let results = self.results();
        if let Some((fp, state)) = results.current.get(candidate_id) {
            if fp == fingerprint {
                return state.clone();
            }
            return VerificationState::Unverified {
                reason: Some("browser program changed since verification".into()),
            };
        }
        if let Some((_, record)) = results.by_fingerprint.get(fingerprint)
            && matches!(
                record,
                VerificationRecord::Verified(_) | VerificationRecord::Partial(_)
            )
        {
            return record.clone().into_state();
        }
        if results
            .verifying
            .get(candidate_id)
            .is_some_and(|fp| fp == fingerprint)
        {
            return VerificationState::Verifying;
        }
        VerificationState::Unverified { reason: None }
    }

    pub(crate) fn cached_fact(&self, fingerprint: &str) -> Option<VerificationFact> {
        let results = self.results();
        match results.by_fingerprint.get(fingerprint) {
            Some((_, VerificationRecord::Verified(f)))
            | Some((_, VerificationRecord::Partial(f))) => Some(f.clone()),
            _ => None,
        }
    }

    pub(crate) fn mark_verifying(&self, candidate_id: &str, fingerprint: &str) -> u64 {
        let attempt = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut results = self.results();
        results
            .verifying
            .insert(candidate_id.to_string(), fingerprint.to_string());
        results.attempts.insert(candidate_id.to_string(), attempt);
        attempt
    }

    /// Record a result for the latest attempt of a candidate. A late result
    /// from an older cancelled/superseded attempt is ignored.
    pub(crate) fn record_if_current(
        &self,
        candidate_id: &str,
        fingerprint: &str,
        attempt: u64,
        result: VerificationResult,
    ) -> bool {
        let mut results = self.results();
        if results.attempts.get(candidate_id).copied().unwrap_or(0) != attempt {
            return false;
        }
        let record = match result {
            VerificationResult::Verified(f) => VerificationRecord::Verified(f),
            VerificationResult::Partial(f) => VerificationRecord::Partial(f),
            VerificationResult::Unsupported(f) => VerificationRecord::Unsupported(f),
            VerificationResult::Failed(f) => VerificationRecord::Failed(f),
        };
        let completion = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        results.verifying.remove(candidate_id);
        results
            .by_fingerprint
            .insert(fingerprint.to_string(), (completion, record.clone()));
        results.current.insert(
            candidate_id.to_string(),
            (fingerprint.to_string(), record.into_state()),
        );
        true
    }

    /// Unconditional record helper used by cache unit tests.
    #[cfg(test)]
    pub(crate) fn record(&self, candidate_id: &str, fingerprint: &str, result: VerificationResult) {
        let record = match result {
            VerificationResult::Verified(f) => VerificationRecord::Verified(f),
            VerificationResult::Partial(f) => VerificationRecord::Partial(f),
            VerificationResult::Unsupported(f) => VerificationRecord::Unsupported(f),
            VerificationResult::Failed(f) => VerificationRecord::Failed(f),
        };
        let completion = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut results = self.results();
        results.verifying.remove(candidate_id);
        results
            .by_fingerprint
            .insert(fingerprint.to_string(), (completion, record.clone()));
        results.current.insert(
            candidate_id.to_string(),
            (fingerprint.to_string(), record.into_state()),
        );
    }

    /// Completion sequence observed by a caller before waiting.
    pub(crate) fn sequence(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Coalesce a concurrent verification only: reuse a result that completed
    /// after this caller entered the lock queue. A previously cached success
    /// (completed before entry) is NOT reused, so an explicit user retest
    /// always performs a fresh real verification while simultaneous duplicate
    /// requests share one probe.
    pub(crate) fn coalesced_concurrent(
        &self,
        candidate_id: &str,
        fingerprint: &str,
        entered_seq: u64,
    ) -> Option<VerificationResult> {
        let results = self.results();
        let (completion, record) = results.by_fingerprint.get(fingerprint)?;
        if *completion <= entered_seq {
            return None;
        }
        let result = match record {
            VerificationRecord::Verified(f) => VerificationResult::Verified(f.clone()),
            VerificationRecord::Partial(f) => VerificationResult::Partial(f.clone()),
            VerificationRecord::Unsupported(f) => VerificationResult::Unsupported(f.clone()),
            VerificationRecord::Failed(f) => VerificationResult::Failed(f.clone()),
        };
        drop(results);
        let mut results = self.results();
        results.current.insert(
            candidate_id.to_string(),
            (fingerprint.to_string(), result.state()),
        );
        Some(result)
    }

    pub(crate) fn lock_for(&self, fingerprint: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        self.fingerprint_lock(fingerprint)
    }

    /// Drop states for candidates whose fingerprint no longer matches the
    /// current discovery snapshot, and any cached facts for those identities.
    pub(crate) fn retain_current(&self, current: &HashMap<String, String>) {
        let mut results = self.results();
        let mut keep_fps: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut next_current: HashMap<String, (String, VerificationState)> =
            HashMap::with_capacity(results.current.len());
        for (candidate, (fp, state)) in &results.current {
            let Some(current_fp) = current.get(candidate) else {
                continue;
            };
            if current_fp == fp {
                keep_fps.insert(fp.clone());
                next_current.insert(candidate.clone(), (fp.clone(), state.clone()));
            } else {
                // Keep the stale fingerprint so state lookup can explain why
                // re-verification is required instead of silently forgetting.
                next_current.insert(
                    candidate.clone(),
                    (
                        fp.clone(),
                        VerificationState::Unverified {
                            reason: Some("browser program changed since verification".into()),
                        },
                    ),
                );
            }
        }
        results.current = next_current;
        results
            .attempts
            .retain(|candidate, _| current.contains_key(candidate));
        results.by_fingerprint.retain(|fp, _| keep_fps.contains(fp));
        results.verifying.retain(|candidate, fp| {
            current
                .get(candidate)
                .is_some_and(|current_fp| current_fp == fp)
        });
    }
}

/// Build a verification fact from a probe outcome.
pub(crate) fn fact(
    candidate_id: &str,
    fingerprint: &str,
    identity: &IdentityTrust,
    probe: ProbeOutcome,
    via_live_session: bool,
) -> VerificationFact {
    VerificationFact {
        candidate_id: candidate_id.to_string(),
        fingerprint: fingerprint.to_string(),
        identity: identity.clone(),
        protocol: probe.protocol,
        version: probe.version,
        capabilities: probe.capabilities,
        verified_at_ms: now_ms(),
        via_live_session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(id: &str, fp: &str, kind: VerificationFailureKind) -> VerificationResult {
        VerificationResult::Failed(VerificationFailure {
            candidate_id: id.into(),
            fingerprint: fp.into(),
            kind,
            message: "test".into(),
            retryable: true,
        })
    }

    #[test]
    fn capability_contract_marks_webdriver_inspection_unsupported() {
        let cdp = BrowserCapabilities::for_protocol("cdp");
        assert!(cdp.supports("console") && cdp.supports("network") && cdp.supports("navigate"));
        assert!(!cdp.is_partial());
        let wd = BrowserCapabilities::for_protocol("webdriver");
        assert!(wd.supports("navigate") && wd.supports("snapshot") && wd.supports("screenshot"));
        assert!(!wd.supports("console"));
        assert!(!wd.supports("page_errors"));
        assert!(!wd.supports("network"));
        assert!(wd.is_partial());
    }

    #[test]
    fn unverified_capability_marks_capabilities_partial() {
        let mut caps = BrowserCapabilities::for_protocol("cdp");
        assert!(!caps.is_partial());
        caps.set(
            "scroll",
            CapabilityState::Unverified,
            Some("probe did not complete within 5s".into()),
        );
        assert!(
            caps.is_partial(),
            "a capability that could not be confirmed still means partial availability"
        );
    }

    #[test]
    fn cached_success_is_reused_but_not_after_fingerprint_change() {
        let store = VerificationStore::new();
        let fact = VerificationFact {
            candidate_id: "c1".into(),
            fingerprint: "fp1".into(),
            identity: IdentityTrust {
                signature: SignatureState::Valid,
                publisher: None,
                identifier: None,
                bundle_id: None,
                source: "launch_services".into(),
                auto_trusted: true,
                reason: None,
            },
            protocol: "cdp".into(),
            version: Some("1".into()),
            capabilities: BrowserCapabilities::for_protocol("cdp"),
            verified_at_ms: 0,
            via_live_session: false,
        };
        store.record("c1", "fp1", VerificationResult::Verified(fact.clone()));
        assert!(matches!(
            store.state_for("c1", "fp1"),
            VerificationState::Verified(_)
        ));
        assert!(store.cached_fact("fp1").is_some());
        match store.state_for("c1", "fp2") {
            VerificationState::Unverified { reason } => assert!(reason.is_some()),
            other => panic!("changed identity must not reuse verification: {other:?}"),
        }
        assert!(store.cached_fact("fp2").is_none());
    }

    #[tokio::test]
    async fn concurrent_failure_is_coalesced_and_later_sequential_retry_is_allowed() {
        let store = VerificationStore::new();
        let entered = store.sequence();
        let lock = store.lock_for("fp");
        let _guard = lock.lock().await;
        store.record(
            "c1",
            "fp",
            failure("c1", "fp", VerificationFailureKind::LaunchTimeout),
        );
        drop(_guard);
        let coalesced = store.coalesced_concurrent("c1", "fp", entered);
        assert!(
            coalesced.is_some(),
            "a concurrent caller reuses the completed failure"
        );
        // A caller that starts after the failure must be allowed to retry.
        let later = store.sequence();
        assert!(store.coalesced_concurrent("c1", "fp", later).is_none());
    }

    #[test]
    fn refresh_drops_stale_and_uninstalled_states() {
        let store = VerificationStore::new();
        store.record(
            "c1",
            "fp1",
            failure("c1", "fp1", VerificationFailureKind::ProcessExited),
        );
        let mut current = HashMap::new();
        current.insert("c1".to_string(), "fp2".to_string());
        store.retain_current(&current);
        match store.state_for("c1", "fp2") {
            VerificationState::Unverified { .. } => {}
            other => panic!("changed program must need re-verification: {other:?}"),
        }
        current.clear();
        store.retain_current(&current);
        assert!(store.cached_fact("fp1").is_none());
    }

    #[test]
    fn late_result_from_older_attempt_cannot_overwrite_newer_state() {
        let store = VerificationStore::new();
        let old_attempt = store.mark_verifying("c1", "fp");
        let new_attempt = store.mark_verifying("c1", "fp");
        assert!(new_attempt > old_attempt);
        let old_fact = VerificationFact {
            candidate_id: "c1".into(),
            fingerprint: "fp".into(),
            identity: IdentityTrust {
                signature: SignatureState::Valid,
                publisher: None,
                identifier: None,
                bundle_id: None,
                source: "launch_services".into(),
                auto_trusted: true,
                reason: None,
            },
            protocol: "cdp".into(),
            version: Some("old".into()),
            capabilities: BrowserCapabilities::for_protocol("cdp"),
            verified_at_ms: 1,
            via_live_session: false,
        };
        assert!(!store.record_if_current(
            "c1",
            "fp",
            old_attempt,
            VerificationResult::Verified(old_fact)
        ));
        let new_fact = VerificationFact {
            candidate_id: "c1".into(),
            fingerprint: "fp".into(),
            identity: IdentityTrust {
                signature: SignatureState::Valid,
                publisher: None,
                identifier: None,
                bundle_id: None,
                source: "launch_services".into(),
                auto_trusted: true,
                reason: None,
            },
            protocol: "cdp".into(),
            version: Some("new".into()),
            capabilities: BrowserCapabilities::for_protocol("cdp"),
            verified_at_ms: 2,
            via_live_session: false,
        };
        assert!(store.record_if_current(
            "c1",
            "fp",
            new_attempt,
            VerificationResult::Verified(new_fact)
        ));
        match store.state_for("c1", "fp") {
            VerificationState::Verified(fact) => assert_eq!(fact.version.as_deref(), Some("new")),
            other => panic!("newer verification must win: {other:?}"),
        }
    }
}
