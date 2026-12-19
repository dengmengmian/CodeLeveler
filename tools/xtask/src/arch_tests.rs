//! Negative and positive fixtures for the architecture boundary gate.
//!
//! Each fixture builds a tiny real Cargo workspace, runs `cargo metadata
//! --offline` on it, and evaluates the gate against a test config. This proves
//! the gate fails on real Cargo-resolved direct/transitive/feature edges rather
//! than on text patterns.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::arch::{Evaluation, evaluate};
use crate::exec::SystemHost;
use crate::json::Json;

static SEQ: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "arch-gate-fixture-{}-{}-{}",
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn package(&self, name: &str, deps: &[(&str, &str)], extra: &str) -> &Self {
        let dir = self.path.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            format!("pub fn {name}_probe() {{}}\n"),
        )
        .unwrap();
        let mut manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n"
        );
        for (dep, tail) in deps {
            if tail.trim().is_empty() {
                manifest.push_str(&format!("{dep} = {{ path = \"../{dep}\" }}\n"));
            } else {
                manifest.push_str(&format!("{dep} = {{ path = \"../{dep}\", {tail} }}\n"));
            }
        }
        manifest.push_str(extra);
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        self
    }

    fn write(&self, relative: &str, contents: &str) -> &Self {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
        self
    }

    fn workspace(&self, members: &[&str]) -> &Self {
        let mut manifest = String::from("[workspace]\nresolver = \"3\"\nmembers = [");
        for member in members {
            manifest.push_str(&format!("\"{member}\","));
        }
        manifest.push_str("]\n\n[workspace.package]\nversion = \"0.1.0\"\n");
        std::fs::write(self.path.join("Cargo.toml"), manifest).unwrap();
        self
    }

    fn metadata(&self) -> String {
        let output = std::process::Command::new("cargo")
            .args([
                "metadata",
                "--format-version",
                "1",
                "--offline",
                "--manifest-path",
            ])
            .arg(self.path.join("Cargo.toml"))
            .current_dir(&self.path)
            .env("CARGO_TARGET_DIR", self.path.join("target"))
            .output()
            .expect("cargo metadata runs");
        assert!(
            output.status.success(),
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn evaluate(&self, config: &str) -> Evaluation {
        let metadata = self.metadata();
        let mut config = Json::parse(config).unwrap();
        if config.get("package_paths").is_none() {
            let members = Json::parse(&metadata).unwrap();
            let ids = members.get("workspace_members").unwrap().as_arr().unwrap();
            let root = self.path.canonicalize().unwrap();
            let paths = members
                .get("packages")
                .unwrap()
                .as_arr()
                .unwrap()
                .iter()
                .filter(|pkg| ids.contains(pkg.get("id").unwrap()))
                .map(|pkg| {
                    let name = pkg.get("name").unwrap().as_str().unwrap();
                    let path = pkg.get("manifest_path").unwrap().as_str().unwrap();
                    let dir = Path::new(path).canonicalize().unwrap();
                    let relative = dir.parent().unwrap().strip_prefix(&root).unwrap();
                    (
                        name.to_string(),
                        Json::str(relative.to_str().unwrap().replace('\\', "/")),
                    )
                })
                .collect();
            let Json::Obj(ref mut fields) = config else {
                panic!("object fixture");
            };
            fields.push(("package_paths".into(), Json::Obj(paths)));
        }
        let host = SystemHost { echo: false };
        evaluate(&host, &self.path, &metadata, &config.to_pretty())
            .expect("valid fixture config/metadata")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn config(extra: &str) -> String {
    format!(
        r#"{{
  "schema": 1,
  "package_allowlists": [
    {{ "package": "leveler-agent-core", "allowed_internal": ["leveler-model", "leveler-core"] }},
    {{ "package": "leveler-model", "allowed_internal": ["leveler-core"] }},
    {{ "package": "leveler-provider", "allowed_internal": ["leveler-core", "leveler-model", "leveler-protocol"] }}
  ],
  "forbidden_reach": [],
  "forbidden_files": [],
  "forbidden_symbols": [],
  "external_assets": {{ "packages": ["leveler-provider"] }},
  "ratchet": [],
  "closed_exceptions": []
  {extra}
}}"#
    )
}

fn base_workspace(fixture: &Fixture) {
    fixture
        .package("leveler-core", &[], "")
        .package("leveler-model", &[("leveler-core", "")], "")
        .package(
            "leveler-protocol",
            &[("leveler-core", ""), ("leveler-model", "")],
            "",
        )
        .package("leveler-agent-core", &[("leveler-model", "")], "")
        .package(
            "leveler-provider",
            &[
                ("leveler-core", ""),
                ("leveler-model", ""),
                ("leveler-protocol", ""),
            ],
            "",
        )
        .package("leveler-agent", &[], "")
        .package("leveler-lifecycle", &[], "")
        .workspace(&[
            "leveler-core",
            "leveler-model",
            "leveler-protocol",
            "leveler-agent-core",
            "leveler-provider",
            "leveler-agent",
            "leveler-lifecycle",
        ]);
}

fn issue_details(evaluation: &Evaluation) -> String {
    evaluation
        .issues
        .iter()
        .map(|issue| format!("{} {}", issue.code, issue.detail))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn legal_dependency_closure_passes() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    let evaluation = fixture.evaluate(&config(""));
    assert!(
        evaluation.issues.is_empty(),
        "legal closure must pass: {}",
        issue_details(&evaluation)
    );
}

#[test]
fn direct_reverse_dependency_fails_with_chain() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    // leveler-agent-core now depends directly on the Coding domain harness.
    fixture.package("leveler-agent-core", &[("leveler-agent", "")], "");
    let evaluation = fixture.evaluate(&config(""));
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("leveler-agent-core") && detail.contains("leveler-agent"),
        "direct reverse dependency must fail with full chain:\n{detail}"
    );
}

