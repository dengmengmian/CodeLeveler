//! Model-requested disclosure. Availability and permission are host facts;
//! activated packs are session exposure and never inferred from task text.
//!
//! `capability(enable)` promises the tools on the following request, so the
//! activation must outlive the disclosure of one turn: every turn builds a
//! fresh disclosure from the host facts of that turn, and reads its activated
//! packs from the session's shared cell. A goal contributes its durable
//! activations to that cell; it never removes one, because exposure is not
//! authority and losing it silently is what made the model contradict itself.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use leveler_core::GoalId;
use leveler_core::OwnershipToken;
use leveler_model::ToolDefinition;
use leveler_storage::GoalStore;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityId {
    Browser,
    ComputerUse,
    NativeActions,
    MultiAgent,
    Skills,
    CodeIntelligence,
    Web,
    Media,
    Authoring,
    HostInteraction,
    ExternalTools,
    Schedule,
    Secrets,
}
impl CapabilityId {
    pub const ALL: [Self; 13] = [
        Self::Browser,
        Self::ComputerUse,
        Self::NativeActions,
        Self::MultiAgent,
        Self::Skills,
        Self::CodeIntelligence,
        Self::Web,
        Self::Media,
        Self::Authoring,
        Self::HostInteraction,
        Self::ExternalTools,
        Self::Schedule,
        Self::Secrets,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::ComputerUse => "computer_use",
            Self::NativeActions => "native_actions",
            Self::MultiAgent => "multi_agent",
            Self::Skills => "skills",
            Self::CodeIntelligence => "code_intelligence",
            Self::Web => "web",
            Self::Media => "media",
            Self::Authoring => "authoring",
            Self::HostInteraction => "host_interaction",
            Self::ExternalTools => "external_tools",
            Self::Schedule => "schedule",
            Self::Secrets => "secrets",
        }
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|id| id.as_str() == value)
            .ok_or_else(|| format!("unknown capability: {value}"))
    }
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Browser => "Browse/interact with pages",
            Self::ComputerUse => "Observe/control the desktop",
            Self::NativeActions => "Use installed apps deterministically",
            Self::MultiAgent => "Delegate work",
            Self::Skills => "Load instructions",
            Self::CodeIntelligence => "Symbols/references/diagnostics",
            Self::Web => "Fetch/search web",
            Self::Media => "Inspect images",
            Self::Authoring => "Manage skills",
            Self::HostInteraction => "Ask the user",
            Self::ExternalTools => "Connected MCP tools",
            Self::Schedule => {
                "Use session_schedule for periodic checks and reports in this conversation \
                without shell sleep loops. Also supports independent scheduled automation."
            }
            Self::Secrets => "Configure credentials",
        }
    }
}

pub fn tool_capability(name: &str) -> Option<CapabilityId> {
    match name {
        name if name.starts_with("browser_") => Some(CapabilityId::Browser),
        "computer_observe" | "computer_verify" | "computer_act" | "computer_record" => {
            Some(CapabilityId::ComputerUse)
        }
        "native_capabilities" | "native_action" | "native_verify" => {
            Some(CapabilityId::NativeActions)
        }
        "spawn_agent" => Some(CapabilityId::MultiAgent),
        "load_skill" => Some(CapabilityId::Skills),
        "find_symbol" | "read_symbol" | "find_references" | "diagnostics" | "blast_radius" => {
            Some(CapabilityId::CodeIntelligence)
        }
        "web_fetch" | "web_search" => Some(CapabilityId::Web),
        "view_image" => Some(CapabilityId::Media),
        "save_skill" | "delete_skill" => Some(CapabilityId::Authoring),
        "request_user_input" => Some(CapabilityId::HostInteraction),
        "secret_apply" | "secret_inspect" | "secret_generate" => Some(CapabilityId::Secrets),
        "schedule_inspect" | "schedule_manage" | "session_schedule" => Some(CapabilityId::Schedule),
        name if name.starts_with("mcp__") => Some(CapabilityId::ExternalTools),
        _ => None,
    }
}

/// The activated packs of one SESSION, shared by every turn's disclosure.
///
/// A turn's engine is built and dropped per turn, and it must not own the
/// answer to "which packs did the model enable": the runtime told the model
/// those tools are available on the following request, and the following
/// request can belong to a later turn. This cell is that one owner.
///
/// Two facts live here, because they have two authorities:
///
/// - `session`: activations no goal record owns — a Chat turn's enable, or a
///   Full-authority enable that deliberately writes no grant. They last for the
///   session.
/// - `goal`: what the bound goal contributes — its durable rows plus
///   activations made while it was bound. Binding another goal replaces this
///   set, so a new goal still starts with a small surface.
///
/// Availability and permission are not here: every turn recomputes them from
/// its own host facts, so a narrowed profile still gates what this cell holds.
#[derive(Clone)]
struct SessionCapabilityBinding {
    store: Arc<dyn leveler_storage::SessionCapabilityStore>,
    session: leveler_core::SessionId,
}

#[derive(Clone, Default)]
pub struct SharedCapabilityActivation {
    session: Arc<RwLock<BTreeSet<CapabilityId>>>,
    goal: Arc<RwLock<BTreeSet<CapabilityId>>>,
    /// Durable owner of session-level activations, bound by the product when
    /// a real session scope exists. Absent in embedded/test cells, which keep
    /// their process-local behavior.
    binding: Arc<RwLock<Option<SessionCapabilityBinding>>>,
    restored: Arc<std::sync::atomic::AtomicBool>,
}

