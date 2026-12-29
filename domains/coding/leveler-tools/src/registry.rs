//! The tool registry: registration, schema validation, and dispatch (spec §18.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_core::{ceil_char_boundary, floor_char_boundary};
use leveler_execution::RiskLevel;
use leveler_model::ToolDefinition;

use crate::capabilities::Capabilities;
use crate::tool::{ParallelClass, Tool, ToolContext, ToolError, ToolOutput};

/// The canonical observe-class (read-only) tool list. This is THE single
/// source for "may run without a plan / read-only subset" decisions — the
/// R006 incident came from a second, narrower copy of this list drifting
/// (git_status missing) and the plan gate refusing a read-only tool.
///
/// `session_history` is composed by the APPLICATION and registered only on a
/// manual review surface; listing it here is what keeps it alive through the
/// reviewer's read-only projection.
pub const OBSERVE_CLASS_TOOLS: &[&str] = &[
    "blast_radius",
    "computer_observe",
    "computer_verify",
    "diagnostics",
    "find_references",
    "find_symbol",
    "get_task",
    "load_skill",
    "memory_search",
    "native_capabilities",
    "native_verify",
    "read",
    "read_project_rules",
    "read_symbol",
    "secret_inspect",
    "session_history",
    "update_plan",
    "view_image",
];

/// Every tool name [`model_surface`] can build with every pack on and every
/// handle present. A stored agent definition naming anything else is invalid:
/// a retired tool has no implementation to reach. Harness controls are not in
/// it.
pub const MODEL_SURFACE_TOOLS: &[&str] = &[
    "blast_radius",
    "browser_act",
    "browser_inspect",
    "browser_tab",
    "command",
    "computer_act",
    "computer_observe",
    #[cfg(target_os = "macos")]
    "computer_record",
    "computer_verify",
    "diagnostics",
    "edit",
    "find_references",
    "find_symbol",
    "get_task",
    "kill_task",
    "load_skill",
    "native_action",
    "native_capabilities",
    "native_verify",
    "read",
    "read_project_rules",
    "read_symbol",
    "secret_apply",
    "secret_generate",
    "secret_inspect",
    "view_image",
    "wait_task",
    "web_fetch",
    "web_search",
    "write",
];

/// Tools that never belong to a read-only role's surface. Background-task
/// lifecycle is one case: a detached process outlives the role, its task and
/// the reviewed object, and the same seat cannot hold the tools to stop it.
/// Native host actions are the other: the installed application performs its
/// own I/O outside every sandbox this process can enforce, so its probe and
/// Sent-mail check would read host state outside the object the seat was
/// given.
const READ_ONLY_ROLE_EXCLUDED: &[&str] = &[
    "get_task",
    "kill_task",
    "native_capabilities",
    "native_verify",
    "wait_task",
];

/// True when `name` belongs on a structurally read-only role's surface. The
/// one command tool is included because the role ceiling forces
/// `WriteScope::None`; every other included name is a Safe observe-class tool.
pub fn is_read_only_role_surface_tool(name: &str) -> bool {
    name == "command"
        || (OBSERVE_CLASS_TOOLS.contains(&name) && !READ_ONLY_ROLE_EXCLUDED.contains(&name))
}