#[test]
fn transitive_dependency_fails_with_full_chain() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    // The allowed intermediate to agent-core is leveler-model. Give
    // leveler-model a dependency on the Coding harness: agent-core reaches it
    // transitively even though its own manifest is clean.
    fixture.package(
        "leveler-model",
        &[("leveler-core", ""), ("leveler-agent", "")],
        "",
    );
    let mut cfg = config("");
    // Drop the model allowlist rule so only agent-core's closure is checked;
    // otherwise the model's own direct rule also reports (which is fine, but
    // this test pins the transitive chain from agent-core).
    cfg = cfg.replace(
        r#"{ "package": "leveler-model", "allowed_internal": ["leveler-core"] },"#,
        "",
    );
    let evaluation = fixture.evaluate(&cfg);
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("leveler-agent-core -> leveler-model -> leveler-agent"),
        "transitive leak must report its full dependency chain:\n{detail}"
    );
}

#[test]
fn feature_declared_domain_dependency_fails_even_when_optional() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.package(
        "leveler-provider",
        &[
            ("leveler-core", ""),
            ("leveler-model", ""),
            ("leveler-protocol", ""),
            ("leveler-agent", "optional = true"),
        ],
        "\n[features]\ndomain = [\"dep:leveler-agent\"]\n",
    );
    let evaluation = fixture.evaluate(&config(""));
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("feature `domain`") && detail.contains("leveler-agent"),
        "feature-declared domain dependency must fail:\n{detail}"
    );
}

#[test]
fn forbidden_module_symbol_and_external_asset_fail() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.write(
        "leveler-lifecycle/src/workflow.rs",
        "pub enum AgentState { Ready }\n",
    );
    fixture.write(
        "leveler-lifecycle/src/lib.rs",
        "pub mod workflow;\npub enum AgentState { Ready }\n",
    );
    fixture.write(
        "leveler-provider/src/lib.rs",
        "pub const X: &str = include_str!(\"../../configs/models/x.yaml\");\n",
    );
    let cfg = r#"{
  "schema": 1,
  "package_allowlists": [
    { "package": "leveler-agent-core", "allowed_internal": ["leveler-model", "leveler-core"] },
    { "package": "leveler-model", "allowed_internal": ["leveler-core"] },
    { "package": "leveler-provider", "allowed_internal": ["leveler-core", "leveler-model", "leveler-protocol"] },
    { "package": "leveler-lifecycle", "allowed_internal": [] }
  ],
  "forbidden_reach": [],
  "forbidden_files": [ { "package": "leveler-lifecycle", "files": ["src/workflow.rs"] } ],
  "forbidden_symbols": [ { "package": "leveler-lifecycle", "symbols": ["AgentState"] } ],
  "external_assets": { "packages": ["leveler-provider", "leveler-lifecycle"] },
  "ratchet": [],
  "closed_exceptions": []
}"#;
    let evaluation = fixture.evaluate(cfg);
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("forbidden module `src/workflow.rs`"),
        "{detail}"
    );
    assert!(
        detail.contains("forbidden public symbol `AgentState`") && detail.contains("src/lib.rs"),
        "{detail}"
    );
    assert!(
        detail.contains("compile-time asset `../../configs/models/x.yaml`")
            || detail.contains("configs/models/x.yaml"),
        "{detail}"
    );
}