impl SharedCapabilityActivation {
    pub fn new(active: impl IntoIterator<Item = CapabilityId>) -> Self {
        Self {
            session: Arc::new(RwLock::new(active.into_iter().collect())),
            goal: Arc::new(RwLock::new(BTreeSet::new())),
            binding: Arc::new(RwLock::new(None)),
            restored: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Bind this session's activation cell to its durable Session authority.
    /// The store is only consulted for session-level activations; goal-bound
    /// activations remain in the goal record.
    pub fn attach_store(
        &self,
        store: Arc<dyn leveler_storage::SessionCapabilityStore>,
        session: impl Into<String>,
    ) {
        let mut slot = self.binding.write().expect("capability lock");
        if slot.is_none() {
            *slot = Some(SessionCapabilityBinding {
                store,
                session: leveler_core::SessionId::new(session),
            });
        }
    }

    /// Load durable session activations once for this process's cell. Unknown
    /// or retired ids are skipped; availability and permission are still
    /// computed fresh by every turn's disclosure and never stored here.
    pub async fn restore_session_activations(&self) -> Result<(), String> {
        if self.restored.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let Some(binding) = self.binding.read().expect("capability lock").clone() else {
            return Ok(());
        };
        let saved = binding
            .store
            .session_capabilities(&binding.session)
            .await
            .map_err(|error| format!("restored capability lookup failed: {error}"))?;
        let restored: BTreeSet<CapabilityId> = saved
            .iter()
            .filter_map(|id| CapabilityId::parse(id).ok())
            .collect();
        self.session
            .write()
            .expect("capability lock")
            .extend(restored);
        self.restored
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn persist_session(&self, id: CapabilityId) -> Result<(), String> {
        let Some(binding) = self.binding.read().expect("capability lock").clone() else {
            return Ok(());
        };
        binding
            .store
            .enable_session_capability(&binding.session, id.as_str(), leveler_core::now())
            .await
            .map_err(|error| format!("capability persistence failed: {error}"))
    }

    fn contains_session(&self, id: CapabilityId) -> bool {
        self.session.read().expect("capability lock").contains(&id)
    }

    fn contains(&self, id: CapabilityId) -> bool {
        self.session.read().expect("capability lock").contains(&id)
            || self.goal.read().expect("capability lock").contains(&id)
    }

    /// The union, read-only: asking which packs are active must not move one
    /// fact into the other's set.
    fn ids(&self) -> Vec<CapabilityId> {
        let session: BTreeSet<_> = self.session.read().expect("capability lock").clone();
        let goal: BTreeSet<_> = self.goal.read().expect("capability lock").clone();
        session.union(&goal).copied().collect()
    }

    fn insert_session(&self, id: CapabilityId) -> bool {
        self.session.write().expect("capability lock").insert(id)
    }

    fn insert_goal(&self, id: CapabilityId) -> bool {
        self.goal.write().expect("capability lock").insert(id)
    }

    /// The bound goal's activation is exactly its record plus what this turn
    /// activated on it. A different goal replaces it; the session's own
    /// activations are untouched.
    fn replace_goal(&self, next: BTreeSet<CapabilityId>) {
        *self.goal.write().expect("capability lock") = next;
    }
}

#[derive(Clone)]
struct GoalBinding {
    store: Arc<dyn GoalStore>,
    token: OwnershipToken,
    goal: GoalId,
}

pub struct CapabilityDisclosure {
    available: BTreeSet<CapabilityId>,
    /// Packs that became available DURING this turn — an external catalog whose
    /// server started while the turn was running. Availability is a host fact
    /// that can change mid-turn; the turn's surface must be able to say so
    /// without pretending the pack was offered from the beginning.
    late_available: RwLock<BTreeSet<CapabilityId>>,
    permitted: BTreeSet<CapabilityId>,
    /// Why a pack is not available on THIS turn, in the host's words. A pack
    /// whose tools could not be reached (an MCP server that is not up yet) looks
    /// identical to one that was never configured unless the difference is
    /// stated; the model must be able to tell "not offered" from "not ready".
    unavailable: RwLock<BTreeMap<CapabilityId, String>>,
    /// Capabilities that are part of the product's first-round surface. They
    /// are exposed without an enable round trip and are never persisted as a
    /// grant, so a goal restore cannot take them away.
    default_active: BTreeSet<CapabilityId>,
    active: SharedCapabilityActivation,
    binding: RwLock<Option<GoalBinding>>,
    enable_gate: Arc<tokio::sync::Mutex<()>>,
}
impl CapabilityDisclosure {
    pub fn new(
        available: Vec<CapabilityId>,
        permitted: Vec<CapabilityId>,
        active: Vec<CapabilityId>,
    ) -> Result<Self, String> {
        let available: BTreeSet<_> = available.into_iter().collect();
        let permitted: BTreeSet<_> = permitted.into_iter().collect();
        let active: BTreeSet<_> = active.into_iter().collect();
        if !active.is_subset(&available) || !active.is_subset(&permitted) {
            return Err("restored capability unavailable or not permitted".into());
        }
        Ok(Self {
            available,
            late_available: RwLock::new(BTreeSet::new()),
            permitted,
            unavailable: RwLock::new(BTreeMap::new()),
            default_active: BTreeSet::new(),
            active: SharedCapabilityActivation::new(active),
            binding: RwLock::new(None),
            enable_gate: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Build the disclosure of one turn over a session's shared activation.
    ///
    /// Unlike [`Self::new`], an activation the CURRENT turn's host facts do not
    /// support is not an error: the mode, the permission profile or a project
    /// switch may have narrowed since the enable. The cell keeps it, and
    /// [`Self::exposed`] reports the truth for this request.
    pub fn for_session(
        available: Vec<CapabilityId>,
        permitted: Vec<CapabilityId>,
        activation: SharedCapabilityActivation,
    ) -> Self {
        Self {
            available: available.into_iter().collect(),
            late_available: RwLock::new(BTreeSet::new()),
            permitted: permitted.into_iter().collect(),
            unavailable: RwLock::new(BTreeMap::new()),
            default_active: BTreeSet::new(),
            active: activation,
            binding: RwLock::new(None),
            enable_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Record, for this turn only, why an otherwise-offered pack has nothing to
    /// offer. It never changes availability or permission.
    pub fn with_unavailable(self, reasons: BTreeMap<CapabilityId, String>) -> Self {
        *self.unavailable.write().expect("capability lock") = reasons;
        self
    }

    /// Mark capabilities as part of the product's default surface.
    ///
    /// They must still be mechanically available and permitted; a default is
    /// exposure, not authority, so it can never widen what the host supports.
    pub fn with_default_active(mut self, defaults: Vec<CapabilityId>) -> Result<Self, String> {
        for id in defaults {
            if !self.available(id) || !self.permitted.contains(&id) {
                return Err(format!(
                    "default capability unavailable or not permitted: {}",
                    id.as_str()
                ));
            }
            self.default_active.insert(id);
        }
        Ok(self)
    }

    pub fn available(&self, id: CapabilityId) -> bool {
        self.available.contains(&id)
            || self
                .late_available
                .read()
                .expect("capability lock")
                .contains(&id)
    }

    /// Whether this host permits the pack at all.
    ///
    /// Distinct from [`Self::available`] (the tools exist) and from
    /// [`Self::exposed`] (they are on this request's surface): only the
    /// conjunction of the three is a pack the model could obtain right now.
    pub fn is_permitted(&self, id: CapabilityId) -> bool {
        self.permitted.contains(&id)
    }

    /// A pack whose tools arrived during this turn. It is offered from now on;
    /// the operator (permission) fact does not change.
    pub fn note_available(&self, id: CapabilityId) {
        if self.available.contains(&id) {
            return;
        }
        self.unavailable
            .write()
            .expect("capability lock")
            .remove(&id);
        if self
            .late_available
            .write()
            .expect("capability lock")
            .insert(id)
        {
            tracing::info!(
                capability = id.as_str(),
                event = "capability_became_available"
            );
        }
    }

    pub async fn enable_with_authority(
        &self,
        id: CapabilityId,
        unrestricted: bool,
    ) -> Result<bool, String> {
        if unrestricted {
            if !self.available(id) {
                return Err(format!("capability unavailable: {}", id.as_str()));
            }
            if !self.permitted.contains(&id) {
                return Err(format!("capability not permitted: {}", id.as_str()));
            }
            // Full removes the permission check, not disclosure. Activate the
            // pack for this session so its tools reach the following requests,
            // but never write a permission grant: exposure is not authority.
            // The activation itself is a Session fact (persisted so the same
            // session resumes with its enabled tools); availability and
            // permission are still recomputed on every request.
            if !self.active.contains_session(id) {
                self.active.persist_session(id).await?;
            }
            return Ok(self.active.insert_session(id));
        }
        self.enable(id).await
    }

    pub fn active(&self) -> Vec<CapabilityId> {
        self.active
            .ids()
            .into_iter()
            .filter(|id| self.available(*id) && self.permitted.contains(id))
            .collect()
    }
    pub fn exposed(&self, id: CapabilityId) -> bool {
        self.available(id)
            && self.permitted.contains(&id)
            && (self.default_active.contains(&id) || self.active.contains(id))
    }
    pub fn permits_tool(&self, name: &str) -> bool {
        tool_capability(name).is_none_or(|id| self.exposed(id))
    }

    /// Tool exposure for a review seat.
    ///
    /// A review child is never offered `capability` (it must not widen its
    /// own authority), so a pack that requires an explicit enable can never
    /// reach it. Its role's read-only investigation packs — code intelligence
    /// and the Lead Reviewer's restricted investigation delegation — are
    /// therefore exposed whenever the host provides and permits them. Every
    /// other pack keeps the normal exposure rule: the role default is not a
    /// second authority over what the session activated.
    ///
    /// `multi_agent` on a review seat means the restricted investigation tool,
    /// never the ordinary spawn surface: the review candidate table only ever
    /// adds the restricted definition. Availability and permission still come
    /// from the host, so the product delegation switch still removes it.
    pub fn permits_tool_for_review(&self, name: &str) -> bool {
        match tool_capability(name) {
            Some(id @ (CapabilityId::CodeIntelligence | CapabilityId::MultiAgent)) => {
                self.exposed_for_review(id)
            }
            None => true,
            Some(id) => self.exposed(id),
        }
    }

    /// A read-only role default: available AND permitted, without requiring
    /// an activation the review seat has no protocol to perform.
    fn exposed_for_review(&self, id: CapabilityId) -> bool {
        self.available(id) && self.permitted.contains(&id)
    }
    /// A delegated child's own bounded disclosure.
    ///
    /// It inherits the parent's currently exposed packs as a snapshot but owns
    /// an independent activation cell with no session binding: a child can
    /// never enable a pack for its parent, a sibling or the resumed session.
    /// Structural child-only exclusions apply (no MCP, authoring, host
    /// interaction or ordinary delegation from a non-review child).
    pub fn for_child(&self) -> Self {
        self.isolated_child(false)
    }

    /// The review seat's bounded disclosure: independent state like
    /// [`Self::for_child`] while retaining `multi_agent` for its fixed
    /// read-only investigation surface.
    pub fn for_review_child(&self) -> Self {
        self.isolated_child(true)
    }

    fn isolated_child(&self, review_seat: bool) -> Self {
        let keep = |id: CapabilityId| {
            if id == CapabilityId::MultiAgent {
                review_seat
            } else {
                !matches!(
                    id,
                    CapabilityId::Authoring
                        | CapabilityId::HostInteraction
                        | CapabilityId::ExternalTools
                )
            }
        };
        let available: BTreeSet<_> = self
            .available
            .iter()
            .copied()
            .filter(|id| keep(*id))
            .collect();
        let permitted: BTreeSet<_> = self
            .permitted
            .iter()
            .copied()
            .filter(|id| keep(*id))
            .collect();
        let default_active = self
            .default_active
            .iter()
            .copied()
            .filter(|id| available.contains(id) && permitted.contains(id))
            .collect();
        let seed: BTreeSet<CapabilityId> = self
            .active()
            .into_iter()
            .filter(|id| available.contains(id) && permitted.contains(id))
            .collect();
        Self {
            available,
            late_available: RwLock::new(BTreeSet::new()),
            permitted,
            unavailable: RwLock::new(self.unavailable.read().expect("capability lock").clone()),
            default_active,
            active: SharedCapabilityActivation::new(seed),
            binding: RwLock::new(None),
            enable_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
    pub fn fresh(&self) -> Self {
        Self::new(
            self.available
                .iter()
                .copied()
                .chain(
                    self.late_available
                        .read()
                        .expect("capability lock")
                        .iter()
                        .copied(),
                )
                .collect(),
            self.permitted.iter().copied().collect(),
            vec![],
        )
        .expect("empty active set")
        .with_default_active(self.default_active.iter().copied().collect())
        .expect("defaults were valid on the parent")
    }
    /// The catalog the model reads. `exposed` is the truth for this request;
    /// `permitted` is the authority fact. FullAccess makes every available
    /// capability permitted, but an unenabled pack is still not exposed.
    pub fn catalog_with_authority(&self, _unrestricted: bool) -> serde_json::Value {
        self.catalog()
    }

    pub fn catalog(&self) -> serde_json::Value {
        serde_json::json!(Self::catalog_entries(self))
    }
    fn catalog_entries(&self) -> Vec<serde_json::Value> {
        CapabilityId::ALL
            .into_iter()
            .map(|id| {
                let mut entry = serde_json::json!({
                    "id": id.as_str(), "description": id.description(),
                    "available": self.available(id),
                    "permitted": self.permitted.contains(&id),
                    "exposed": self.exposed(id),
                });
                let unavailable = self.unavailable.read().expect("capability lock");
                if let Some(reason) = unavailable.get(&id) {
                    entry["detail"] = serde_json::Value::String(reason.clone());
                }
                entry
            })
            .collect()
    }
    pub async fn enable(&self, id: CapabilityId) -> Result<bool, String> {
        tracing::info!(
            capability = id.as_str(),
            event = "capability_enable_requested"
        );
        if !self.available(id) {
            return Err(format!("capability unavailable: {}", id.as_str()));
        }
        if !self.permitted.contains(&id) {
            return Err(format!("capability not permitted: {}", id.as_str()));
        }
        let _guard = self.enable_gate.lock().await;
        if self.exposed(id) {
            return Ok(false);
        }
        let binding = self.binding.read().expect("capability lock").clone();
        let Some(binding) = binding else {
            // No goal owns this activation: it is the session's, and its
            // durable record lives with the Session so a resumed process sees
            // the same activated pack on its first request.
            self.active.persist_session(id).await?;
            self.active.insert_session(id);
            tracing::info!(capability = id.as_str(), event = "capability_enabled");
            return Ok(true);
        };
        binding
            .store
            .enable_capability(&binding.token, &binding.goal, id.as_str())
            .await
            .map_err(|error| format!("capability persistence failed: {error}"))?;
        self.active.insert_goal(id);
        tracing::info!(capability = id.as_str(), event = "capability_enabled");
        Ok(true)
    }
    pub async fn bind_goal(
        &self,
        store: Arc<dyn GoalStore>,
        token: OwnershipToken,
        goal: GoalId,
    ) -> Result<(), String> {
        let _guard = self.enable_gate.lock().await;
        let restored = store
            .active_capabilities(&goal)
            .await
            .map_err(|e| e.to_string())?;
        let active: BTreeSet<_> = restored
            .iter()
            .filter(|id| id.as_str() != "memory")
            .map(|id| CapabilityId::parse(id))
            .collect::<Result<_, _>>()?;
        let available: BTreeSet<_> = self
            .available
            .iter()
            .copied()
            .chain(
                self.late_available
                    .read()
                    .expect("capability lock")
                    .iter()
                    .copied(),
            )
            .collect();
        if !active.is_subset(&available) || !active.is_subset(&self.permitted) {
            return Err("restored capability unavailable or not permitted".into());
        }
        // The bound goal's durable activations replace the previous goal's, so
        // a new goal never inherits an older one's pack. This session's own
        // activations are untouched.
        self.active.replace_goal(active);
        *self.binding.write().expect("capability lock") = Some(GoalBinding { store, token, goal });
        tracing::info!(event = "tool_surface_changed", reason = "resume_restored", active_capabilities = ?self.active());
        Ok(())
    }
}

pub fn control_definition() -> ToolDefinition {
    ToolDefinition {
        name: "capability".into(),
        description: "Discover optional capabilities (list/status); enable a needed capability for subsequent requests.".into(),
        input_schema: serde_json::json!({"type":"object","properties":{
            "action":{"type":"string","enum":["list","status","enable"]},
            "id":{"type":"string"}},
            "required":["action"],
            "oneOf":[
                {"properties":{"action":{"const":"list"}}},
                {"properties":{"action":{"const":"status"}}},
                {"properties":{"action":{"const":"enable"}},"required":["id"]}
            ],
            "additionalProperties":false}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn legacy_goal_activation_skips_only_the_retired_pack() {
        use leveler_core::{BootId, OwnerEpoch, RuntimeId, TaskId};
        use leveler_storage::{
            MemoryGoalStore, MemoryOwnershipState, MemoryOwnershipStore, OwnershipStore,
        };
        let ownership = Arc::new(MemoryOwnershipState::new());
        let task = TaskId::new("legacy-capability-goal");
        ownership.register_task(&task);
        let token = MemoryOwnershipStore::new(ownership.clone())
            .acquire(
                &task,
                &RuntimeId::new("runtime"),
                &BootId::new("boot"),
                OwnerEpoch::UNOWNED,
            )
            .await
            .unwrap();
        let store = Arc::new(MemoryGoalStore::new().with_ownership(ownership));
        let goal = store
            .open(&token, "resume work", leveler_core::now())
            .await
            .unwrap();
        store
            .enable_capability(&token, &goal, "memory")
            .await
            .unwrap();
        store
            .enable_capability(&token, &goal, "browser")
            .await
            .unwrap();
        let disclosure = CapabilityDisclosure::new(
            vec![CapabilityId::Browser],
            vec![CapabilityId::Browser],
            vec![],
        )
        .unwrap();
        disclosure
            .bind_goal(store.clone(), token.clone(), goal.clone())
            .await
            .unwrap();
        assert_eq!(disclosure.active(), vec![CapabilityId::Browser]);
        store
            .enable_capability(&token, &goal, "unknown_future_pack")
            .await
            .unwrap();
        assert!(
            disclosure
                .bind_goal(store, token, goal)
                .await
                .unwrap_err()
                .contains("unknown_future_pack")
        );
    }

    #[tokio::test]
    async fn enabled_pack_exposes_only_its_tools_and_is_idempotent() {
        let state = CapabilityDisclosure::new(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            vec![],
        )
        .unwrap();
        assert!(!state.permits_tool("browser_tab"));
        assert!(state.permits_tool("run_command"));
        assert!(state.enable(CapabilityId::Browser).await.unwrap());
        assert!(state.permits_tool("browser_tab"));
        assert!(!state.permits_tool("spawn_agent"));
        assert!(!state.enable(CapabilityId::Browser).await.unwrap());
        assert!(state.fresh().active().is_empty());
    }
    #[tokio::test]
    async fn full_capability_authority_activates_exposure_without_persisting_a_grant() {
        // Production resolves `permitted` from `available` in FullAccess; Web
        // stays available-but-unpermitted here to prove disclosure still obeys
        // the host's authority fact.
        let state = CapabilityDisclosure::new(
            vec![CapabilityId::Skills, CapabilityId::Web],
            vec![CapabilityId::Skills],
            vec![],
        )
        .unwrap();
        assert!(
            state
                .enable_with_authority(CapabilityId::Web, false)
                .await
                .unwrap_err()
                .contains("not permitted")
        );
        assert!(
            state
                .enable_with_authority(CapabilityId::Skills, true)
                .await
                .unwrap(),
            "Full activates an available capability without approval"
        );
        assert!(state.exposed(CapabilityId::Skills));
        assert!(
            !state
                .enable_with_authority(CapabilityId::Skills, true)
                .await
                .unwrap(),
            "a second enable is idempotent"
        );
        assert!(
            state
                .enable_with_authority(CapabilityId::Browser, true)
                .await
                .unwrap_err()
                .contains("unavailable")
        );
        assert!(
            state.fresh().active().is_empty(),
            "the activation is session exposure, not a persisted grant"
        );
    }

    #[tokio::test]
    async fn a_default_capability_needs_no_enable_round_trip_and_is_not_a_grant() {
        let session = SharedCapabilityActivation::default();
        let default_turn = |activation: SharedCapabilityActivation| {
            CapabilityDisclosure::for_session(
                vec![CapabilityId::Skills],
                vec![CapabilityId::Skills],
                activation,
            )
            .with_default_active(vec![CapabilityId::Skills])
            .unwrap()
        };
        let state = default_turn(session.clone());
        assert!(
            state.exposed(CapabilityId::Skills),
            "the product's default surface is visible on the first request"
        );
        assert!(state.permits_tool("load_skill"));
        assert!(
            !state.enable(CapabilityId::Skills).await.unwrap(),
            "a default is already exposed; enabling it is a no-op, not a new grant"
        );
        // The next turn builds its own disclosure over the same session cell.
        let next = default_turn(session);
        assert!(
            next.exposed(CapabilityId::Skills),
            "the default surface is not something a turn boundary can take away"
        );
        assert!(
            next.active().is_empty(),
            "a default must never be reported as a persisted grant"
        );
        assert!(state.fresh().exposed(CapabilityId::Skills));
    }

    #[tokio::test]
    async fn a_default_capability_cannot_be_permitted_or_available_by_itself() {
        let unavailable = CapabilityDisclosure::new(vec![], vec![], vec![]).unwrap();
        assert!(
            unavailable
                .with_default_active(vec![CapabilityId::Skills])
                .is_err()
        );
        let unpermitted =
            CapabilityDisclosure::new(vec![CapabilityId::Skills], vec![], vec![]).unwrap();
        assert!(
            unpermitted
                .with_default_active(vec![CapabilityId::Skills])
                .is_err()
        );
    }

    #[tokio::test]
    async fn availability_and_permission_both_gate_enable() {
        let state = CapabilityDisclosure::new(vec![CapabilityId::Skills], vec![], vec![]).unwrap();
        assert!(
            state
                .enable(CapabilityId::Browser)
                .await
                .unwrap_err()
                .contains("unavailable")
        );
        assert!(
            state
                .enable(CapabilityId::Skills)
                .await
                .unwrap_err()
                .contains("not permitted")
        );
        assert!(state.active().is_empty());
    }
    #[test]
    fn delegation_does_not_expose_authoring_and_catalog_is_small() {
        let state = CapabilityDisclosure::new(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            vec![CapabilityId::MultiAgent],
        )
        .unwrap();
        assert!(state.permits_tool("spawn_agent"));
        assert!(!state.permits_tool("save_skill"));
        assert!(
            leveler_model::estimate_text(&state.catalog().to_string())
                + leveler_model::estimate_tool_definitions(&[control_definition()])
                < 1000
        );
    }
    #[tokio::test]
    async fn child_activation_is_isolated_from_the_parent_session() {
        let session = SharedCapabilityActivation::new([CapabilityId::Browser]);
        let parent = CapabilityDisclosure::for_session(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            session,
        );
        let child = parent.for_child();
        assert!(child.enable(CapabilityId::Authoring).await.is_err());
        assert!(child.enable(CapabilityId::MultiAgent).await.is_err());
        assert!(child.enable(CapabilityId::ExternalTools).await.is_err());
        assert!(child.enable(CapabilityId::Skills).await.unwrap());
        assert!(child.exposed(CapabilityId::Skills));
        assert!(
            !parent.exposed(CapabilityId::Skills),
            "a child enable must not change the parent's or session's surface"
        );
        let review = parent.for_review_child();
        assert!(review.enable(CapabilityId::MultiAgent).await.unwrap());
        assert!(parent.enable(CapabilityId::Skills).await.unwrap());
        assert!(
            !child.exposed(CapabilityId::HostInteraction),
            "children never inherit host interaction"
        );
    }

    /// A turn's engine is thrown away; the session's activation is not. This
    /// is the surface a real TUI run saw vanish one turn after the enable.
    #[tokio::test]
    async fn a_session_activation_outlives_the_disclosure_of_one_turn() {
        let session = SharedCapabilityActivation::default();
        let turn_one = CapabilityDisclosure::for_session(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            session.clone(),
        );
        assert!(!turn_one.permits_tool("spawn_agent"));
        assert!(turn_one.enable(CapabilityId::MultiAgent).await.unwrap());

        let turn_two = CapabilityDisclosure::for_session(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            session.clone(),
        );
        assert!(
            turn_two.permits_tool("spawn_agent"),
            "the next turn's request must carry the pack the previous turn enabled"
        );
        let catalog = turn_two.catalog();
        let entry = catalog
            .as_array()
            .expect("the catalog is a list")
            .iter()
            .find(|entry| entry["id"] == "multi_agent")
            .expect("multi_agent is in the catalog");
        assert_eq!(entry["exposed"].as_bool(), Some(true));

        // Narrowed host facts gate it for this turn without destroying the
        // activation: authority is recomputed, exposure is remembered.
        let narrowed = CapabilityDisclosure::for_session(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL
                .into_iter()
                .filter(|id| *id != CapabilityId::MultiAgent)
                .collect(),
            session.clone(),
        );
        assert!(!narrowed.permits_tool("spawn_agent"));
        assert!(
            narrowed
                .enable(CapabilityId::MultiAgent)
                .await
                .unwrap_err()
                .contains("not permitted")
        );

        let turn_three = CapabilityDisclosure::for_session(
            CapabilityId::ALL.to_vec(),
            CapabilityId::ALL.to_vec(),
            session,
        );
        assert!(
            turn_three.permits_tool("spawn_agent"),
            "a gate that lifted must not have silently erased the activation"
        );
    }

    /// Goal activation stays scoped to its goal: a new goal starts small and
    /// does not inherit the previous goal's packs, while the session's own
    /// activations are not the goal's to take away.
    #[test]
    fn a_new_goal_replaces_the_goals_packs_and_keeps_the_sessions_own() {
        let session = SharedCapabilityActivation::default();
        session.replace_goal([CapabilityId::Skills].into_iter().collect());
        assert!(session.contains(CapabilityId::Skills));

        session.insert_session(CapabilityId::MultiAgent);
        session.replace_goal(BTreeSet::new());
        assert!(
            !session.contains(CapabilityId::Skills),
            "a new goal must not inherit the previous goal's activation"
        );
        assert!(
            session.contains(CapabilityId::MultiAgent),
            "the goal rebind is not the session's to revoke"
        );
        assert_eq!(session.ids(), vec![CapabilityId::MultiAgent]);
    }
}

#[cfg(test)]
mod session_capability_persistence_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct MemorySessionCapabilities {
        saved: std::sync::Mutex<BTreeMap<String, Vec<String>>>,
        fail: AtomicBool,
    }

    #[async_trait::async_trait]
    impl leveler_storage::SessionCapabilityStore for MemorySessionCapabilities {
        async fn session_capabilities(
            &self,
            session: &leveler_core::SessionId,
        ) -> Result<Vec<String>, leveler_storage::StorageError> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(leveler_storage::StorageError::InvalidData(
                    "store unavailable".into(),
                ));
            }
            Ok(self
                .saved
                .lock()
                .unwrap()
                .get(session.as_str())
                .cloned()
                .unwrap_or_default())
        }

        async fn enable_session_capability(
            &self,
            session: &leveler_core::SessionId,
            capability_id: &str,
            _now: leveler_core::Timestamp,
        ) -> Result<(), leveler_storage::StorageError> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(leveler_storage::StorageError::InvalidData(
                    "store unavailable".into(),
                ));
            }
            let mut saved = self.saved.lock().unwrap();
            let entry = saved.entry(session.as_str().to_string()).or_default();
            if !entry.iter().any(|id| id == capability_id) {
                entry.push(capability_id.to_string());
            }
            Ok(())
        }
    }

    fn disclosure(
        activation: SharedCapabilityActivation,
        available: Vec<CapabilityId>,
        permitted: Vec<CapabilityId>,
    ) -> CapabilityDisclosure {
        CapabilityDisclosure::for_session(available, permitted, activation)
    }

    #[tokio::test]
    async fn session_activation_persists_and_restores_for_the_same_session_only() {
        let store = Arc::new(MemorySessionCapabilities::default());
        let cell = SharedCapabilityActivation::default();
        cell.attach_store(store.clone(), "session-1");
        cell.restore_session_activations().await.unwrap();
        let first = disclosure(
            cell,
            vec![CapabilityId::Browser],
            vec![CapabilityId::Browser],
        );
        assert!(!first.exposed(CapabilityId::Browser));
        assert!(first.enable(CapabilityId::Browser).await.unwrap());
        assert!(first.exposed(CapabilityId::Browser));
        assert_eq!(
            store
                .saved
                .lock()
                .unwrap()
                .get("session-1")
                .cloned()
                .unwrap_or_default(),
            vec!["browser".to_string()]
        );

        // A new process: a fresh cell over the same session restores it
        // before the first request, without re-enabling.
        let restored_cell = SharedCapabilityActivation::default();
        restored_cell.attach_store(store.clone(), "session-1");
        restored_cell.restore_session_activations().await.unwrap();
        let resumed = disclosure(
            restored_cell,
            vec![CapabilityId::Browser],
            vec![CapabilityId::Browser],
        );
        assert!(resumed.exposed(CapabilityId::Browser));
        assert!(resumed.permits_tool("browser_tab"));

        // Another session never inherits it.
        let other_cell = SharedCapabilityActivation::default();
        other_cell.attach_store(store, "session-2");
        other_cell.restore_session_activations().await.unwrap();
        let other = disclosure(
            other_cell,
            vec![CapabilityId::Browser],
            vec![CapabilityId::Browser],
        );
        assert!(!other.exposed(CapabilityId::Browser));
    }

    #[tokio::test]
    async fn restored_activation_obeys_current_availability_and_permission() {
        let store = Arc::new(MemorySessionCapabilities::default());
        store.saved.lock().unwrap().insert(
            "session-1".into(),
            vec![
                "browser".into(),
                "multi_agent".into(),
                "retired_pack".into(),
                "memory".into(),
            ],
        );
        let cell = SharedCapabilityActivation::default();
        cell.attach_store(store, "session-1");
        cell.restore_session_activations().await.unwrap();

        // The retired/unknown ids were ignored; known ids were restored.
        assert_eq!(
            cell.ids(),
            vec![CapabilityId::Browser, CapabilityId::MultiAgent]
        );

        // Unavailable host fact: no exposure, catalog reports unavailable.
        let unavailable = disclosure(cell.clone(), vec![], vec![]);
        assert!(!unavailable.exposed(CapabilityId::Browser));
        assert!(unavailable.active().is_empty());
        let catalog = unavailable.catalog();
        let browser = catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "browser")
            .unwrap();
        assert_eq!(browser["available"], false);
        assert_eq!(browser["exposed"], false);

        // Narrowed permission: activation is kept as intent but not exposed.
        let unpermitted = disclosure(cell.clone(), vec![CapabilityId::Browser], vec![]);
        assert!(!unpermitted.exposed(CapabilityId::Browser));
        assert!(!unpermitted.permits_tool("browser_tab"));
        assert!(unpermitted.active().is_empty());
        assert!(
            unpermitted
                .enable(CapabilityId::Browser)
                .await
                .unwrap_err()
                .contains("not permitted")
        );

        // Permission restored later: the remembered activation applies.
        let allowed = disclosure(
            cell,
            vec![CapabilityId::Browser],
            vec![CapabilityId::Browser],
        );
        assert!(allowed.exposed(CapabilityId::Browser));
    }

    #[tokio::test]
    async fn failed_activation_persistence_never_exposes_the_pack() {
        let store = Arc::new(MemorySessionCapabilities::default());
        store.fail.store(true, Ordering::SeqCst);
        for unrestricted in [false, true] {
            let cell = SharedCapabilityActivation::default();
            cell.attach_store(store.clone(), "session-1");
            let state = disclosure(
                cell,
                vec![CapabilityId::Browser],
                vec![CapabilityId::Browser],
            );
            let error = if unrestricted {
                state
                    .enable_with_authority(CapabilityId::Browser, true)
                    .await
                    .unwrap_err()
            } else {
                state.enable(CapabilityId::Browser).await.unwrap_err()
            };
            assert!(error.contains("capability persistence failed"), "{error}");
            assert!(!state.exposed(CapabilityId::Browser));
            assert!(state.active().is_empty());
        }
        // Restore failure is reported, not silently treated as empty.
        let cell = SharedCapabilityActivation::default();
        cell.attach_store(store, "session-1");
        assert!(
            cell.restore_session_activations()
                .await
                .unwrap_err()
                .contains("restored capability lookup failed")
        );
    }

    #[tokio::test]
    async fn restored_session_activation_coexists_with_goal_activations() {
        let store = Arc::new(MemorySessionCapabilities::default());
        store
            .saved
            .lock()
            .unwrap()
            .insert("session-1".into(), vec!["browser".into()]);
        let cell = SharedCapabilityActivation::default();
        cell.attach_store(store, "session-1");
        cell.restore_session_activations().await.unwrap();
        cell.replace_goal([CapabilityId::Skills].into_iter().collect());
        assert!(cell.contains(CapabilityId::Browser));
        assert!(cell.contains(CapabilityId::Skills));
        cell.replace_goal(BTreeSet::new());
        assert!(cell.contains(CapabilityId::Browser));
        assert!(!cell.contains(CapabilityId::Skills));
    }
}

#[cfg(test)]
mod native_capability_tests {
    use super::*;

    #[test]
    fn every_native_tool_belongs_to_native_actions() {
        for tool in ["native_capabilities", "native_action", "native_verify"] {
            assert_eq!(tool_capability(tool), Some(CapabilityId::NativeActions));
        }
        assert_eq!(CapabilityId::NativeActions.as_str(), "native_actions");
        assert!(CapabilityId::ALL.contains(&CapabilityId::NativeActions));
        assert_eq!(
            CapabilityId::parse("native_actions"),
            Ok(CapabilityId::NativeActions)
        );
    }
}

#[cfg(test)]
mod review_surface_tests {
    use super::*;

    /// A review seat cannot perform the `capability enable` round trip, so its
    /// read-only investigation packs are role defaults. The ordinary agent
    /// keeps the on-demand rule: exposure is not authority and an unenabled
    /// pack is still absent from its request.
    #[test]
    fn a_review_seat_sees_its_investigation_packs_without_an_enable() {
        let packs = vec![CapabilityId::CodeIntelligence, CapabilityId::MultiAgent];
        let state = CapabilityDisclosure::new(packs.clone(), packs, vec![]).unwrap();
        assert!(state.permits_tool_for_review("find_symbol"));
        assert!(state.permits_tool_for_review("spawn_agent"));
        assert!(!state.permits_tool("find_symbol"));
        assert!(!state.permits_tool("spawn_agent"));
    }
}

#[cfg(test)]
mod on_demand_pack_tests {
    use super::*;

    /// Scheduling and credential tools were always in the initial surface,
    /// where a coding task never used them. They are real capabilities, not
    /// core primitives: hidden until the model enables the pack, and visible
    /// on the following request.
    #[test]
    fn schedule_and_secrets_are_on_demand_packs() {
        for (tool, id) in [
            ("schedule_inspect", CapabilityId::Schedule),
            ("schedule_manage", CapabilityId::Schedule),
            ("session_schedule", CapabilityId::Schedule),
            ("secret_apply", CapabilityId::Secrets),
            ("secret_inspect", CapabilityId::Secrets),
            ("secret_generate", CapabilityId::Secrets),
        ] {
            assert_eq!(tool_capability(tool), Some(id), "{tool}");
        }
        let hidden = CapabilityDisclosure::new(
            vec![CapabilityId::Schedule, CapabilityId::Secrets],
            vec![CapabilityId::Schedule, CapabilityId::Secrets],
            vec![],
        )
        .unwrap();
        assert!(!hidden.permits_tool("schedule_manage"));
        assert!(!hidden.permits_tool("secret_apply"));

        let enabled = CapabilityDisclosure::new(
            vec![CapabilityId::Schedule, CapabilityId::Secrets],
            vec![CapabilityId::Schedule, CapabilityId::Secrets],
            vec![CapabilityId::Schedule, CapabilityId::Secrets],
        )
        .unwrap();
        assert!(enabled.permits_tool("schedule_manage"));
        assert!(enabled.permits_tool("secret_apply"));
    }
}