/// Holds the available tools and validates arguments before dispatching.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
    /// Where a result larger than the per-call budget is saved before its
    /// preview is bounded. `None` keeps the old truncation-with-marker
    /// behavior: the content is gone, and the marker says so.
    ///
    /// The store belongs to the registry, not to `ToolContext`: it is a
    /// capability the host composes ONCE for the whole surface (like the
    /// language server and the browser), not per-call authority. Tools that
    /// already own a store (`command`) keep spilling on their own.
    artifact_store: Option<Arc<leveler_execution::ArtifactStore>>,
    /// Tool definitions include generated JSON schemas. Building them on every
    /// model request is both waste and a large synchronous frame inside a deep
    /// async turn; build once per registry and filter subsets from the cache.
    definitions_cache: std::sync::OnceLock<Vec<ToolDefinition>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Save oversized results to `store` instead of dropping their middle.
    /// Subsets inherit the store: narrowing the tool surface must not silently
    /// change what happens to a result that is still too large.
    pub fn with_artifact_store(mut self, store: Arc<leveler_execution::ArtifactStore>) -> Self {
        self.artifact_store = Some(store);
        self
    }

    /// An empty registry that keeps this one's host capabilities.
    fn empty_like(&self) -> ToolRegistry {
        ToolRegistry {
            tools: BTreeMap::new(),
            artifact_store: self.artifact_store.clone(),
            definitions_cache: std::sync::OnceLock::new(),
        }
    }

    /// Register a tool. A later registration with the same name replaces it.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.definitions_cache.take();
        self.tools.insert(tool.name().to_string(), tool);
    }

    /// Carry the parent's already-built definitions for exactly the tools a
    /// subset contains. The subset's first `definitions()` call then filters a
    /// cached list instead of regenerating every JSON schema.
    fn inherit_definition_cache(&self, subset: &mut ToolRegistry) {
        let Some(all) = self.definitions_cache.get() else {
            return;
        };
        let kept: Vec<ToolDefinition> = all
            .iter()
            .filter(|definition| subset.tools.contains_key(&definition.name))
            .cloned()
            .collect();
        let _ = subset.definitions_cache.set(kept);
    }

    /// Names of every registered tool in stable order.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools.get(name)
    }

    /// Whether `name` is a registered tool that edits workspace files.
    /// See [`Tool::mutates_files`]. Unknown names are `false` — an unroutable
    /// call is refused before it could mutate anything.
    pub fn mutates_files(&self, name: &str) -> bool {
        self.tools.get(name).is_some_and(|t| t.mutates_files())
    }

    /// Whether this call blocks on external asynchronous work. Unknown tools
    /// answer `false`, so they are never exempt from progress accounting.
    pub fn is_external_wait(&self, name: &str, input: &serde_json::Value) -> bool {
        self.tools
            .get(name)
            .is_some_and(|tool| tool.is_external_wait(input))
    }

    /// Whether `name` is a registered tool that executes a shell command.
    /// See [`Tool::runs_command`]. Unknown names are `false`.
    /// Whether re-running this tool after a crash is guaranteed to have no
    /// external effect (see [`Tool::replay_is_side_effect_free`]). An UNKNOWN
    /// tool answers `false`: recovery must never auto-replay something this
    /// build cannot ask about.
    pub fn replay_is_side_effect_free(&self, name: &str) -> bool {
        self.tools
            .get(name)
            .is_some_and(|t| t.replay_is_side_effect_free())
    }

    /// Whether an interrupted call of this tool may be closed by recovery
    /// without human confirmation. An UNKNOWN tool answers `false`.
    pub fn recovery_is_skippable(&self, name: &str) -> bool {
        self.tools
            .get(name)
            .is_some_and(|t| t.recovery_is_skippable())
    }

    /// How this tool may share its round with other calls.
    ///
    /// `Network` wins if a tool ever claims both classes: the network path is
    /// the safer one (durable admission, bounded width) and a contradictory
    /// declaration must not silently buy the pure-read shortcut.
    pub fn parallel_class(&self, name: &str) -> ParallelClass {
        match self.tools.get(name) {
            Some(tool) if tool.supports_network_parallel() => ParallelClass::Network,
            Some(tool) if tool.supports_parallel() => ParallelClass::ReadOnly,
            _ => ParallelClass::Serial,
        }
    }

    pub fn runs_command(&self, name: &str) -> bool {
        self.tools.get(name).is_some_and(|t| t.runs_command())
    }

    /// A registry containing only pure read-only tools — search, read, symbol
    /// lookup, git status/diff, plan. Used to build an `explorer` sub-agent
    /// that physically cannot modify the workspace: the write tools aren't
    /// present, so a forbidden edit fails as "unknown tool" rather than
    /// relying on the model to obey a prompt.
    ///
    /// An explicit allowlist, NOT derived from `risk() == Safe`: the Safe label
    /// admits side effects that break the subset's guarantee (create_checkpoint
    /// resets the rollback baseline; wait_task consumes a background task's
    /// one-time settlement report). A newly added Safe tool stays out until
    /// listed here.
    /// The subset named by `allowed`, intersected with what this registry
    /// actually has.
    ///
    /// An empty `allowed` means "inherit everything" — a caller that wants to
    /// hand an agent nothing must say so some other way, because an empty
    /// allowlist is far more often a config typo than a deliberate lockout.
    /// Names that match nothing are ignored here; the caller validates them.
    pub fn named_subset(&self, allowed: &[String]) -> ToolRegistry {
        let mut subset = self.empty_like();
        if allowed.is_empty() {
            for tool in self.tools.values() {
                subset.register(tool.clone());
            }
            self.inherit_definition_cache(&mut subset);
            return subset;
        }
        for tool in self.tools.values() {
            if allowed.iter().any(|a| a == tool.name()) {
                subset.register(tool.clone());
            }
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// Build a subset from a host-supplied admission predicate. Used by a
    /// bounded execution surface (for example a Bot's tool/MCP allowlist) so
    /// disallowed tools are neither advertised nor dispatchable.
    pub fn filtered_subset(&self, keep: impl Fn(&str) -> bool) -> ToolRegistry {
        let mut subset = self.empty_like();
        let kept: Vec<std::sync::Arc<dyn Tool>> = self
            .tools
            .values()
            .filter(|tool| keep(tool.name()))
            .cloned()
            .collect();
        for tool in kept {
            subset.register(tool);
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// Only implementations independent of a user-selected directory.
    pub fn workspace_independent_subset(&self) -> ToolRegistry {
        let mut subset = self.empty_like();
        for tool in self
            .tools
            .values()
            .filter(|tool| !tool.requires_workspace())
        {
            subset.register(tool.clone());
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// Every tool except MCP proxies. A delegated agent gets this: an MCP
    /// server runs in its own unsandboxed process, outside any claimed write
    /// scope, so its effect cannot be bounded to a child's. Filtering the
    /// registry keeps the tool from being advertised at all — admission
    /// refuses it too, but offering a tool that can only ever be refused just
    /// burns the child's rounds.
    pub fn without_mcp_tools(&self) -> ToolRegistry {
        let mut subset = self.empty_like();
        for tool in self.tools.values() {
            if !tool.name().starts_with("mcp__") {
                subset.register(tool.clone());
            }
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// Every tool except those named.
    pub fn without_named(&self, names: &[&str]) -> ToolRegistry {
        let mut subset = self.empty_like();
        for tool in self.tools.values() {
            if !names.contains(&tool.name()) {
                subset.register(tool.clone());
            }
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    pub fn read_only_subset(&self) -> ToolRegistry {
        const READ_ONLY_TOOLS: &[&str] = OBSERVE_CLASS_TOOLS;
        let mut subset = self.empty_like();
        for tool in self.tools.values() {
            // Belt and braces: allowlisted AND still Safe-risk, so a future
            // risk bump on a listed tool drops it out automatically.
            if READ_ONLY_TOOLS.contains(&tool.name()) && tool.risk() == RiskLevel::Safe {
                subset.register(tool.clone());
            }
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// The structurally read-only seats (Explorer / Reviewer / Investigator
    /// and every read-only child role) hold the observe-class tools
    /// plus the one unified `command`. The role ceiling in [`ToolHost`] forces
    /// `WriteScope::None`, so `command` can read, search and query Git while
    /// every workspace mutation fails in the kernel. Background lifecycle
    /// tools are deliberately absent: a detached process outlives the role,
    /// the task and the reviewed object.
    pub fn read_only_role_subset(&self) -> ToolRegistry {
        let mut subset = self.empty_like();
        for tool in self.tools.values() {
            let name = tool.name();
            let allowed = is_read_only_role_surface_tool(name)
                && (name == "command" || tool.risk() == RiskLevel::Safe);
            if allowed {
                subset.register(tool.clone());
            }
        }
        self.inherit_definition_cache(&mut subset);
        subset
    }

    /// The tool definitions to advertise to the model (sorted by name).
    ///
    /// The schemas are generated once per registry. `register` invalidates the
    /// cache, and a subset inherits its parent's entries, so a permission or
    /// role projection does not regenerate every schema on every model request.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        if let Some(cached) = self.definitions_cache.get() {
            return cached.clone();
        }
        let built: Vec<ToolDefinition> = self
            .tools
            .values()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                input_schema: t.input_schema(),
            })
            .collect();
        let _ = self.definitions_cache.set(built.clone());
        built
    }

    /// Build the definitions now, at a caller-chosen point in the stack.
    ///
    /// A deep async turn should not be the first place a generated schema is
    /// built; warming the cache where the host composes the registry keeps the
    /// per-request path to a clone.
    pub fn precompute_definitions(&self) {
        let _ = self.definitions();
    }

    /// Normalize and schema-validate the arguments, then dispatch. Invalid
    /// JSON is never guessed (spec §10.4).
    ///
    /// NO POLICY LIVES HERE. Whether this call may happen at all — the
    /// permission profile, the read-only overlay, an owned write scope, the
    /// permission rules, approval — is decided ONCE by the ToolHost, which is
    /// the only thing that can produce the admitted call that reaches this
    /// method. The registry used to re-decide three of those, so a build had
    /// three authorization owners that had to agree; when they disagreed the
    /// one nobody was looking at won.
    pub async fn execute(
        &self,
        name: &str,
        input: serde_json::Value,
        context: ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let tool = self
            .get(name)
            .ok_or_else(|| ToolError::NotFound(name.to_string()))?
            .clone();

        // Resource presence is a structural prerequisite, not a second
        // permission decision. Grants cannot materialize a missing workspace.
        if tool.requires_workspace() {
            context.require_workspace()?;
        }
        let input = tool.normalize_input(input);
        // A structural rejection is final either way; the tool may only
        // choose the wording. run_command turns "\"program\" is a required
        // property" into guidance naming the exact mistake — the only
        // feedback loop a provider that ignores `required` ever sees.
        if let Err(schema_error) = validate_schema(name, &tool.input_schema(), &input) {
            if let Some(guidance) = tool.invalid_input_guidance(&input) {
                return Ok(ToolOutput::error(guidance));
            }
            return Err(schema_error);
        }

        let mut context = context;
        if let Some(witness) = context.invocation.take() {
            witness
                .set(std::any::Any::type_id(tool.as_ref()))
                .expect("one registry dispatch per witness");
        }
        let budget = context.policy.tool_output_budget;
        let mut output = tool.execute(input, context, cancellation).await?;
        // The ONE model-facing result bound: no single tool result may flood
        // the context window, whatever the tool's own intrinsic limits are
        // (some search tools have none). Keep the head and the tail — errors
        // and test failures often land at the end.
        //
        // This is a mechanical runtime guarantee about what the MODEL sees,
        // not a policy: it is applied to every dispatch, it cannot be granted
        // away, and a tool cannot opt out of it.
        output.content = cap_result(&output.content, budget, self.artifact_store.as_deref());
        Ok(output)
    }
}

/// Default hard ceiling on any single tool result (~12k tokens). Bytes, not
/// chars. Per-model budgets (`ModelLimits::max_tool_output_bytes`) may lower
/// it via [`ToolContext::tool_output_budget`].
pub const MAX_TOOL_OUTPUT: usize = 48 * 1024;
/// Smallest configured result budget. Below this, even a useful truncation
/// marker and one diagnostic line cannot be preserved.
pub const MIN_TOOL_OUTPUT: usize = 1024;

/// [`cap_output_with`] at the default budget.
///
/// Public because this is the ONE tool-result cap: `execute` applies it to
/// every registry tool, and the executor reuses it for content that bypasses
/// the registry (sub-agent results).
pub fn cap_output(s: &str) -> String {
    cap_output_with(s, MAX_TOOL_OUTPUT)
}

/// The model-facing bound for one result: [`cap_output_with`], but when a
/// store exists, the FULL content is saved first and the bounded output starts
/// with a reference to it.
///
/// The reference is the first line on purpose. Every later cap keeps a head
/// and a tail; a reference placed inside the preview could land in the elided
/// middle, and then the model would hold a partial result with no way to know
/// what it lost. The saved content is the only copy that is not subject to
/// this budget.
fn cap_result(s: &str, budget: usize, store: Option<&leveler_execution::ArtifactStore>) -> String {
    if s.len() <= budget {
        return s.to_string();
    }
    let Some(store) = store else {
        // No store: the content is gone. `cap_output_with`'s marker states the
        // elision, and `reference_only` recognizes that shape if hard-capacity
        // recovery later has to give up the preview too.
        return cap_output_with(s, budget);
    };
    let artifact = match store.write_text(s) {
        Ok(artifact) => artifact,
        Err(error) => {
            tracing::warn!(
                %error,
                bytes = s.len(),
                "tool result could not be saved; truncating with an explicit marker"
            );
            return cap_output_with(s, budget);
        }
    };
    let reference = leveler_model::tool_output::saved_reference(
        &artifact.path.display().to_string(),
        &artifact.sha256,
        artifact.size_bytes,
    );
    let payload_budget = budget.saturating_sub(reference.len() + 1);
    if payload_budget < MIN_TOOL_OUTPUT / 2 {
        // Too small even for the reference plus a useful preview. The budget
        // invariant wins, and the fallback still says the middle was elided.
        return cap_output_with(s, budget);
    }
    format!("{reference}\n{}", cap_output_with(s, payload_budget))
}

/// Truncate `s` to `budget` bytes, keeping the head (½ budget) and tail
/// (¼ budget) with an elision marker between. Slices only on UTF-8 boundaries.
pub fn cap_output_with(s: &str, budget: usize) -> String {
    if s.len() <= budget {
        return s.to_string();
    }
    if budget == 0 {
        return String::new();
    }
    let largest_marker = format!(
        "… [{} bytes (~{} tokens) elided to fit the context] …",
        s.len(),
        approx_tokens(s.len())
    );
    let framing = largest_marker.len() + 2;
    if framing >= budget {
        return s[..floor_char_boundary(s, budget)].to_string();
    }

    let keep = budget - framing;
    let head_budget = keep * 2 / 3;
    let tail_budget = keep - head_budget;
    let head = floor_char_boundary(s, head_budget);
    let tail = ceil_char_boundary(s, s.len() - tail_budget);
    let marker = format!(
        "… [{} bytes (~{} tokens) elided to fit the context] …",
        tail - head,
        approx_tokens(tail - head)
    );
    let output = format!("{}\n{marker}\n{}", &s[..head], &s[tail..]);
    if output.len() <= budget {
        output
    } else {
        // UTF-8 boundary rounding and a changing digit count should only save
        // space, but keep the hard invariant even if the marker format evolves.
        s[..floor_char_boundary(s, budget)].to_string()
    }
}

/// ~2.5 bytes/token heuristic for TOOL OUTPUT, matching the fold
/// accountant's weighting (`estimate_tokens` charges tool bytes at 2/5 —
/// calibrated against measured provider usage). The old bytes/4 figure
/// under-reported elided cost by ~60%, making a re-read look cheaper than
/// the context accountant would charge for it.
pub(crate) fn approx_tokens(bytes: usize) -> usize {
    (bytes * 2).div_ceil(5)
}

/// Validate `instance` against `schema`, returning a readable error listing the
/// schema violations.
fn validate_schema(
    tool: &str,
    schema: &serde_json::Value,
    instance: &serde_json::Value,
) -> Result<(), ToolError> {
    let validator = jsonschema::validator_for(schema).map_err(|e| ToolError::InvalidArguments {
        tool: tool.to_string(),
        message: format!("tool schema is itself invalid: {e}"),
    })?;

    let mut errors = Vec::new();
    for error in validator.iter_errors(instance) {
        render_validation_error(schema, instance, &error, "", 0, &mut errors);
    }
    dedupe_errors(&mut errors);

    if errors.is_empty() {
        Ok(())
    } else {
        Err(ToolError::InvalidArguments {
            tool: tool.to_string(),
            message: errors.join("; "),
        })
    }
}

/// Render one schema violation, expanding `oneOf`/`anyOf` failures into the
/// concrete branch constraint that failed.
///
/// `jsonschema` reports only "is not valid under any of the schemas listed in
/// the 'oneOf' keyword" for a branch failure. That is true but not actionable:
/// a model reading it cannot tell whether a field is missing, forbidden, or
/// the wrong type, and a real session spent a round guessing. When the instance
/// carries a discriminator (`action`, `kind`, `op`) we pick the matching
/// branch(es); otherwise we report the deduplicated branch requirements (for
/// example `call_id` / `command` for an empty citation). The wire schema is
/// unchanged; only the error text gets more precise.
fn render_validation_error(
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    error: &jsonschema::ValidationError<'_>,
    base_path: &str,
    depth: usize,
    out: &mut Vec<String>,
) {
    use jsonschema::error::ValidationErrorKind;

    let path = join_instance_path(base_path, error.instance_path.as_str());
    let keyword = match &error.kind {
        ValidationErrorKind::OneOfNotValid => Some("oneOf"),
        ValidationErrorKind::AnyOf => Some("anyOf"),
        _ => None,
    };
    if depth < 3
        && let Some(keyword) = keyword
        && let Some(branches) = keyword_branches(schema, error.schema_path.as_str(), keyword)
    {
        let sub_instance = if error.instance_path.as_str().is_empty() {
            instance
        } else {
            instance
                .pointer(error.instance_path.as_str())
                .unwrap_or(instance)
        };
        let matching: Vec<&serde_json::Value> = branches
            .iter()
            .filter(|branch| branch_matches(branch, sub_instance))
            .collect();
        let candidates: Vec<&serde_json::Value> = if matching.is_empty() {
            branches.iter().collect()
        } else {
            matching
        };
        let mut branch_errors = Vec::new();
        'branches: for branch in candidates {
            let Ok(branch_validator) = jsonschema::validator_for(branch) else {
                continue;
            };
            for branch_error in branch_validator.iter_errors(sub_instance) {
                render_validation_error(
                    branch,
                    sub_instance,
                    &branch_error,
                    &path,
                    depth + 1,
                    &mut branch_errors,
                );
                if branch_errors.len() >= 6 {
                    break 'branches;
                }
            }
        }
        dedupe_errors(&mut branch_errors);
        branch_errors.truncate(6);
        if !branch_errors.is_empty() {
            out.extend(branch_errors);
            return;
        }
    }
    // A violation of the instance itself has an empty JSON pointer. Printing
    // the location unconditionally produced `(at )`, which reads as a
    // truncated message: the model that hit it spent a turn guessing instead
    // of fixing the argument. Name the path only when there is one.
    let text = match &error.kind {
        // A `false` property schema rejects a field the selected variant does
        // not own. The generic message ("False schema does not allow ...") is
        // accurate but reads oddly; name the field and say it is not allowed.
        ValidationErrorKind::FalseSchema => "value is not allowed".to_owned(),
        // A forbidden optional field is spelled `{"type":"null"}` so an
        // explicit `null` matches serde's `Option`. A non-null value is still
        // "not allowed"; name the selected action so the model sees why.
        _ if error.to_string().contains("is not of type \"null\"") => {
            match instance.get("action").and_then(serde_json::Value::as_str) {
                Some(action) => format!("value is not allowed for action `{action}`"),
                None => "value is not allowed".to_owned(),
            }
        }
        _ => error.to_string(),
    };
    out.push(if path.is_empty() {
        text
    } else {
        format!("{text} (at {path})")
    });
}

/// The branch list of a `oneOf`/`anyOf` at `pointer`. `jsonschema` puts the
/// keyword location (or the enclosing schema location) in `schema_path`, so
/// accept both shapes: schema object containing the keyword, or the keyword
/// array itself.
fn keyword_branches<'a>(
    schema: &'a serde_json::Value,
    pointer: &str,
    keyword: &str,
) -> Option<&'a Vec<serde_json::Value>> {
    let fragment = if pointer.is_empty() {
        Some(schema)
    } else {
        schema.pointer(pointer)
    }?;
    if let Some(branches) = fragment.get(keyword).and_then(serde_json::Value::as_array) {
        return Some(branches);
    }
    if fragment.is_array()
        && pointer
            .rsplit('/')
            .next()
            .is_some_and(|segment| segment == keyword)
    {
        return fragment.as_array();
    }
    None
}

/// Whether an instance selects `branch` through a single-value discriminator
/// (`properties.<key>.const`, or a one-value `enum`) carried by the instance.
fn branch_matches(branch: &serde_json::Value, instance: &serde_json::Value) -> bool {
    let (Some(instance), Some(properties)) = (
        instance.as_object(),
        branch
            .get("properties")
            .and_then(serde_json::Value::as_object),
    ) else {
        return false;
    };
    let mut discriminated = false;
    for (key, property) in properties {
        let Some(property) = property.as_object() else {
            continue;
        };
        let expected = property.get("const").or_else(|| {
            property
                .get("enum")
                .and_then(serde_json::Value::as_array)
                .filter(|values| values.len() == 1)
                .map(|values| &values[0])
        });
        let Some(expected) = expected else {
            continue;
        };
        discriminated = true;
        if instance.get(key) != Some(expected) {
            return false;
        }
    }
    discriminated
}

fn join_instance_path(base: &str, relative: &str) -> String {
    if relative.is_empty() {
        base.to_owned()
    } else if base.is_empty() {
        relative.to_owned()
    } else {
        format!("{base}{relative}")
    }
}

fn dedupe_errors(errors: &mut Vec<String>) {
    let mut unique = Vec::with_capacity(errors.len());
    for error in errors.drain(..) {
        if !unique.contains(&error) {
            unique.push(error);
        }
    }
    *errors = unique;
}

/// Optional capability implementation packs for mechanical registry composition.
/// The host chooses available implementations; the coding harness owns the
/// current model-visible exposure and permission decisions independently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CapabilityPacks {
    /// Symbol navigation over a language server.
    pub code_intelligence: bool,
    /// Fetching a URL. Needs network.
    pub web_fetch: bool,
    /// Searching the web. Needs a configured search key.
    pub web_search: bool,
    /// Showing the model an image. Needs a model that accepts one.
    pub media: bool,
    /// Skill loading.
    pub skills: bool,
    /// The browser. Needs a browser this machine can actually drive: the
    /// selected product installed, and for Safari, Remote Automation on.
    pub browser: bool,
    /// Native desktop observation and control. Needs a platform backend built
    /// into this binary; TCC grants are reported at call time.
    pub computer_use: bool,
    /// Deterministic actions over installed system applications. Needs a
    /// platform backend and a live probe of the target application.
    pub native_actions: bool,
}

impl CapabilityPacks {
    /// No optional capability: the primitives and the protocol, nothing else.
    pub const NONE: Self = Self {
        code_intelligence: false,
        web_fetch: false,
        web_search: false,
        media: false,

        skills: false,
        browser: false,
        computer_use: false,
        native_actions: false,
    };

    /// Every pack. The composition a host reaches when each capability is both
    /// enabled and available; also what tests use so a tool is never missing
    /// for an environmental reason.
    pub const ALL: Self = Self {
        code_intelligence: true,
        web_fetch: true,
        web_search: true,
        media: true,

        skills: true,
        browser: true,
        computer_use: true,
        native_actions: true,
    };

    /// Mechanical intersection of independently selected pack sets.
    ///
    /// The one operator that turns the two independent answers into a surface.
    /// Neither side can widen the other: a capability the product did not ask
    /// for stays off however capable the machine is, and one the machine
    /// cannot provide stays off however much the product wants it.
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            code_intelligence: self.code_intelligence && other.code_intelligence,
            web_fetch: self.web_fetch && other.web_fetch,
            web_search: self.web_search && other.web_search,
            media: self.media && other.media,

            skills: self.skills && other.skills,
            browser: self.browser && other.browser,
            computer_use: self.computer_use && other.computer_use,
            native_actions: self.native_actions && other.native_actions,
        }
    }
}

/// The Core Primitive Foundation, plus the lifecycle the command primitive
/// entails.
///
/// `read`, `edit`, `write` and `command` are here because they express
/// fundamental coding operations (§6.3). `get_task` / `wait_task`
/// / `kill_task` are here because `run_command` can start a background task,
/// and a task the caller cannot observe or stop is an orphan — they are that
/// primitive's lifecycle, not an optional capability.
///
/// Harness CONTROLS (`update_plan`, `update_goal`, `request_user_input`,
/// `request_permissions`, `spawn_agent`, `claim_write_scope`,
/// `report_finding`) are not here and never were a capability: they steer the
/// harness rather than touch the world, and the coding harness registers them
/// (`leveler_agent::register_harness_controls`).
pub fn core_surface(capabilities: &Capabilities) -> ToolRegistry {
    use crate::tools;
    let commands = Arc::new(tools::CommandExecution::new(
        capabilities.background_tasks.clone(),
        capabilities.artifact_store.clone(),
    ));
    let mut registry = ToolRegistry::new();
    // `read` is the one structured read tool. Search, listing and Git
    // inspection are ordinary commands: `command` is the single execution
    // contract for every role.
    registry.register(Arc::new(tools::ReadTool));
    // The project-rules index/retrieval lens. Always present: the prompt
    // decides whether it has anything to point at, and a tool whose absence
    // would strand an undelivered rule section must not depend on a
    // capability flag.
    registry.register(Arc::new(tools::ReadProjectRulesTool));
    // edit / write: one host write path and one staleness contract. Deleting
    // and moving are ordinary shell operations through `command`; the host
    // keeps the write scope, approval and workspace snapshot underneath.
    registry.register(Arc::new(tools::EditTool));
    registry.register(Arc::new(tools::WriteTool));
    // Credential custody: the model can place a captured value, never read it.
    // The tools refuse when no vault is attached to the execution.
    registry.register(Arc::new(tools::SecretApplyTool));
    registry.register(Arc::new(tools::SecretInspectTool));
    // A host-generated credential: the model receives a reference and the
    // person receives an owner-only file. The value is never in the context.
    registry.register(Arc::new(tools::SecretGenerateTool));
    // One model-visible command line. The retired argv and shell forms have
    // no implementation, no registry entry and no dispatch path.
    registry.register(Arc::new(tools::CommandTool::new(commands)));
    let tasks = &capabilities.background_tasks;
    registry.register(Arc::new(tools::GetTaskTool::new(tasks.clone())));
    registry.register(Arc::new(tools::WaitTaskTool::new(tasks.clone())));
    registry.register(Arc::new(tools::KillTaskTool::new(tasks.clone())));
    registry
}

/// The model-visible surface: the core primitives plus the packs this host has
/// been asked for AND can provide.
///
/// Build the registered implementation set. The progressive coding harness
/// filters request schemas and admission from its goal-scoped disclosure state.
pub fn model_surface(packs: CapabilityPacks, capabilities: &Capabilities) -> ToolRegistry {
    use crate::tools;
    let mut registry = core_surface(capabilities);
    // One host capability, one owner: the store is composed here and every
    // tool result that has to be bounded can point at what it saved.
    registry.artifact_store = capabilities.artifact_store.clone();
    if packs.code_intelligence {
        let lsp = &capabilities.lsp;
        registry.register(Arc::new(tools::FindSymbolTool::new(lsp.clone())));
        registry.register(Arc::new(tools::ReadSymbolTool::new(lsp.clone())));
        registry.register(Arc::new(tools::FindReferencesTool::new(lsp.clone())));
        registry.register(Arc::new(tools::DiagnosticsTool::new(lsp.clone())));
        registry.register(Arc::new(tools::BlastRadiusTool::new(lsp.clone())));
    }
    if packs.web_fetch {
        registry.register(Arc::new(tools::WebFetchTool));
    }
    // The search pack needs BOTH halves and there is no stand-in for the
    // missing one: the flag says the product asked for search, the provider is
    // what a search actually takes. A provider-less `WebSearchTool` would be a
    // tool whose every call fails, so it is not built — and because it is never
    // built, `execute` has no "am I configured" branch to carry.
    if packs.web_search
        && let Some(provider) = &capabilities.search_provider
    {
        registry.register(Arc::new(tools::WebSearchTool::with_provider(
            provider.clone(),
        )));
    }
    if packs.media {
        registry.register(Arc::new(tools::ViewImageTool));
    }
    if packs.skills {
        registry.register(Arc::new(tools::LoadSkillTool));
    }
    // Like `web_search`, the browser pack needs BOTH halves: the flag says the
    // product asked for a browser, the handle is what a browser actually takes.
    // A handle-less browser tool could only ever report that it has no browser,
    // so it is not built — and because it is never built, `execute` carries no
    // "is there a browser" branch.
    if packs.browser
        && let Some(browser) = &capabilities.browser
    {
        registry.register(Arc::new(tools::BrowserTabTool::new(browser.clone())));
        registry.register(Arc::new(tools::BrowserActTool::new(browser.clone())));
        registry.register(Arc::new(tools::BrowserInspectTool::new(browser.clone())));
    }
    // Same two halves as the browser: the flag says the product asked for
    // native desktop control, the handle is the backend that can provide it.
    if packs.computer_use
        && let Some(computer) = &capabilities.computer_use
    {
        registry.register(Arc::new(
            tools::ComputerObserveTool::new(computer.clone()).with_vision(packs.media),
        ));
        registry.register(Arc::new(tools::ComputerActTool::new(computer.clone())));
        registry.register(Arc::new(tools::ComputerVerifyTool(computer.clone())));
        #[cfg(target_os = "macos")]
        registry.register(Arc::new(tools::ComputerRecordTool::new(computer)));
    }
    // Native actions need the compiled backend and the live application
    // probe. The probe is a call-time fact reported by `native_capabilities`,
    // so a missing account or a denied TCC grant does not hide the tools.
    if packs.native_actions
        && let Some(native) = &capabilities.native_actions
    {
        registry.register(Arc::new(tools::NativeCapabilitiesTool::new(native.clone())));
        registry.register(Arc::new(tools::NativeActionTool::new(native.clone())));
        registry.register(Arc::new(tools::NativeVerifyTool::new(native.clone())));
    }
    registry
}

/// Every pack on, over in-process capability handles. The entry point tests
/// use; production composes packs from what the host was asked for and can
/// actually do, and hands over the services it owns (see `leveler-app`).
///
/// One pack cannot be composed here: `web_search` takes a search provider, and
/// a constructor that needs nothing from a host has nowhere honest to get one.
/// It is therefore absent from this registry — see
/// [`model_surface`] with a provider-bearing [`Capabilities`] for the full surface.
pub fn default_registry() -> ToolRegistry {
    model_surface(
        CapabilityPacks::ALL,
        &Capabilities::in_process(Arc::new(leveler_core::environment().clone())),
    )
}

#[cfg(test)]
mod navigation_tool_contract {
    //! The tool table is what an eval measures navigation against, so the
    //! parts a benchmark depends on are pinned here: `read`'s range is
    //! optional, and its description states plainly what each form returns.
    //! C2.3B's behavioural wording was removed after A/B showed it cost more
    //! than it bought; what stays is capability, not advice.

    #[test]
    fn read_takes_an_optional_range_and_says_what_each_form_returns() {
        let registry = crate::default_registry();
        let read = registry
            .definitions()
            .into_iter()
            .find(|d| d.name == "read")
            .expect("read registered");

        let props = read.input_schema["properties"]
            .as_object()
            .expect("object schema");
        assert!(props.contains_key("path"));
        assert!(props.contains_key("start_line"));
        assert!(props.contains_key("end_line"));
        let required = read.input_schema["required"].as_array().expect("required");
        assert_eq!(
            required.len(),
            1,
            "only `path` may be required: {required:?}"
        );
        assert_eq!(required[0], "path");

        assert!(
            read.description
                .contains("omitting both returns the whole file"),
            "both read shapes must be discoverable from the tool alone: {}",
            read.description
        );
        // Descriptions state capability. Steering belongs in the prompt, where
        // it can be measured and reverted; C2.3B is the reason that matters.
        for advisory in [
            "first thing to reach for",
            "where to start reading",
            "token",
        ] {
            assert!(
                !read.description.to_lowercase().contains(advisory),
                "tool descriptions must not carry navigation advice: {advisory:?}"
            );
        }
    }

    /// The three localisation tools must stay distinguishable, or a navigation
    /// eval cannot tell "used the wrong tool" from "did not look".
    #[test]
    fn localisation_tools_stay_distinguishable() {
        let registry = crate::default_registry();
        let by_name: std::collections::HashMap<_, _> = registry
            .definitions()
            .into_iter()
            .map(|d| (d.name.clone(), d.description))
            .collect();
        assert!(by_name["find_symbol"].contains("DEFINED"));
        assert!(by_name["find_references"].contains("call sites"));
        assert!(by_name["read_symbol"].contains("symbol"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The model-visible surface, named. A normal turn does not receive
    /// "whatever the registry happens to contain": it receives the core
    /// primitives plus the packs this host can actually offer.
    #[test]
    fn the_core_surface_is_the_primitives_and_what_they_entail() {
        let names: Vec<String> = core_surface(&crate::tools::test_capabilities())
            .definitions()
            .into_iter()
            .map(|d| d.name)
            .collect();
        let mut expected = vec![
            // `read` is the one structured read tool; search/listing/Git are
            // ordinary commands.
            "read",
            // project-rule retrieval lens (section-level read of AGENTS.md et al.)
            "read_project_rules",
            // edit / write / delete / move
            "edit",
            "write",
            // credential custody: the model can place a captured value, never
            // read it; the host can also generate one and hand the person a
            // private file
            "secret_apply",
            "secret_generate",
            "secret_inspect",
            // bash, and the background lifecycle the command primitive creates
            "command",
            "get_task",
            "wait_task",
            "kill_task",
        ];
        expected.sort_unstable();
        let mut got: Vec<&str> = names.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, expected);
    }

    /// The model gets one command interface. The retired argv and shell tools
    /// have no definition, registry entry or dispatch path.
    #[test]
    fn the_model_surface_advertises_one_command_tool() {
        let names: Vec<String> = core_surface(&crate::tools::test_capabilities())
            .definitions()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert!(
            names.iter().any(|name| name == "command"),
            "the unified command tool must be advertised: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name == "run_command"),
            "the retired argv tool must not be advertised: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name == "shell_command"),
            "the retired shell tool must not be advertised: {names:?}"
        );
    }

    /// The model edits through exact string replacement. The patch grammar is
    /// retired: no definition, registry entry or dispatch path.
    #[test]
    fn the_model_surface_advertises_edit_not_apply_patch() {
        let names: Vec<String> = core_surface(&crate::tools::test_capabilities())
            .definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect();
        assert!(
            names.iter().any(|name| name == "edit"),
            "the replacement editor must be advertised: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name == "apply_patch"),
            "the patch grammar must not be advertised beside it: {names:?}"
        );
    }

    /// A retired tool has no registry entry and no dispatch path. An agent
    /// definition that names it is invalid; a model call that uses it is an
    /// unknown tool.
    #[tokio::test]
    async fn a_retired_tool_has_no_registry_entry_or_dispatch() {
        let registry = core_surface(&crate::tools::test_capabilities());
        for retired in [
            "run_command",
            "shell_command",
            "apply_patch",
            "delete_file",
            "move_file",
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(registry.get(retired).is_none(), "{retired} must be gone");
            assert!(
                registry
                    .named_subset(&[retired.to_string()])
                    .definitions()
                    .is_empty(),
                "{retired} must not come back through an explicit subset"
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "leveler-retired-dispatch-{}",
            crate::tools::test_ordinal()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = leveler_execution::Workspace::new(&dir).unwrap();
        let context = crate::tool::ToolContext::new(
            workspace,
            leveler_execution::PermissionProfile::Assisted,
        );
        let error = registry
            .execute(
                "run_command",
                serde_json::json!({"program": "echo", "args": ["gone"]}),
                context,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect_err("a retired tool is unknown");
        assert!(matches!(error, ToolError::NotFound(_)), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A pack is all-or-nothing and adds only its own tools.
    #[test]
    fn each_pack_adds_exactly_its_own_tools() {
        let capabilities = configured_test_capabilities();
        let core = core_surface(&capabilities).definitions().len();
        for (packs, added) in [
            (
                CapabilityPacks {
                    code_intelligence: true,
                    ..CapabilityPacks::NONE
                },
                5,
            ),
            (
                CapabilityPacks {
                    browser: true,
                    ..CapabilityPacks::NONE
                },
                3,
            ),
            (
                CapabilityPacks {
                    computer_use: true,
                    ..CapabilityPacks::NONE
                },
                3 + usize::from(cfg!(target_os = "macos")),
            ),
            (
                CapabilityPacks {
                    skills: true,
                    ..CapabilityPacks::NONE
                },
                1,
            ),
            (
                CapabilityPacks {
                    media: true,
                    ..CapabilityPacks::NONE
                },
                1,
            ),
        ] {
            assert_eq!(
                model_surface(packs, &capabilities).definitions().len(),
                core + added,
                "{packs:?}"
            );
        }
    }

    /// No optional packs composes exactly the initial primitives.
    #[test]
    fn no_packs_is_the_core_surface() {
        assert_eq!(
            model_surface(CapabilityPacks::NONE, &crate::tools::test_capabilities())
                .definitions()
                .len(),
            core_surface(&crate::tools::test_capabilities())
                .definitions()
                .len()
        );
    }

    /// Every pack on is the widest surface a host can offer. Composed over
    /// handles that carry a search key, because `default_registry` has none
    /// and a pack without its handle is not composed.
    #[test]
    fn every_pack_on_is_the_widest_surface() {
        let names: Vec<String> =
            model_surface(CapabilityPacks::ALL, &configured_test_capabilities())
                .definitions()
                .into_iter()
                .map(|d| d.name)
                .collect();
        for present in [
            "read",
            "write",
            "edit",
            "command",
            "find_symbol",
            "web_fetch",
            "web_search",
            "view_image",
            "load_skill",
            "browser_tab",
            "browser_act",
            "browser_inspect",
            "computer_observe",
            "computer_verify",
            "computer_act",
            "native_capabilities",
            "native_action",
            "native_verify",
        ] {
            assert!(names.iter().any(|n| n == present), "missing {present}");
        }
        // core 11 (read, rules, edit, write, the three custody tools, command
        // and its three lifecycle tools) + intel 5 + web 2 + media 1 +
        // skills 1 + browser 3 + computer use 3 + native actions 3 = 29.
        // The harness controls
        // (`update_plan` and the injected ones) are not in this count: they
        // are not a capability the host composes, so
        // `leveler_agent::register_harness_controls` adds them on top.
        // The broker trio (`secret_apply` / `secret_generate` /
        // `secret_inspect`) is core because custody must exist without any
        // optional pack.
        assert_eq!(names.len(), 29 + usize::from(cfg!(target_os = "macos")));
    }

    /// `MODEL_SURFACE_TOOLS` is what an agent definition's `tools:` field is
    /// validated against. It contains exactly the tools this build can
    /// construct; a retired name is not a legal definition.
    #[test]
    fn the_known_tool_list_covers_every_built_tool_and_no_retired_name() {
        let built: Vec<String> =
            model_surface(CapabilityPacks::ALL, &configured_test_capabilities())
                .definitions()
                .into_iter()
                .map(|d| d.name)
                .collect();
        let known: Vec<String> = MODEL_SURFACE_TOOLS.iter().map(|s| s.to_string()).collect();
        for name in &built {
            assert!(
                known.contains(name),
                "built tool `{name}` is missing from MODEL_SURFACE_TOOLS: {known:?}"
            );
        }
        for retired in [
            "run_command",
            "shell_command",
            "apply_patch",
            "delete_file",
            "move_file",
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(
                !known.iter().any(|name| name == retired),
                "a retired tool `{retired}` must not validate in an agent definition"
            );
            assert!(
                !built.iter().any(|name| name == retired),
                "`{retired}` must not be advertised"
            );
        }
    }

    /// In-process handles plus the two a configured host would have found: a
    /// search provider and a browser. Both are placeholders — every test that
    /// uses them asserts on composition, never on a request or a live browser.
    fn configured_test_capabilities() -> crate::capabilities::Capabilities {
        let search = crate::search::TavilySearchProvider::new(
            "tvly-test-value",
            None,
            10,
            std::time::Duration::from_secs(10),
        )
        .expect("a non-empty test key");
        crate::tools::test_capabilities()
            .with_search_provider(Some(std::sync::Arc::new(search)))
            .with_browser(std::sync::Arc::new(leveler_browser::Browser::new(
                leveler_core::environment().clone(),
                std::env::temp_dir().join("leveler-registry-test-profile"),
                None,
            )))
            .with_computer_use(std::sync::Arc::new(leveler_cua::ComputerUse::new()))
            .with_native_actions(std::sync::Arc::new(leveler_native::NativeActions::new()))
    }

    #[test]
    fn computer_observation_only_offers_screenshots_on_a_vision_route() {
        for media in [false, true] {
            let registry = model_surface(
                CapabilityPacks {
                    computer_use: true,
                    media,
                    ..CapabilityPacks::NONE
                },
                &configured_test_capabilities(),
            );
            let schema = registry.get("computer_observe").unwrap().input_schema();
            for (action, accepted) in [("tree", true), ("screenshot", media)] {
                let input = serde_json::json!({"action":action, "window":42});
                assert_eq!(
                    validate_schema("computer_observe", &schema, &input).is_ok(),
                    accepted,
                    "{action} on a route with vision={media}"
                );
            }
            assert!(registry.get("computer_act").is_some());
        }
    }

    #[test]
    fn computer_verification_is_bounded_read_only_and_available_after_actions() {
        use serde_json::json;
        let registry = model_surface(CapabilityPacks::ALL, &configured_test_capabilities());
        let verify = registry
            .get("computer_verify")
            .expect("desktop verification");
        assert!(
            registry
                .read_only_role_subset()
                .get("computer_verify")
                .is_some()
        );
        let schema = verify.input_schema();
        let act = registry.get("computer_act").unwrap().input_schema();
        for (check, valid) in [
            (json!({"expect":[{"window":{"exists":true}}]}), true),
            (
                json!({"expect":[{"element":{"selector":{"role":"AXButton"},"enabled":true}}],"timeout_ms":500}),
                true,
            ),
            (json!({"expect":[]}), false),
            (json!({"expect":[{"window":{}}]}), false),
            (
                json!({"expect":[{"element":{"selector":{},"exists":true}}]}),
                false,
            ),
            (
                json!({"expect":[{"element":{"selector":{"role":"AXButton"},"exists":false}}]}),
                false,
            ),
            (
                json!({"expect":[{"window":{"exists":true}}],"timeout_ms":0,"stable_samples":2}),
                false,
            ),
            (
                json!({"expect":[{"window":{"exists":true}}],"pid":12}),
                false,
            ),
        ] {
            let mut input = check.clone();
            input["window"] = json!(7);
            assert_eq!(
                validate_schema("computer_verify", &schema, &input).is_ok(),
                valid,
                "{input}"
            );
            let action = json!({"action":"click","reference":"e1","verify":check});
            assert_eq!(
                validate_schema("computer_act", &act, &action).is_ok(),
                valid,
                "{action}"
            );
        }
        assert!(validate_schema("computer_act",&act,&json!({"action":"open_app","app_id":"com.apple.Calculator","verify":{"expect":[{"window":{"exists":true}}]}})).is_err());
    }

    #[test]
    fn recording_has_one_target_a_limit_and_session_bound_controls() {
        let registry = model_surface(CapabilityPacks::ALL, &configured_test_capabilities());
        assert!(
            registry
                .read_only_role_subset()
                .get("computer_record")
                .is_none()
        );
        let tool = registry.get("computer_record");
        if !cfg!(target_os = "macos") {
            assert!(tool.is_none());
            return;
        }
        let tool = tool.expect("a macOS host can record");
        assert!(tool.exact_call_consent() && tool.mutates_files());
        assert!(!tool.replay_is_side_effect_free());
        let schema = tool.input_schema();
        let valid = |args| validate_schema("computer_record", &schema, &args).is_ok();
        use serde_json::json;
        let mut window =
            json!({"action":"start","window":7,"pid":81,"max_seconds":5,"path":"a.mp4"});
        assert!(valid(window.clone()));
        assert!(valid(
            json!({"action":"start","display":1,"max_seconds":60,"path":"b.mp4"})
        ));
        assert!(valid(json!({"action":"stop","recording_id":"a"})));
        assert!(!valid(json!({"action":"stop"})));
        for field in ["pid", "window", "path", "max_seconds"] {
            let mut missing = window.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(!valid(missing));
        }
        window["display"] = json!(1);
        assert!(!valid(window));
        for seconds in [0, 3601] {
            assert!(!valid(
                json!({"action":"start","display":1,"max_seconds":seconds,"path":"a.mp4"})
            ));
        }
    }

    /// The mirror of the test above: a pack without the handle it is built
    /// from composes nothing. Four packs work this way — search needs a key,
    /// the browser needs a browser, computer use needs the platform backend,
    /// native actions need the host implementation — and `default_registry`
    /// has none, so this is also what every test entry point sees.
    #[test]
    fn a_pack_without_its_handle_composes_nothing() {
        let configured = model_surface(CapabilityPacks::ALL, &configured_test_capabilities())
            .definitions()
            .len();
        let bare = model_surface(CapabilityPacks::ALL, &crate::tools::test_capabilities())
            .definitions()
            .len();
        assert_eq!(
            bare,
            configured - 10 - usize::from(cfg!(target_os = "macos")),
            "web_search, the three browser tools, the computer tools and \
             the three native tools moved"
        );
        let names: Vec<String> = default_registry()
            .definitions()
            .into_iter()
            .map(|d| d.name)
            .collect();
        for absent in [
            "web_search",
            "browser_tab",
            "browser_act",
            "browser_inspect",
            "computer_observe",
            "computer_verify",
            "computer_act",
            "native_action",
            "native_capabilities",
            "native_verify",
        ] {
            assert!(
                !names.iter().any(|n| n == absent),
                "a host without the handle must not carry {absent}"
            );
        }
    }

    /// Native actions reach the host application outside every sandbox this
    /// process can enforce: the mail client performs its own I/O. A read-only
    /// seat's authority is the object it was given, so neither the probe nor
    /// the Sent-mail check may remain on its surface.
    #[test]
    fn a_read_only_role_cannot_reach_native_host_actions() {
        let registry = model_surface(CapabilityPacks::ALL, &configured_test_capabilities());
        assert!(
            registry.get("native_verify").is_some(),
            "the fixture must expose the tool before the projection"
        );
        let projected = registry.read_only_role_subset();
        for name in ["native_capabilities", "native_verify", "native_action"] {
            assert!(
                projected.get(name).is_none(),
                "a read-only seat must not hold {name}"
            );
        }
        assert!(projected.get("read").is_some());
        assert!(projected.get("command").is_some());
    }

    /// Tools the model no longer chooses. Each left for its own reason, and
    /// none of them because a model looked weak (`docs/ARCHITECTURE.md` §1.1):
    /// two were deleted, four belong to the runtime or the user.
    #[test]
    fn the_model_surface_excludes_what_the_model_does_not_own() {
        let names: Vec<String> = default_registry()
            .definitions()
            .into_iter()
            .map(|d| d.name)
            .collect();
        for absent in [
            // Deleted: it could never work — nothing consumed its request and
            // the registry it claimed to grow is immutable mid-turn.
            "expand_tools",
            // Deleted: overlapped edit + write, and went unused through the
            // patch failures it was built to absorb.
            "replace",
            // The runtime already checkpoints before every write and owns
            // rollback and crash recovery.
            "create_checkpoint",
            // `update_plan` is a harness control registered by
            // `register_harness_controls`, not a model_surface tool. The
            // reviewer receives it as a child-local plan; absence here is the
            // registry's surface, not the review seat's.
            "update_plan",
            "restore_checkpoint",
            // System customization: the user makes skills, the model loads them.
            "create_skill",
        ] {
            assert!(
                !names.iter().any(|n| n == absent),
                "{absent} must not be on the model surface"
            );
        }
    }

    #[test]
    fn read_only_subset_is_an_explicit_allowlist_without_side_effect_tools() {
        let subset = default_registry().read_only_subset();
        // Pure lookups stay in.
        for name in [
            "read",
            // A `/btw` observer needs the task ids' retained output, and this
            // is the read-only path to it (the same registry the TUI reads).
            "get_task",
        ] {
            assert!(subset.get(name).is_some(), "{name} must be in the subset");
        }
        // Safe-labeled tools with side effects must NOT ride in on the label:
        // create_checkpoint resets the rollback baseline; wait_task consumes
        // a background task's one-time settlement report. Neither may a
        // mutating or process-controlling tool ride into an observer surface.
        for name in [
            "create_checkpoint",
            "wait_task",
            "kill_task",
            "run_command",
            "command",
            "write",
            "apply_patch",
            "update_plan",
        ] {
            assert!(
                subset.get(name).is_none(),
                "{name} must not be in the subset"
            );
        }
        // Belt and braces: everything included is still Safe-risk.
        for def in subset.definitions() {
            let tool = subset.get(&def.name).unwrap();
            assert_eq!(tool.risk(), RiskLevel::Safe, "{}", def.name);
        }
    }

    /// A read-only role holds the one read tool and the one command tool. The
    /// role ceiling (not the absence of the tool) makes `command` safe; write
    /// and background-lifecycle tools are not advertised at all.
    #[test]
    fn read_only_role_subset_is_read_and_command_without_writes() {
        let subset = default_registry().read_only_role_subset();
        for name in ["read", "read_project_rules", "command"] {
            assert!(subset.get(name).is_some(), "{name} must be present");
        }
        for name in [
            "write",
            "edit",
            "get_task",
            "wait_task",
            "kill_task",
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(subset.get(name).is_none(), "{name} must be absent");
        }
    }

    /// A web tool performs an external request, so it cannot use the pure-read
    /// declaration: that path skips the durable approval barrier. It declares
    /// the network class instead, which earns the same bounded overlap but
    /// keeps admission durable and is capped separately from local reads.
    #[test]
    fn web_tools_declare_the_network_parallel_class_only() {
        let registry = model_surface(CapabilityPacks::ALL, &configured_test_capabilities());
        for name in ["web_fetch", "web_search"] {
            let tool = registry
                .get(name)
                .unwrap_or_else(|| panic!("{name} registered"));
            assert_eq!(
                registry.parallel_class(name),
                crate::tool::ParallelClass::Network,
                "{name} must be a network-parallel call"
            );
            assert!(
                !tool.supports_parallel(),
                "{name} must not claim the pure read-only class"
            );
        }
        assert_eq!(
            registry.parallel_class("read"),
            crate::tool::ParallelClass::ReadOnly
        );
        assert_eq!(
            registry.parallel_class("command"),
            crate::tool::ParallelClass::Serial
        );
        assert_eq!(
            registry.parallel_class("not_registered"),
            crate::tool::ParallelClass::Serial
        );
    }

    /// Crash recovery must never re-send a web request on its own. A web call
    /// is neither replay-safe (the request leaves the process) nor skippable
    /// without acknowledgement (the external effect may already have happened).
    #[test]
    fn web_tools_are_never_replayed_or_silently_skipped_after_a_crash() {
        let registry = model_surface(CapabilityPacks::ALL, &configured_test_capabilities());
        for name in ["web_fetch", "web_search"] {
            assert!(
                !registry.replay_is_side_effect_free(name),
                "{name} must not be auto-replayed"
            );
            assert!(
                !registry.recovery_is_skippable(name),
                "{name} needs explicit acknowledgement after a crash"
            );
        }
    }

    #[test]
    fn cap_output_leaves_small_content_untouched() {
        assert_eq!(cap_output("hello"), "hello");
    }

    /// HCH: the model-facing elision marker must charge tool bytes at the
    /// SAME rate as the fold accountant (2/5 tokens per byte), so a re-read
    /// never looks ~60% cheaper than the context accountant will charge.
    #[test]
    fn elision_marker_token_figure_matches_the_fold_accountant() {
        assert_eq!(approx_tokens(1000), 400, "2/5 per byte, not 1/4");
        let big = "y".repeat(100 * 1024);
        let capped = cap_output_with(&big, 10 * 1024);
        let marker_tokens: usize = capped
            .split("(~")
            .nth(1)
            .and_then(|rest| rest.split(" tokens").next())
            .and_then(|n| n.parse().ok())
            .expect("marker carries a token figure");
        let elided_bytes: usize = capped
            .split("… [")
            .nth(1)
            .and_then(|rest| rest.split(" bytes").next())
            .and_then(|n| n.parse().ok())
            .expect("marker carries a byte figure");
        assert_eq!(marker_tokens, (elided_bytes * 2).div_ceil(5));
    }

    #[test]
    fn cap_output_truncates_and_keeps_head_and_tail() {
        let big = format!("HEAD{}TAIL", "x".repeat(MAX_TOOL_OUTPUT));
        let out = cap_output(&big);
        assert!(out.len() < big.len(), "should shrink");
        assert!(out.starts_with("HEAD"), "keeps the head");
        assert!(out.trim_end().ends_with("TAIL"), "keeps the tail");
        assert!(out.contains("elided"), "marks the elision");
    }

    #[test]
    fn cap_output_slices_on_utf8_boundaries() {
        // A multibyte-char payload past the limit must not panic mid-codepoint.
        let big = "\u{4e2d}".repeat(MAX_TOOL_OUTPUT); // each char is 3 bytes
        let out = cap_output(&big);
        assert!(out.len() < big.len());
        assert!(out.contains("elided"));
    }

    #[test]
    fn cap_output_never_exceeds_even_a_tiny_budget() {
        let input = "头部".repeat(100);
        for budget in 0..128 {
            let out = cap_output_with(&input, budget);
            assert!(
                out.len() <= budget,
                "budget={budget}, output={} bytes: {out:?}",
                out.len()
            );
        }
    }

    #[tokio::test]
    async fn per_context_budget_caps_tool_output() {
        // A model-specific budget on the context must shrink what a tool
        // returns. It used to be the central cap that did the shrinking, and
        // this asserted its "elided" marker. `read` now pages at the same
        // budget itself, so the cap has nothing left to chop and the marker is
        // the tool's own — which is the point of that change: the central
        // cap's marker carried a `start_line` past the middle it had just
        // removed, so the model paged over lines it never saw.
        //
        // The obligation is unchanged and still asserted: the budget binds,
        // and the truncation says so. This fixture is one 16 KB line, so it
        // takes the within-a-line branch, which deliberately points at grep
        // rather than at a next line that does not exist — the paging pointer
        // itself is covered where it applies, in `read`'s own tests.
        let dir = std::env::temp_dir().join(format!("leveler-reg-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big.txt"), "x".repeat(16 * 1024)).unwrap();
        let reg = default_registry();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let mut ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        ctx.policy.tool_output_budget = 4 * 1024;
        let out = reg
            .execute(
                "read",
                serde_json::json!({"path": "big.txt"}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.content.len() < 5 * 1024,
            "output must respect the per-context budget, got {} bytes",
            out.content.len()
        );
        assert!(
            out.content.contains("truncated"),
            "a truncated result must say so: {}",
            &out.content[out.content.len().saturating_sub(200)..]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn rejects_unknown_tool() {
        let reg = default_registry();
        let ws = leveler_execution::Workspace::new(std::env::temp_dir()).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let err = reg
            .execute("nope", serde_json::json!({}), ctx, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::NotFound(_)));
    }

    /// The model-visible shape a real session produced (2026-11-01 dogfood):
    /// `shell_command` was called with `command` instead of `cmd`, and the reply
    /// was `"cmd" is a required property (at )`. The blank location reads as a
    /// truncated message — the model spent a turn guessing what the parenthesis
    /// meant. A root-level violation has no JSON pointer, so it must not print one.
    #[test]
    fn a_root_schema_error_does_not_render_a_blank_location() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"cmd": {"type": "string"}},
            "required": ["cmd"]
        });
        let err = validate_schema(
            "shell_command",
            &schema,
            &serde_json::json!({"command": "ls -l"}),
        )
        .unwrap_err();
        let ToolError::InvalidArguments { message, .. } = err else {
            panic!("expected InvalidArguments, got {err:?}");
        };
        assert!(
            message.contains("cmd"),
            "the missing parameter must still be named: {message}"
        );
        assert!(
            !message.contains("(at )"),
            "a root violation must not render an empty location: {message}"
        );
    }

    /// The same formatter still has to point at a nested field: dropping the
    /// location entirely would make a deep violation harder to fix than before.
    #[test]
    fn a_nested_schema_error_still_names_its_path() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "args": {"type": "array", "items": {"type": "string"}}
            }
        });
        let err = validate_schema(
            "run_command",
            &schema,
            &serde_json::json!({"args": ["ok", 7]}),
        )
        .unwrap_err();
        let ToolError::InvalidArguments { message, .. } = err else {
            panic!("expected InvalidArguments, got {err:?}");
        };
        assert!(
            message.contains("/args/1"),
            "the offending element must be addressed: {message}"
        );
    }

    fn one_of_action_schema() -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {"type": "string"},
                "title": {"type": "string"},
                "task_id": {"type": "string"},
                "state": {"type": ["string", "null"]}
            },
            "required": ["action"],
            "additionalProperties": false,
            "oneOf": [
                {"properties": {"action": {"const": "create"}, "task_id": false,
                                "state": {"type": "null"}},
                 "required": ["title"]},
                {"properties": {"action": {"const": "start"},
                                "state": {"type": "null"}},
                 "required": ["task_id"]}
            ]
        })
    }

    fn schema_error_message(
        tool: &str,
        schema: &serde_json::Value,
        instance: &serde_json::Value,
    ) -> String {
        let err = validate_schema(tool, schema, instance).unwrap_err();
        let ToolError::InvalidArguments { message, .. } = err else {
            panic!("expected InvalidArguments, got {err:?}");
        };
        message
    }

    /// A `oneOf` failure must name the discriminant-selected branch's concrete
    /// constraint, not only "not valid under any of the schemas". A model that
    /// sends a forbidden field (or a non-null value for a null-only field)
    /// should be able to fix the call in one round.
    #[test]
    fn a_one_of_failure_names_the_matching_action_constraint() {
        let schema = one_of_action_schema();
        let message = schema_error_message(
            "task_manage",
            &schema,
            &serde_json::json!({"action": "create", "title": "T", "state": "working"}),
        );
        assert!(
            message.contains("/state"),
            "the failing field must be named: {message}"
        );
        assert!(
            !message.contains("oneOf"),
            "the generic oneOf message is not actionable: {message}"
        );
        let message = schema_error_message(
            "task_manage",
            &schema,
            &serde_json::json!({"action": "create", "title": "T", "task_id": "t"}),
        );
        assert!(
            message.contains("value is not allowed (at /task_id)"),
            "a cross-action field must say it is not allowed: {message}"
        );
        // An explicit null for the action's forbidden optional field matches
        // the branch, so only a wrong non-null value is refused.
        assert!(
            validate_schema(
                "task_manage",
                &schema,
                &serde_json::json!({"action": "create", "title": "T", "state": null})
            )
            .is_ok()
        );
    }

    /// Nested oneOf branches must keep the full instance path so a model can
    /// locate `/acceptance/0/check/...`, not just `/state`.
    #[test]
    fn a_nested_one_of_failure_keeps_the_full_instance_path() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"items": {"type": "array", "items": one_of_action_schema()}}
        });
        let message = schema_error_message(
            "task_manage",
            &schema,
            &serde_json::json!({"items": [{"action": "create", "title": "T", "state": "working"}]}),
        );
        assert!(
            message.contains("/items/0/state"),
            "the nested path must be preserved: {message}"
        );
    }

    /// Without a discriminator (for example `update_goal.verification.citations`,
    /// whose branches only declare `required`), report each branch's
    /// requirement so the model learns which one is missing.
    #[test]
    fn a_one_of_without_a_discriminator_lists_branch_requirements() {
        let schema = serde_json::json!({
            "oneOf": [
                {"type": "object", "required": ["call_id"],
                 "properties": {"call_id": {"type": "string"}},
                 "additionalProperties": false},
                {"type": "object", "required": ["command"],
                 "properties": {"command": {"type": "string"}},
                 "additionalProperties": false}
            ]
        });
        let message = schema_error_message("update_goal", &schema, &serde_json::json!({}));
        assert!(
            message.contains("call_id") && message.contains("command"),
            "both branch requirements must be reported: {message}"
        );
        assert!(
            !message.contains("oneOf"),
            "the generic oneOf message is not actionable: {message}"
        );
    }

    /// An `anyOf` failure (for example `declare_scope` needing requirements or
    /// operations) gets the same expansion.
    #[test]
    fn an_any_of_failure_lists_its_required_branches() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "requirements": {"type": "array"},
                "operations": {"type": "array"}
            },
            "anyOf": [{"required": ["requirements"]}, {"required": ["operations"]}]
        });
        let message = schema_error_message("declare_scope", &schema, &serde_json::json!({}));
        assert!(
            message.contains("requirements") && message.contains("operations"),
            "both anyOf branches must be reported: {message}"
        );
        assert!(
            !message.contains("anyOf"),
            "the generic anyOf message is not actionable: {message}"
        );
    }

    #[tokio::test]
    async fn validates_schema_errors() {
        let reg = default_registry();
        let dir =
            std::env::temp_dir().join(format!("leveler-schema-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        // `command` must be a string; a number fails schema validation.
        let out = reg
            .execute(
                "command",
                serde_json::json!({"command": 5}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect("a friendly tool error, not an infrastructure failure");
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("command"), "{out:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A call that still carries the retired argv shape is refused with the
    /// one command contract, through the full registry path the model takes.
    #[tokio::test]
    async fn a_retired_command_shape_gets_targeted_guidance_through_the_registry() {
        let reg = default_registry();
        let dir =
            std::env::temp_dir().join(format!("leveler-argsonly-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let out = reg
            .execute(
                "command",
                serde_json::json!({"program": "go", "args": ["test", "./..."]}),
                ctx,
                CancellationToken::new(),
            )
            .await
            .expect("a friendly tool error, not a raw schema rejection");
        assert!(out.is_error, "{}", out.content);
        assert!(
            out.content.contains("`command`") && out.content.contains("nothing was executed"),
            "the repair names the one field: {}",
            out.content
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A retired tool name is unknown at dispatch. No compatibility door turns
    /// it into the replacement call.
    #[tokio::test]
    async fn a_retired_tool_name_is_unknown_at_dispatch() {
        let reg = default_registry();
        let dir =
            std::env::temp_dir().join(format!("leveler-retired-{}", crate::tools::test_ordinal()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let ctx = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        for retired in ["apply_patch", "run_command", "shell_command"] {
            let error = reg
                .execute(
                    retired,
                    serde_json::json!({"patch": "", "program": "echo", "cmd": "echo"}),
                    ctx.clone(),
                    CancellationToken::new(),
                )
                .await
                .expect_err("retired tools are not dispatchable");
            assert!(
                matches!(error, ToolError::NotFound(_)),
                "{retired}: {error}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn get_returns_registered_tool() {
        let reg = default_registry();
        assert!(reg.get("read").is_some());
        assert!(reg.get("does_not_exist").is_none());
    }

    #[test]
    fn register_replaces_existing_tool() {
        let mut reg = ToolRegistry::new();
        let tool = Arc::new(crate::tools::ReadTool);
        reg.register(tool.clone());
        assert!(reg.get("read").is_some());
        reg.register(tool);
        assert_eq!(reg.definitions().len(), 1);
    }

    /// The agent loop classifies calls through these two predicates instead of
    /// matching tool names, so this registry is the single source of truth for
    /// "does this call edit files / run a command". A built-in that silently
    /// stops declaring its class would quietly drop out of the file and command
    /// budgets, so pin both directions.
    #[test]
    fn builtin_tools_declare_their_effect_class() {
        let reg = default_registry();
        for name in ["edit", "write"] {
            assert!(reg.mutates_files(name), "{name} must declare mutates_files");
            assert!(!reg.runs_command(name), "{name} does not run a command");
        }
        assert!(
            reg.runs_command("command"),
            "command must declare runs_command"
        );
        assert!(
            !reg.mutates_files("command"),
            "command does not edit files itself"
        );
        for name in ["read", "find_symbol", "update_plan"] {
            assert!(!reg.mutates_files(name), "{name} must not claim mutation");
            assert!(!reg.runs_command(name), "{name} must not claim command");
        }
        // An unroutable name is refused before it can do anything.
        assert!(!reg.mutates_files("no_such_tool"));
        assert!(!reg.runs_command("no_such_tool"));
    }
}

#[cfg(test)]
mod dynamic_metadata_tests {
    use super::*;
    /// A tool whose name/description exist only at runtime — the MCP /
    /// extension shape. Its metadata must be ownable without leaking.
    struct DynamicTool {
        name: String,
        description: String,
    }

    #[async_trait::async_trait]
    impl Tool for DynamicTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            &self.description
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}})
        }
        fn risk(&self) -> RiskLevel {
            RiskLevel::Safe
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::ok("dynamic-ok"))
        }
    }

    fn dynamic(name: &str) -> Arc<dyn Tool> {
        Arc::new(DynamicTool {
            name: name.to_string(),
            description: format!("runtime-discovered tool {name}"),
        })
    }

    #[test]
    fn definitions_are_generated_once_and_register_invalidates_the_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingTool {
            name: String,
            calls: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl Tool for CountingTool {
            fn name(&self) -> &str {
                &self.name
            }
            fn description(&self) -> &str {
                "counts schema generation"
            }
            fn input_schema(&self) -> serde_json::Value {
                self.calls.fetch_add(1, Ordering::SeqCst);
                serde_json::json!({"type": "object", "properties": {}})
            }
            fn risk(&self) -> RiskLevel {
                RiskLevel::Safe
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _context: ToolContext,
                _cancellation: CancellationToken,
            ) -> Result<ToolOutput, ToolError> {
                Ok(ToolOutput::ok("counting-ok"))
            }
        }

        let calls = Arc::new(AtomicUsize::new(1));
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(CountingTool {
            name: "one".to_string(),
            calls: calls.clone(),
        }));
        registry.register(Arc::new(CountingTool {
            name: "two".to_string(),
            calls: calls.clone(),
        }));
        // Two tools, one generation: one schema build each, then a cache hit.
        let _ = registry.definitions();
        let _ = registry.definitions();
        let after_first_generation = calls.load(Ordering::SeqCst) - 1;
        assert_eq!(after_first_generation, 2);
        // A later registration is a new generation; all definitions rebuild.
        registry.register(Arc::new(CountingTool {
            name: "three".to_string(),
            calls: calls.clone(),
        }));
        let _ = registry.definitions();
        let after_second_generation = calls.load(Ordering::SeqCst) - 1;
        assert_eq!(after_second_generation, 5);
    }

    #[test]
    fn runtime_created_tool_registers_looks_up_and_defines() {
        let mut registry = ToolRegistry::new();
        registry.register(dynamic("mcp__demo__inspect"));
        assert!(registry.get("mcp__demo__inspect").is_some());
        let defs = registry.definitions();
        let def = defs
            .iter()
            .find(|d| d.name == "mcp__demo__inspect")
            .expect("definition generated");
        assert!(def.description.contains("runtime-discovered"));
    }

    #[test]
    fn dropped_and_recreated_dynamic_tools_do_not_accumulate() {
        // Reconnect shape: registries built repeatedly with fresh metadata
        // must not require the strings to live forever.
        for round in 0..3 {
            let mut registry = ToolRegistry::new();
            registry.register(dynamic(&format!("mcp__srv__tool{round}")));
            assert!(registry.get(&format!("mcp__srv__tool{round}")).is_some());
        }
    }

    #[tokio::test]
    async fn dynamic_tool_executes_through_the_registry() {
        let mut registry = ToolRegistry::new();
        registry.register(dynamic("mcp__demo__run"));
        let dir = std::env::temp_dir().join(format!("leveler-dyn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = leveler_execution::Workspace::new(&dir).unwrap();
        let context = ToolContext::new(ws, leveler_execution::PermissionProfile::Assisted);
        let out = registry
            .execute(
                "mcp__demo__run",
                serde_json::json!({}),
                context,
                CancellationToken::new(),
            )
            .await
            .expect("dynamic tool executes");
        assert!(out.content.contains("dynamic-ok"));
    }
}

#[cfg(test)]
mod schema_budget {
    /// The advertised tool schema is a FIXED cost on every model request of a
    /// session — it sits in the cached prefix, so it is cheap per request, but
    /// it is paid uncached once per session and it is pure prefix growth.
    /// Measured 2026-09-09: core 13.1 KB / 12 tools, full 28.8 KB / 43 tools.
    /// The Secret Broker adds two core tools (2026-11-25): the schema is the
    /// model's only instruction for using a captured value without seeing it,
    /// so its bytes are bought deliberately, not leaked.
    ///
    /// These bounds are a tripwire, not a target: a tool whose schema doubles
    /// the surface should be a decision, not a surprise.
    #[test]
    fn the_advertised_tool_surface_stays_within_its_measured_budget() {
        let bytes = |reg: &super::ToolRegistry| {
            reg.definitions()
                .iter()
                .map(|d| serde_json::to_string(d).expect("schema serializes").len())
                .sum::<usize>()
        };
        let core = super::core_surface(&crate::tools::test_capabilities());
        let full = super::default_registry();
        let (core_bytes, full_bytes) = (bytes(&core), bytes(&full));
        assert!(
            core_bytes < 25_000,
            "core tool schema grew to {core_bytes} bytes over {} tools",
            core.definitions().len()
        );
        assert!(
            full_bytes < 45_000,
            "full tool schema grew to {full_bytes} bytes over {} tools",
            full.definitions().len()
        );
        assert!(
            core_bytes < full_bytes,
            "core must stay a subset of full: {core_bytes} vs {full_bytes}"
        );
    }
}

#[cfg(test)]
mod result_offload {
    //! A result larger than the per-call budget must remain retrievable.
    //!
    //! T8 showed the cost of the old contract: `grep` returned 48 KiB, the
    //! central cap kept a head and a tail, and the model never learned where
    //! the rest went. The registry now saves the full content first and keeps
    //! its reference as the result's first line, so every subsequent head/tail
    //! cap is a preview of something the model can still read.

    use std::sync::Arc;

    use async_trait::async_trait;
    use tokio_util::sync::CancellationToken;

    use leveler_execution::{ArtifactStore, PermissionProfile, RiskLevel, Workspace};
    use leveler_model::tool_output::TOOL_OUTPUT_SAVED_PREFIX;

    use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

    struct Firehose {
        payload: String,
    }

    #[async_trait]
    impl Tool for Firehose {
        fn name(&self) -> &str {
            "firehose"
        }

        fn description(&self) -> &str {
            "test-only result firehose"
        }

        fn requires_workspace(&self) -> bool {
            false
        }

        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}})
        }

        fn risk(&self) -> RiskLevel {
            RiskLevel::Safe
        }

        async fn execute(
            &self,
            _input: serde_json::Value,
            _context: ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::ok(self.payload.clone()))
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("leveler-offload-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn registry(payload: &str, store: Option<Arc<ArtifactStore>>) -> super::ToolRegistry {
        let mut capabilities = crate::tools::test_capabilities();
        if let Some(store) = store {
            capabilities = capabilities.with_artifact_store(store);
        }
        let mut registry = super::model_surface(super::CapabilityPacks::NONE, &capabilities);
        registry.register(Arc::new(Firehose {
            payload: payload.to_string(),
        }));
        registry
    }

    fn context(dir: &std::path::Path, budget: usize) -> ToolContext {
        let mut context =
            ToolContext::new(Workspace::new(dir).unwrap(), PermissionProfile::Assisted);
        context.policy.tool_output_budget = budget;
        context
    }

    fn payload() -> String {
        format!(
            "HEAD-LINE\n{}\nMIDDLE_NEEDLE\n{}\nTAIL-LINE",
            "x".repeat(100_000),
            "y".repeat(100_000)
        )
    }

    #[tokio::test]
    async fn an_oversized_result_is_saved_and_its_reference_survives_the_cap() {
        let dir = temp_dir("saved");
        let store = Arc::new(ArtifactStore::new(dir.join("artifacts")));
        let full = payload();
        let registry = registry(&full, Some(store));

        let out = registry
            .execute(
                "firehose",
                serde_json::json!({}),
                context(&dir, 8 * 1024),
                CancellationToken::new(),
            )
            .await
            .expect("the tool runs");

        assert!(
            out.content.len() <= 8 * 1024,
            "the central cap still bounds the result: {} bytes",
            out.content.len()
        );
        assert!(
            out.content.starts_with(TOOL_OUTPUT_SAVED_PREFIX),
            "the saved reference must be the first line, ahead of every preview: {}",
            &out.content[..out.content.len().min(300)]
        );
        let reference = out.content.lines().next().unwrap();
        let path = reference
            .strip_prefix(TOOL_OUTPUT_SAVED_PREFIX)
            .unwrap()
            .trim()
            .split(" | sha256:")
            .next()
            .expect("the reference names a path");
        let stored = std::fs::read_to_string(path).expect("the full result is on disk");
        assert!(
            stored.contains("MIDDLE_NEEDLE"),
            "the saved content is the WHOLE result, not the preview"
        );
        assert_eq!(stored.len(), full.len());
        assert!(
            out.content.contains("HEAD-LINE") && out.content.contains("TAIL-LINE"),
            "both ends of the preview survive"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn without_a_store_the_truncation_is_explicit() {
        let dir = temp_dir("no-store");
        let registry = registry(&payload(), None);

        let out = registry
            .execute(
                "firehose",
                serde_json::json!({}),
                context(&dir, 4 * 1024),
                CancellationToken::new(),
            )
            .await
            .expect("the tool runs");

        assert!(out.content.len() <= 4 * 1024);
        assert!(
            out.content
                .contains(leveler_model::tool_output::TOOL_OUTPUT_ELIDED_MARKER),
            "without a store the loss must be stated: {}",
            &out.content[..out.content.len().min(300)]
        );
        assert!(
            !dir.join("artifacts").exists(),
            "no store means nothing was saved"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