fn archived_ratchet_config(active: &str, closed: &str) -> String {
    format!(
        r#"{{
  "schema": 1,
  "package_allowlists": [
    {{ "package": "leveler-agent-core", "allowed_internal": ["leveler-model", "leveler-core"] }},
    {{ "package": "leveler-model", "allowed_internal": ["leveler-core"] }},
    {{ "package": "leveler-provider", "allowed_internal": ["leveler-core", "leveler-model", "leveler-protocol"] }}
  ],
  "forbidden_reach": [],
  "forbidden_files": [],
  "forbidden_symbols": [],
  "external_assets": {{ "packages": ["leveler-provider"] }},
  "ratchet": [{active}],
  "closed_exceptions": [{closed}]
}}"#
    )
}

#[test]
fn exact_ratchet_accepts_known_violation_and_stale_entries_fail() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.package(
        "leveler-agent-core",
        &[("leveler-model", ""), ("leveler-agent", "")],
        "",
    );
    let dep = r#"{ "id": "R1-C01", "kind": "dependency", "package": "leveler-agent-core", "target": "leveler-agent", "chain": ["leveler-agent-core", "leveler-agent"], "r1_id": "C-01", "reason": "fixture", "close_phase": "P4" }"#;
    let evaluation = fixture.evaluate(&archived_ratchet_config(dep, ""));
    assert!(
        evaluation.issues.is_empty(),
        "recorded exact ratchet must accept the known edge: {}",
        issue_details(&evaluation)
    );
    assert_eq!(evaluation.observed_ratcheted, 1);

    // Resolve the violation but keep the ratchet entry: stale entries fail so
    // the allowlist cannot accumulate obsolete permissions.
    fixture.package("leveler-agent-core", &[("leveler-model", "")], "");
    let evaluation = fixture.evaluate(&archived_ratchet_config(dep, ""));
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("ARCH_STALE_RATCHET") || detail.contains("matches no current violation"),
        "stale ratchet must fail:\n{detail}"
    );
}

#[test]
fn closed_exception_revival_fails_even_if_ratcheted_again() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.package(
        "leveler-agent-core",
        &[("leveler-model", ""), ("leveler-agent", "")],
        "",
    );
    let closed = r#"{ "id": "R1-C01-closed", "kind": "dependency", "package": "leveler-agent-core", "target": "leveler-agent", "chain": ["leveler-agent-core", "leveler-agent"], "r1_id": "C-01", "closed_in": "R2" }"#;
    // Re-added as a fresh active ratchet entry: forbidden.
    let active = r#"{ "id": "R1-C01-revived", "kind": "dependency", "package": "leveler-agent-core", "target": "leveler-agent", "chain": ["leveler-agent-core", "leveler-agent"], "r1_id": "C-01", "reason": "revival", "close_phase": "P4" }"#;
    let evaluation = fixture.evaluate(&archived_ratchet_config(active, closed));
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("ARCH_CLOSED_REVIVAL"),
        "closed exception revival must fail:\n{detail}"
    );

    // Observed without any active ratchet also fails as a closed revival.
    let evaluation = fixture.evaluate(&archived_ratchet_config("", closed));
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("ARCH_CLOSED_REVIVAL") && detail.contains("reappeared"),
        "closed violation reappearing must fail:\n{detail}"
    );
}

#[test]
fn workspace_itself_passes_the_committed_gate() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("xtask lives under the repo root");
    let host = SystemHost { echo: false };
    let outcome = crate::arch::dispatch(&host, repo, &[]);
    match outcome {
        Ok(report) => assert!(report.text.contains("arch: PASS"), "{}", report.text),
        Err(error) => panic!("workspace architecture gate failed:\n{error}"),
    }
}

#[test]
fn physical_layout_rejects_wrong_path_missing_and_extra_packages() {
    let fixture = Fixture::new();
    fixture
        .package("leveler-core", &[], "")
        .package("leveler-extra", &[], "")
        .workspace(&["leveler-core", "leveler-extra"]);
    let cfg = r#"{
        "schema": 1,
        "product_files": ["products/codeleveler/desktop/package.json"],
        "package_paths": {
            "leveler-core": "runtime/leveler-core",
            "leveler-missing": "runtime/leveler-missing"
        }
    }"#;
    let detail = issue_details(&fixture.evaluate(cfg));
    for expectation in [
        "ARCH_PRODUCT_FILE",
        "products/codeleveler/desktop/package.json",
        "ARCH_PACKAGE_PATH",
        "leveler-core",
        "runtime/leveler-core",
        "leveler-missing",
        "leveler-extra",
    ] {
        assert!(detail.contains(expectation), "{detail}");
    }
}

#[test]
fn product_allowlist_rejects_a_new_direct_edge_to_an_allowed_transitive_package() {
    let fixture = Fixture::new();
    fixture
        .package("leveler-core", &[], "")
        .package("leveler-model", &[("leveler-core", "")], "")
        .package("leveler-local-transport", &[("leveler-model", "")], "")
        .workspace(&["leveler-core", "leveler-model", "leveler-local-transport"]);
    let cfg = r#"{
        "schema": 1,
        "package_allowlists": [{
            "package": "leveler-local-transport",
            "allowed_internal": ["leveler-model", "leveler-core"],
            "allowed_direct_internal": ["leveler-model"]
        }]
    }"#;
    assert!(fixture.evaluate(cfg).issues.is_empty());
    fixture.package(
        "leveler-local-transport",
        &[("leveler-model", ""), ("leveler-core", "")],
        "",
    );
    let detail = issue_details(&fixture.evaluate(cfg));
    assert!(
        detail.contains("leveler-local-transport -> leveler-core"),
        "{detail}"
    );
    assert!(detail.contains("direct production dependency"), "{detail}");
}

#[test]
fn generic_lifecycle_cannot_depend_on_coding_workflow() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.package("leveler-coding-workflow", &[], "");
    fixture.package("leveler-lifecycle", &[("leveler-coding-workflow", "")], "");
    let cfg = r#"{
  "schema": 1,
  "package_allowlists": [
    { "package": "leveler-lifecycle", "allowed_internal": [] },
    { "package": "leveler-coding-workflow", "allowed_internal": ["leveler-lifecycle"] }
  ],
  "forbidden_reach": [],
  "forbidden_files": [],
  "forbidden_symbols": [],
  "external_assets": { "packages": [] },
  "ratchet": [],
  "closed_exceptions": []
}"#;
    let evaluation = fixture.evaluate(cfg);
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("leveler-lifecycle -> leveler-coding-workflow"),
        "generic lifecycle must not depend on coding workflow:\n{detail}"
    );
}

#[test]
fn consumer_manifest_rejects_unapproved_internal_dependency() {
    let fixture = Fixture::new();
    base_workspace(&fixture);
    fixture.write(
        "consumers/generic-lifecycle/Cargo.toml",
        r#"[package]
name = "generic-lifecycle-consumer"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
leveler-lifecycle = { path = "../../leveler-lifecycle" }
disguised = { package = "leveler-coding-workflow", path = "../../domains/coding/workflow" }
"#,
    );
    fixture.write("consumers/generic-lifecycle/src/lib.rs", "");
    fixture.write(
        "domains/coding/workflow/Cargo.toml",
        "[package]\nname = \"leveler-coding-workflow\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    fixture.write("domains/coding/workflow/src/lib.rs", "");
    let cfg = r#"{
  "schema": 1,
  "package_allowlists": [],
  "consumer_allowlists": [
    { "path": "consumers/generic-lifecycle", "allowed_internal": ["leveler-lifecycle"] }
  ],
  "forbidden_reach": [],
  "forbidden_files": [],
  "forbidden_symbols": [],
  "external_assets": { "packages": [] },
  "ratchet": [],
  "closed_exceptions": []
}"#;
    let evaluation = fixture.evaluate(cfg);
    let detail = issue_details(&evaluation);
    assert!(
        detail.contains("consumer `consumers/generic-lifecycle`")
            && detail.contains("leveler-coding-workflow"),
        "consumer boundary must reject unapproved internal crate:\n{detail}"
    );
}

#[test]
fn generic_context_cannot_reintroduce_definition_trust() {
    let fixture = Fixture::new();
    fixture
        .workspace(&["leveler-context", "leveler-definition-trust"])
        .package("leveler-definition-trust", &[], "")
        .package("leveler-context", &[("leveler-definition-trust", "")], "");
    let config = r#"{
        "schema":1,
        "package_allowlists":[{"package":"leveler-context","allowed_internal":["leveler-model","leveler-core"]}],
        "closed_exceptions":[{
            "id":"R2-C09-context-definition-trust","kind":"dependency","r1_id":"C-09",
            "package":"leveler-context","target":"leveler-definition-trust",
            "chain":["leveler-context","leveler-definition-trust"],"closed_in":"R3"
        }]
    }"#;
    let detail = issue_details(&fixture.evaluate(config));
    assert!(
        detail
            .lines()
            .any(|line| line.contains("ARCH_CLOSED_REVIVAL")
                && line.contains("leveler-context")
                && line.contains("leveler-definition-trust")),
        "{detail}"
    );
}

#[test]
fn shared_core_cannot_restore_or_reexport_coding_grant_types() {
    let fixture = Fixture::new();
    fixture
        .workspace(&["leveler-core", "leveler-coding-grants"])
        .package("leveler-coding-grants", &[], "")
        .package("leveler-core", &[("leveler-coding-grants", "")], "")
        .write(
            "leveler-core/src/lib.rs",
            "pub use leveler_coding_grants::Capability;\n",
        )
        .write(
            "leveler-core/src/resource_grant.rs",
            "pub enum ResourceIdentity { ConfiguredRemote }\n",
        );
    let config = r#"{
        "schema":1,
        "forbidden_reach":[{
            "id":"core-no-coding-grants","sources":["leveler-core"],"targets":["leveler-coding-grants"]
        }],
        "forbidden_symbols":[{"package":"leveler-core","symbols":["Capability","ConfiguredRemote"]}],
        "closed_exceptions":[{
            "id":"R2-C05-core-resource-closed","kind":"forbidden_symbol","package":"leveler-core",
            "file":"src/resource_grant.rs","symbols":["ConfiguredRemote"],"r1_id":"C-05","closed_in":"R5"
        }]
    }"#;
    let detail = issue_details(&fixture.evaluate(config));
    assert!(
        detail.contains("dependency leveler-core -> leveler-coding-grants"),
        "{detail}"
    );
    assert!(detail.contains("`Capability` in src/lib.rs"), "{detail}");
    assert!(
        detail
            .lines()
            .any(|line| line.contains("ARCH_CLOSED_REVIVAL") && line.contains("ConfiguredRemote")),
        "{detail}"
    );
}

#[test]
fn standalone_persistent_engine_excludes_product_features() {
    // Resolve the engine alone so workspace feature unification cannot hide product dependencies.
    let tree = std::process::Command::new("cargo")
        .args([
            "tree",
            "--locked",
            "--offline",
            "-p",
            "leveler-engine-core",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        tree.status.success(),
        "{}",
        String::from_utf8_lossy(&tree.stderr)
    );
    let text = String::from_utf8(tree.stdout).unwrap();
    let packages: std::collections::BTreeSet<_> = text
        .lines()
        .flat_map(|l| l.split_whitespace().next())
        .filter(|s| s.starts_with("leveler-"))
        .collect();
    assert_eq!(
        packages,
        [
            "leveler-agent-core",
            "leveler-core",
            "leveler-engine-core",
            "leveler-lifecycle",
            "leveler-model",
            "leveler-runtime-storage"
        ]
        .into_iter()
        .collect()
    );
}
