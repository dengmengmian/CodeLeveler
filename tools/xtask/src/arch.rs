//! `./dev arch` — executable architecture boundary gate.
//!
//! The gate evaluates Cargo's own workspace paths and resolved metadata
//! (direct/transitive production closure and feature-declared edges), scans generic crates for
//! forbidden modules/public symbols, and checks compile-time assets stay inside
//! their owning crate. Current mixed-package couplings are allowed only through
//! exact ratchet entries in `.leveler/architecture-boundaries.json`; there are
//! no wildcards and no auto-refresh. Closed exceptions are recorded separately
//! and their reappearance fails the gate.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use crate::error::{Fail, Report};
use crate::exec::{CommandSpec, Host};
use crate::json::Json;

pub const CONFIG_PATH: &str = ".leveler/architecture-boundaries.json";

pub fn dispatch(host: &dyn Host, repo: &Path, args: &[String]) -> Result<Report, Fail> {
    let json_mode = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => {
            let other = args.first().map(String::as_str).unwrap_or("");
            return Err(Fail::new(
                "UNKNOWN_COMMAND",
                format!("unknown argument: {other}; usage: ./dev arch [--json]"),
            )
            .exit(2));
        }
    };
    let config_path = repo.join(CONFIG_PATH);
    let config_text = std::fs::read_to_string(&config_path).map_err(|error| {
        Fail::new(
            "ARCH_CONFIG_MISSING",
            format!("cannot read {}: {error}", config_path.display()),
        )
    })?;
    let spec = CommandSpec::new(
        "cargo",
        [
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--all-features",
        ],
        repo,
    )
    .quiet();
    let out = host.run(&spec).map_err(|error| {
        if error.code == "TOOL_MISSING" {
            Fail::new("TOOL_MISSING", "arch: cargo is not on PATH")
        } else {
            error
        }
    })?;
    if out.status != 0 {
        return Err(Fail::new(
            "ARCH_METADATA_FAILED",
            format!(
                "cargo metadata exited {}\n{}",
                out.status,
                crate::exec::tail(&out.stderr, 40)
            ),
        ));
    }
    let evaluation = evaluate(host, repo, &out.stdout, &config_text)?;
    if evaluation.issues.is_empty() {
        if json_mode {
            return Ok(Report::ok(evaluation.to_json().to_pretty()));
        }
        return Ok(Report::ok(evaluation.summary()));
    }
    if json_mode {
        return Err(Fail::new(
            "ARCH_VIOLATION",
            evaluation.to_json().to_pretty(),
        ));
    }
    Err(Fail::new("ARCH_VIOLATION", evaluation.failure_detail()))
}

/// One observed boundary violation. Its identity is the exact kind/fields used
/// by ratchet and closed-exception matching; no pattern matching is supported.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViolationKey {
    pub kind: String,
    pub package: String,
    pub target: String,
    pub chain: Vec<String>,
    pub feature: String,
    pub file: String,
    pub asset: String,
    pub symbol: String,
}

impl ViolationKey {
    fn dependency(package: &str, target: &str, chain: Vec<String>) -> Self {
        Self {
            kind: "dependency".into(),
            package: package.into(),
            target: target.into(),
            chain,
            feature: String::new(),
            file: String::new(),
            asset: String::new(),
            symbol: String::new(),
        }
    }

    fn feature(package: &str, target: &str, feature: &str) -> Self {
        Self {
            kind: "feature".into(),
            package: package.into(),
            target: target.into(),
            chain: vec![package.to_string(), target.to_string()],
            feature: feature.into(),
            file: String::new(),
            asset: String::new(),
            symbol: String::new(),
        }
    }

    fn forbidden_file(package: &str, file: &str) -> Self {
        Self {
            kind: "forbidden_file".into(),
            package: package.into(),
            file: file.into(),
            ..Self::empty()
        }
    }

    fn forbidden_symbol(package: &str, file: &str, symbol: &str) -> Self {
        Self {
            kind: "forbidden_symbol".into(),
            package: package.into(),
            file: file.into(),
            symbol: symbol.into(),
            ..Self::empty()
        }
    }

    fn external_asset(package: &str, file: &str, asset: &str) -> Self {
        Self {
            kind: "external_asset".into(),
            package: package.into(),
            file: file.into(),
            asset: asset.into(),
            ..Self::empty()
        }
    }

    fn empty() -> Self {
        Self {
            kind: String::new(),
            package: String::new(),
            target: String::new(),
            chain: Vec::new(),
            feature: String::new(),
            file: String::new(),
            asset: String::new(),
            symbol: String::new(),
        }
    }

    pub fn describe(&self) -> String {
        match self.kind.as_str() {
            "dependency" => format!(
                "dependency {} -> {} via {}",
                self.package,
                self.target,
                self.chain.join(" -> ")
            ),
            "feature" => format!(
                "feature `{}` on {} pulls forbidden {}",
                self.feature, self.package, self.target
            ),
            "forbidden_file" => format!(
                "forbidden module `{}` in package {}",
                self.file, self.package
            ),
            "forbidden_symbol" => format!(
                "forbidden public symbol `{}` in {} ({})",
                self.symbol, self.package, self.file
            ),
            "external_asset" => format!(
                "compile-time asset `{}` from {} escapes its crate ({})",
                self.asset, self.package, self.file
            ),
            other => format!("{other} in {}", self.package),
        }
    }
}

#[derive(Clone, Debug)]
pub struct GateIssue {
    pub code: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct Evaluation {
    pub packages_checked: usize,
    pub rules_checked: usize,
    pub ratchet_entries: usize,
    pub observed_ratcheted: usize,
    pub issues: Vec<GateIssue>,
}

impl Evaluation {
    pub fn summary(&self) -> String {
        format!(
            "arch: PASS\npackages: {}\nrules: {}\nratchet entries: {}\nratcheted exceptions observed: {}",
            self.packages_checked,
            self.rules_checked,
            self.ratchet_entries,
            self.observed_ratcheted
        )
    }

    pub fn failure_detail(&self) -> String {
        self.issues
            .iter()
            .map(|issue| format!("[{}]\n{}", issue.code, issue.detail))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn to_json(&self) -> Json {
        Json::obj(vec![
            (
                "status",
                Json::str(if self.issues.is_empty() {
                    "PASS"
                } else {
                    "FAIL"
                }),
            ),
            ("packages_checked", Json::num(self.packages_checked as f64)),
            ("rules_checked", Json::num(self.rules_checked as f64)),
            ("ratchet_entries", Json::num(self.ratchet_entries as f64)),
            (
                "ratcheted_exceptions_observed",
                Json::num(self.observed_ratcheted as f64),
            ),
            (
                "issues",
                Json::Arr(
                    self.issues
                        .iter()
                        .map(|issue| {
                            Json::obj(vec![
                                ("code", Json::str(issue.code.clone())),
                                ("detail", Json::str(issue.detail.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

struct AllowlistRule {
    package: String,
    allowed: BTreeSet<String>,
    allowed_direct: Option<BTreeSet<String>>,
}

struct ReachRule {
    id: String,
    sources: Vec<String>,
    targets: Vec<String>,
}

struct FileRule {
    package: String,
    files: Vec<String>,
}

struct SymbolRule {
    package: String,
    symbols: Vec<String>,
}

struct EntryKey {
    id: String,
    key: ViolationKey,
}

struct ConsumerRule {
    path: String,
    allowed: BTreeSet<String>,
}

struct Config {
    package_paths: BTreeMap<String, String>,
    product_files: Vec<String>,
    allowlists: Vec<AllowlistRule>,
    consumers: Vec<ConsumerRule>,
    reaches: Vec<ReachRule>,
    forbidden_files: Vec<FileRule>,
    forbidden_symbols: Vec<SymbolRule>,
    asset_packages: BTreeSet<String>,
    ratchet: Vec<EntryKey>,
    closed: Vec<EntryKey>,
}

#[derive(Clone)]
struct PkgInfo {
    manifest_dir: PathBuf,
    feature_edges: Vec<(String, String)>, // (feature, workspace target package)
}

pub fn evaluate(
    host: &dyn Host,
    repo: &Path,
    metadata_json: &str,
    config_json: &str,
) -> Result<Evaluation, Fail> {
    let config_value = Json::parse(config_json).map_err(|error| {
        Fail::new(
            "ARCH_CONFIG_INVALID",
            format!("invalid config JSON: {error}"),
        )
    })?;
    let config =
        parse_config(&config_value).map_err(|detail| Fail::new("ARCH_CONFIG_INVALID", detail))?;
    let metadata = Json::parse(metadata_json).map_err(|error| {
        Fail::new(
            "ARCH_METADATA_FAILED",
            format!("invalid cargo metadata JSON: {error}"),
        )
    })?;
    let repo = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let workspace = WorkspaceModel::from_metadata(&repo, &metadata)
        .map_err(|detail| Fail::new("ARCH_METADATA_FAILED", detail))?;

    let mut observed: BTreeMap<ViolationKey, String> = BTreeMap::new();
    let mut rules_checked = 1usize;
    let mut issues = workspace.package_path_issues(&repo, &config.package_paths);
    for path in &config.product_files {
        rules_checked += 1;
        if !repo.join(path).is_file() {
            issues.push(GateIssue {
                code: "ARCH_PRODUCT_FILE".into(),
                detail: format!("missing product file `{path}`"),
            });
        }
    }

    // 1. Exact production-closure allowlists (normal + build, transitive).
    for rule in &config.allowlists {
        rules_checked += 1;
        if !workspace.packages.contains_key(&rule.package) {
            return Err(Fail::new(
                "ARCH_CONFIG_INVALID",
                format!(
                    "allowlist rule names package `{}` which is not in the workspace",
                    rule.package
                ),
            ));
        }
        for (target, chain) in workspace.forbidden_reachable(&rule.package, &rule.allowed) {
            observed
                .entry(ViolationKey::dependency(&rule.package, &target, chain))
                .or_insert_with(|| {
                    format!(
                        "package `{}` may only reach {:?}; found {} -> {}",
                        rule.package, rule.allowed, rule.package, target
                    )
                });
        }
        if let Some(allowed) = &rule.allowed_direct {
            for target in workspace.direct_dependencies(&rule.package) {
                if !allowed.contains(target) {
                    observed
                        .entry(ViolationKey::dependency(
                            &rule.package,
                            target,
                            vec![rule.package.clone(), target.clone()],
                        ))
                        .or_insert_with(|| {
                            format!(
                                "direct production dependency {target} is not allowed for {}",
                                rule.package
                            )
                        });
                }
            }
        }
        // Feature-declared edges are production edges for any consumer that
        // enables the feature, even when the default build does not.
        for (feature, target) in &workspace.packages[&rule.package].feature_edges {
            if target != &rule.package
                && (!rule.allowed.contains(target)
                    || rule
                        .allowed_direct
                        .as_ref()
                        .is_some_and(|direct| !direct.contains(target)))
            {
                observed
                    .entry(ViolationKey::feature(&rule.package, target, feature))
                    .or_insert_with(|| {
                        format!(
                            "feature `{feature}` on `{}` declares a dependency on forbidden `{target}`",
                            rule.package
                        )
                    });
            }
        }
    }

    // 2. Forbidden reach rules: any production path from a source to a target.
    for rule in &config.reaches {
        rules_checked += 1;
        for source in &rule.sources {
            if !workspace.packages.contains_key(source) {
                continue;
            }
            for target in &rule.targets {
                if target == source || !workspace.packages.contains_key(target) {
                    continue;
                }
                if let Some(chain) = workspace.path_between(source, target) {
                    observed
                        .entry(ViolationKey::dependency(source, target, chain))
                        .or_insert_with(|| {
                            format!(
                                "rule `{}`: forbidden path from `{source}` to `{target}`",
                                rule.id
                            )
                        });
                }
            }
            for (feature, target) in &workspace.packages[source].feature_edges {
                if rule.targets.contains(target) {
                    observed
                        .entry(ViolationKey::feature(source, target, feature))
                        .or_insert_with(|| {
                            format!(
                                "rule `{}`: feature `{feature}` on `{source}` pulls forbidden `{target}`",
                                rule.id
                            )
                        });
                }
            }
        }
    }

    // 2b. Standalone consumer fixtures: all internal deps (dev included) must
    // be on the approved generic allowlist.
    for rule in &config.consumers {
        rules_checked += 1;
        for dep in consumer_internal_dependencies(host, &repo, &rule.path)? {
            if !rule.allowed.contains(&dep) {
                let chain = vec![rule.path.clone(), dep.clone()];
                observed
                    .entry(ViolationKey::dependency(&rule.path, &dep, chain))
                    .or_insert_with(|| {
                        format!(
                            "consumer `{}` may only depend on {:?}; found forbidden internal crate `{dep}`",
                            rule.path, rule.allowed
                        )
                    });
            }
        }
    }

    // 3. Forbidden source modules per package.
    let mut forbidden_files_by_package: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rule in &config.forbidden_files {
        rules_checked += 1;
        let Some(package) = workspace.packages.get(&rule.package) else {
            continue;
        };
        for file in &rule.files {
            if package.manifest_dir.join(file).exists() {
                forbidden_files_by_package
                    .entry(rule.package.clone())
                    .or_default()
                    .insert(file.clone());
                observed
                    .entry(ViolationKey::forbidden_file(&rule.package, file))
                    .or_insert_with(|| {
                        format!("`{}` contains forbidden module `{file}`", rule.package)
                    });
            }
        }
    }

    // 4. Forbidden public symbols in configured packages (comments/strings stripped).
    for rule in &config.forbidden_symbols {
        rules_checked += 1;
        let Some(package) = workspace.packages.get(&rule.package) else {
            continue;
        };
        for (relative, source) in rust_sources(&package.manifest_dir) {
            if forbidden_files_by_package
                .get(&rule.package)
                .is_some_and(|files| files.contains(&relative))
            {
                continue;
            }
            let tokens = identifier_tokens(strip_rust_noise(source.as_bytes()));
            for symbol in &rule.symbols {
                if tokens.contains(symbol) {
                    observed
                        .entry(ViolationKey::forbidden_symbol(
                            &rule.package,
                            &relative,
                            symbol,
                        ))
                        .or_insert_with(|| {
                            format!(
                                "`{}` exposes/mentions forbidden domain symbol `{symbol}` in {relative}",
                                rule.package
                            )
                        });
                }
            }
        }
    }

    // 5. Compile-time assets must stay inside their owning crate.
    for package_name in &config.asset_packages {
        rules_checked += 1;
        let Some(package) = workspace.packages.get(package_name) else {
            continue;
        };
        let package_rel = match relative_to(&repo, &package.manifest_dir) {
            Some(relative) => relative,
            None => {
                return Err(Fail::new(
                    "ARCH_METADATA_FAILED",
                    format!(
                        "package `{package_name}` manifest {} is outside repository {}",
                        package.manifest_dir.display(),
                        repo.display()
                    ),
                ));
            }
        };
        for (relative, source) in rust_sources_with_build(&package.manifest_dir) {
            for (literal, line) in include_assets(&source) {
                let asset_rel =
                    match resolve_asset(&repo, &package.manifest_dir, &relative, &literal) {
                        Some(path) => path,
                        None => literal.clone(),
                    };
                if asset_escapes_package(&package_rel, &asset_rel) {
                    observed
                        .entry(ViolationKey::external_asset(
                            package_name,
                            &relative,
                            &asset_rel,
                        ))
                        .or_insert_with(|| {
                            format!(
                                "`{package_name}` includes `{literal}` at {relative}:{line}, resolving outside its crate to `{asset_rel}`"
                            )
                        });
                }
            }
        }
    }

    // 6. Exact ratchet matching and closed-exception enforcement.
    let mut active: BTreeMap<ViolationKey, String> = BTreeMap::new();
    let closed: BTreeSet<ViolationKey> = config
        .closed
        .iter()
        .map(|entry| entry.key.clone())
        .collect();

    for entry in &config.ratchet {
        if closed.contains(&entry.key) {
            issues.push(GateIssue {
                code: "ARCH_CLOSED_REVIVAL".into(),
                detail: format!(
                    "ratchet entry `{}` re-adds a closed exception: {}",
                    entry.id,
                    entry.key.describe()
                ),
            });
        }
        if let Some(previous) = active.insert(entry.key.clone(), entry.id.clone()) {
            issues.push(GateIssue {
                code: "ARCH_CONFIG_INVALID".into(),
                detail: format!(
                    "duplicate ratchet entries `{previous}` and `{}` match the same violation: {}",
                    entry.id,
                    entry.key.describe()
                ),
            });
        }
    }
    let mut used: BTreeSet<ViolationKey> = BTreeSet::new();
    for (key, detail) in &observed {
        if closed.contains(key) {
            issues.push(GateIssue {
                code: "ARCH_CLOSED_REVIVAL".into(),
                detail: format!(
                    "closed boundary exception reappeared: {detail}\n  identity: {}",
                    key.describe()
                ),
            });
            continue;
        }
        match active.get(key) {
            Some(id) => {
                used.insert(key.clone());
                let _ = id;
            }
            None => issues.push(GateIssue {
                code: "ARCH_VIOLATION".into(),
                detail: format!(
                    "unratcheted boundary violation: {detail}\n  identity: {}",
                    key.describe()
                ),
            }),
        }
    }
    for (key, id) in &active {
        if !used.contains(key) {
            issues.push(GateIssue {
                code: "ARCH_STALE_RATCHET".into(),
                detail: format!(
                    "ratchet entry `{id}` matches no current violation and must be closed/removed: {}",
                    key.describe()
                ),
            });
        }
    }

    Ok(Evaluation {
        packages_checked: workspace.workspace_packages.len(),
        rules_checked,
        ratchet_entries: config.ratchet.len(),
        observed_ratcheted: used.len(),
        issues,
    })
}

fn parse_config(value: &Json) -> Result<Config, String> {
    let schema = value.get("schema").and_then(Json::as_f64);
    if schema != Some(1.0) {
        return Err("config must declare `schema: 1`".into());
    }
    let mut config = Config {
        package_paths: parse_package_paths(value)?,
        product_files: value
            .get("product_files")
            .map(|files| string_array(files, "product_files"))
            .transpose()?
            .unwrap_or_default(),
        allowlists: Vec::new(),
        consumers: Vec::new(),
        reaches: Vec::new(),
        forbidden_files: Vec::new(),
        forbidden_symbols: Vec::new(),
        asset_packages: BTreeSet::new(),
        ratchet: Vec::new(),
        closed: Vec::new(),
    };

    if let Some(items) = value.get("package_allowlists").and_then(Json::as_arr) {
        for item in items {
            let package = require_str(item, "package")?;
            let allowed = string_array(
                item.get("allowed_internal")
                    .ok_or_else(|| format!("allowlist for `{package}` needs `allowed_internal`"))?,
                "allowed_internal",
            )?;
            config.allowlists.push(AllowlistRule {
                package: package.to_string(),
                allowed: allowed.into_iter().collect(),
                allowed_direct: item
                    .get("allowed_direct_internal")
                    .map(|value| string_array(value, "allowed_direct_internal"))
                    .transpose()?
                    .map(|items| items.into_iter().collect()),
            });
        }
    }
    if let Some(items) = value.get("consumer_allowlists").and_then(Json::as_arr) {
        for item in items {
            let path = require_str(item, "path")?;
            let allowed = string_array(
                item.get("allowed_internal")
                    .ok_or_else(|| format!("consumer `{path}` needs `allowed_internal`"))?,
                "allowed_internal",
            )?;
            config.consumers.push(ConsumerRule {
                path: path.to_string(),
                allowed: allowed.into_iter().collect(),
            });
        }
    }
    if let Some(items) = value.get("forbidden_reach").and_then(Json::as_arr) {
        for item in items {
            config.reaches.push(ReachRule {
                id: require_str(item, "id")?.to_string(),
                sources: string_array(
                    item.get("sources")
                        .ok_or_else(|| "forbidden_reach rule needs `sources`".to_string())?,
                    "sources",
                )?,
                targets: string_array(
                    item.get("targets")
                        .ok_or_else(|| "forbidden_reach rule needs `targets`".to_string())?,
                    "targets",
                )?,
            });
        }
    }
    if let Some(items) = value.get("forbidden_files").and_then(Json::as_arr) {
        for item in items {
            let package = require_str(item, "package")?;
            let files = string_array(
                item.get("files")
                    .ok_or_else(|| format!("forbidden_files for `{package}` needs `files`"))?,
                "files",
            )?;
            config.forbidden_files.push(FileRule {
                package: package.to_string(),
                files,
            });
        }
    }
    if let Some(items) = value.get("forbidden_symbols").and_then(Json::as_arr) {
        for item in items {
            let package = require_str(item, "package")?;
            let symbols = string_array(
                item.get("symbols")
                    .ok_or_else(|| format!("forbidden_symbols for `{package}` needs `symbols`"))?,
                "symbols",
            )?;
            config.forbidden_symbols.push(SymbolRule {
                package: package.to_string(),
                symbols,
            });
        }
    }
    if let Some(item) = value.get("external_assets") {
        let packages = string_array(
            item.get("packages")
                .ok_or_else(|| "external_assets needs `packages`".to_string())?,
            "packages",
        )?;
        config.asset_packages = packages.into_iter().collect();
    }
    if let Some(items) = value.get("ratchet").and_then(Json::as_arr) {
        parse_entries(items, "ratchet", &mut config.ratchet)?;
    }
    if let Some(items) = value.get("closed_exceptions").and_then(Json::as_arr) {
        parse_entries(items, "closed_exceptions", &mut config.closed)?;
    }
    Ok(config)
}

fn parse_package_paths(value: &Json) -> Result<BTreeMap<String, String>, String> {
    let pairs = value
        .get("package_paths")
        .and_then(Json::as_obj)
        .filter(|pairs| !pairs.is_empty())
        .ok_or_else(|| "config needs a nonempty `package_paths` object".to_string())?;
    let mut paths = BTreeMap::new();
    let mut used_paths = BTreeSet::new();
    for (name, value) in pairs {
        let path = value
            .as_str()
            .filter(|path| {
                !path.is_empty()
                    && relative_to(Path::new(""), Path::new(path)).as_deref() == Some(*path)
            })
            .ok_or_else(|| format!("package `{name}` needs a normalized relative path"))?;
        if paths.insert(name.clone(), path.to_string()).is_some() || !used_paths.insert(path) {
            return Err(format!(
                "duplicate package or path in `package_paths`: `{name}` at `{path}`"
            ));
        }
    }
    Ok(paths)
}

fn parse_entries(items: &[Json], section: &str, out: &mut Vec<EntryKey>) -> Result<(), String> {
    for (index, item) in items.iter().enumerate() {
        let id = item
            .get("id")
            .and_then(Json::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{section}[{index}]"));
        let kind = require_str(item, "kind")?;
        let package = require_str(item, "package")?;
        match kind {
            "dependency" => {
                let target = require_str(item, "target")?;
                let chain = string_array(
                    item.get("chain")
                        .ok_or_else(|| format!("`{id}` needs exact `chain`"))?,
                    "chain",
                )?;
                out.push(EntryKey {
                    id,
                    key: ViolationKey::dependency(package, target, chain),
                });
            }
            "feature" => {
                let target = require_str(item, "target")?;
                let feature = require_str(item, "feature")?;
                out.push(EntryKey {
                    id,
                    key: ViolationKey::feature(package, target, feature),
                });
            }
            "forbidden_file" => {
                let files = if let Some(list) = item.get("files") {
                    string_array(list, "files")?
                } else {
                    vec![require_str(item, "file")?.to_string()]
                };
                for file in files {
                    out.push(EntryKey {
                        id: id.clone(),
                        key: ViolationKey::forbidden_file(package, &file),
                    });
                }
            }
            "forbidden_symbol" => {
                let file = require_str(item, "file")?;
                let symbols = if let Some(list) = item.get("symbols") {
                    string_array(list, "symbols")?
                } else {
                    vec![require_str(item, "symbol")?.to_string()]
                };
                for symbol in symbols {
                    out.push(EntryKey {
                        id: id.clone(),
                        key: ViolationKey::forbidden_symbol(package, file, &symbol),
                    });
                }
            }
            "external_asset" => {
                let file = require_str(item, "file")?;
                let assets = if let Some(list) = item.get("assets") {
                    string_array(list, "assets")?
                } else {
                    vec![require_str(item, "asset")?.to_string()]
                };
                for asset in assets {
                    out.push(EntryKey {
                        id: id.clone(),
                        key: ViolationKey::external_asset(package, file, &asset),
                    });
                }
            }
            other => return Err(format!("`{id}` has unknown kind `{other}`")),
        }
    }
    Ok(())
}

fn require_str<'a>(value: &'a Json, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("missing string field `{key}`"))
}

fn string_array(value: &Json, field: &str) -> Result<Vec<String>, String> {
    let items = value
        .as_arr()
        .ok_or_else(|| format!("`{field}` must be an array"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("`{field}` must contain only strings"))
        })
        .collect()
}

struct WorkspaceModel {
    packages: BTreeMap<String, PkgInfo>,
    workspace_packages: BTreeSet<String>,
    edges: BTreeMap<String, Vec<String>>,
}

impl WorkspaceModel {
    fn from_metadata(repo: &Path, metadata: &Json) -> Result<Self, String> {
        let package_list = metadata
            .get("packages")
            .and_then(Json::as_arr)
            .ok_or_else(|| "metadata has no packages array".to_string())?;
        let mut workspace_packages = BTreeSet::new();
        let mut workspace_ids = BTreeSet::new();
        for id in metadata
            .get("workspace_members")
            .and_then(Json::as_arr)
            .ok_or_else(|| "metadata has no workspace_members".to_string())?
        {
            let id = id
                .as_str()
                .ok_or_else(|| "workspace member id is not a string".to_string())?;
            let package = package_list
                .iter()
                .find(|package| package.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| format!("workspace member `{id}` missing from packages"))?;
            let name = require_str(package, "name")?;
            if !workspace_packages.insert(name.to_string()) || !workspace_ids.insert(id) {
                return Err(format!("duplicate workspace package `{name}`"));
            }
        }

        let mut packages = BTreeMap::new();
        let mut id_to_name = BTreeMap::new();
        for package in package_list {
            let name = require_str(package, "name")?.to_string();
            let id = require_str(package, "id")?.to_string();
            if !workspace_ids.contains(id.as_str()) {
                continue;
            }
            id_to_name.insert(id, name.clone());
            let manifest_path = require_str(package, "manifest_path")?;
            let manifest_path = Path::new(manifest_path)
                .canonicalize()
                .map_err(|error| format!("cannot resolve manifest `{manifest_path}`: {error}"))?;
            let manifest_dir = manifest_path
                .parent()
                .ok_or_else(|| {
                    format!("manifest path `{}` has no parent", manifest_path.display())
                })?
                .to_path_buf();
            let _package_rel = relative_to(repo, &manifest_dir)
                .ok_or_else(|| format!("package `{name}` is outside the repository"))?;

            // Dependency key -> workspace target package, for feature edges.
            let mut dep_keys: BTreeMap<String, String> = BTreeMap::new();
            if let Some(deps) = package.get("dependencies").and_then(Json::as_arr) {
                for dep in deps {
                    let dep_name = require_str(dep, "name")?;
                    let kind = dep.get("kind").and_then(Json::as_str);
                    if kind == Some("dev") {
                        continue;
                    }
                    if let Some(rename) = dep.get("rename").and_then(Json::as_str) {
                        dep_keys.insert(rename.to_string(), dep_name.to_string());
                    } else {
                        dep_keys.insert(dep_name.to_string(), dep_name.to_string());
                    }
                }
            }
            let mut feature_edges = Vec::new();
            if let Some(features) = package.get("features").and_then(Json::as_obj) {
                for (feature, items) in features {
                    let Some(items) = items.as_arr() else {
                        continue;
                    };
                    let mut targets = BTreeSet::new();
                    for item in items {
                        let Some(text) = item.as_str() else {
                            continue;
                        };
                        if let Some(target) =
                            feature_dep_target(text, &dep_keys, &workspace_packages)
                        {
                            targets.insert(target);
                        }
                    }
                    for target in targets {
                        if target != name {
                            feature_edges.push((feature.clone(), target));
                        }
                    }
                }
            }
            packages.insert(
                name.clone(),
                PkgInfo {
                    manifest_dir,
                    feature_edges,
                },
            );
        }

        // Resolved production graph (normal + build; dev excluded).
        let resolve = metadata
            .get("resolve")
            .ok_or_else(|| "metadata has no resolve graph (run without --no-deps)".to_string())?;
        let nodes = resolve
            .get("nodes")
            .and_then(Json::as_arr)
            .ok_or_else(|| "resolve has no nodes".to_string())?;
        let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for node in nodes {
            let Some(id) = node.get("id").and_then(Json::as_str) else {
                continue;
            };
            let Some(source_name) = id_to_name.get(id) else {
                continue;
            };
            if !workspace_packages.contains(source_name) {
                continue;
            }
            let mut targets = BTreeSet::new();
            if let Some(deps) = node.get("deps").and_then(Json::as_arr) {
                for dep in deps {
                    let dep_kinds = dep
                        .get("dep_kinds")
                        .and_then(Json::as_arr)
                        .map(|kinds| {
                            kinds.iter().any(|kind| {
                                let kind = kind.get("kind").and_then(Json::as_str);
                                kind != Some("dev")
                            })
                        })
                        .unwrap_or(true);
                    if !dep_kinds {
                        continue;
                    }
                    if let Some(pkg_id) = dep.get("pkg").and_then(Json::as_str)
                        && let Some(target_name) = id_to_name.get(pkg_id)
                        && workspace_packages.contains(target_name)
                        && target_name != source_name
                    {
                        targets.insert(target_name.clone());
                    }
                }
            }
            edges.insert(source_name.clone(), targets.into_iter().collect());
        }

        Ok(Self {
            packages,
            workspace_packages,
            edges,
        })
    }

    fn direct_dependencies(&self, package: &str) -> &[String] {
        self.edges
            .get(package)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn package_path_issues(
        &self,
        repo: &Path,
        expected: &BTreeMap<String, String>,
    ) -> Vec<GateIssue> {
        let mut issues = Vec::new();
        for (name, path) in expected {
            let actual = self
                .packages
                .get(name)
                .and_then(|pkg| relative_to(repo, &pkg.manifest_dir));
            if actual.as_ref() != Some(path) {
                issues.push(GateIssue {
                    code: "ARCH_PACKAGE_PATH".into(),
                    detail: format!(
                        "workspace package `{name}` belongs at `{path}`; observed {}",
                        actual.as_deref().unwrap_or("no workspace member")
                    ),
                });
            }
        }
        for (name, package) in &self.packages {
            if !expected.contains_key(name) {
                issues.push(GateIssue {
                    code: "ARCH_PACKAGE_PATH".into(),
                    detail: format!(
                        "workspace package `{name}` at `{}` has no owner in package_paths",
                        package.manifest_dir.display()
                    ),
                });
            }
        }
        issues
    }

    /// Shortest production paths from `source` to any workspace package not in
    /// `allowed`. Allowed intermediate packages are traversed so transitive
    /// leaks are reported with their full chain.
    fn forbidden_reachable(
        &self,
        source: &str,
        allowed: &BTreeSet<String>,
    ) -> Vec<(String, Vec<String>)> {
        let mut queue = VecDeque::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        queue.push_back((source.to_string(), vec![source.to_string()]));
        visited.insert(source.to_string());
        let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
        while let Some((current, path)) = queue.pop_front() {
            let Some(nexts) = self.edges.get(&current) else {
                continue;
            };
            for next in nexts {
                if next == source {
                    continue;
                }
                if allowed.contains(next) {
                    if visited.insert(next.clone()) {
                        let mut extended = path.clone();
                        extended.push(next.clone());
                        queue.push_back((next.clone(), extended));
                    }
                } else if !found.contains_key(next) {
                    let mut chain = path.clone();
                    chain.push(next.clone());
                    found.insert(next.clone(), chain);
                }
            }
        }
        found.into_iter().collect()
    }

    fn path_between(&self, source: &str, target: &str) -> Option<Vec<String>> {
        if source == target {
            return None;
        }
        let mut queue = VecDeque::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        queue.push_back((source.to_string(), vec![source.to_string()]));
        visited.insert(source.to_string());
        while let Some((current, path)) = queue.pop_front() {
            let Some(nexts) = self.edges.get(&current) else {
                continue;
            };
            for next in nexts {
                if next == target {
                    let mut chain = path.clone();
                    chain.push(next.clone());
                    return Some(chain);
                }
                if visited.insert(next.clone()) {
                    let mut extended = path.clone();
                    extended.push(next.clone());
                    queue.push_back((next.clone(), extended));
                }
            }
        }
        None
    }
}

/// Cargo exposes the declared package name independently of any dependency
/// alias or directory name, including target-specific dev and build entries.
fn consumer_internal_dependencies(
    host: &dyn Host,
    repo: &Path,
    consumer: &str,
) -> Result<BTreeSet<String>, Fail> {
    let command = CommandSpec::new(
        "cargo",
        [
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ],
        repo.join(consumer),
    )
    .quiet();
    let output = host.run(&command)?;
    let error = |detail: &str| {
        Fail::new(
            "ARCH_METADATA_FAILED",
            format!("consumer `{consumer}`: {detail}"),
        )
    };
    if output.status != 0 {
        return Err(error(&crate::exec::tail(&output.stderr, 40)));
    }
    let metadata = Json::parse(&output.stdout).map_err(|cause| error(&cause.to_string()))?;
    let packages = metadata
        .get("packages")
        .and_then(Json::as_arr)
        .ok_or_else(|| error("no packages in cargo metadata"))?;
    let mut names = BTreeSet::new();
    for package in packages {
        let deps = package
            .get("dependencies")
            .and_then(Json::as_arr)
            .ok_or_else(|| error("no dependencies in cargo metadata package"))?;
        for dep in deps {
            let name = require_str(dep, "name").map_err(|cause| error(&cause))?;
            if name.starts_with("leveler-")
                || dep
                    .get("path")
                    .and_then(Json::as_str)
                    .is_some_and(|path| Path::new(path).starts_with(repo))
            {
                names.insert(name.to_string());
            }
        }
    }
    Ok(names)
}

fn feature_dep_target(
    item: &str,
    dep_keys: &BTreeMap<String, String>,
    workspace_packages: &BTreeSet<String>,
) -> Option<String> {
    let text = item.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(dep) = text.strip_prefix("dep:") {
        return dep_keys
            .get(dep)
            .filter(|target| workspace_packages.contains(*target))
            .cloned();
    }
    if let Some((left, _right)) = text.split_once('/') {
        let key = left.trim_end_matches('?');
        return dep_keys
            .get(key)
            .filter(|target| workspace_packages.contains(*target))
            .cloned();
    }
    dep_keys
        .get(text)
        .filter(|target| workspace_packages.contains(*target))
        .cloned()
}

fn relative_to(repo: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(repo).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn rust_sources(package_dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let src = package_dir.join("src");
    collect_rust_sources(&src, package_dir, &mut out);
    out.sort();
    out
}

fn rust_sources_with_build(package_dir: &Path) -> Vec<(String, String)> {
    let mut out = rust_sources(package_dir);
    let build = package_dir.join("build.rs");
    if build.is_file()
        && let Ok(source) = std::fs::read_to_string(&build)
    {
        out.insert(0, ("build.rs".to_string(), source));
    }
    out
}

fn collect_rust_sources(dir: &Path, package_dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, package_dir, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && let Some(relative) = relative_to(package_dir, &path)
            && let Ok(source) = std::fs::read_to_string(&path)
        {
            out.push((relative, source));
        }
    }
}

/// Replace comments and string/char literals with spaces while preserving byte
/// positions/newlines. Identifier scanning uses the result so doc comments and
/// prompt/test strings do not create false forbidden-symbol hits.
fn strip_rust_noise(source: &[u8]) -> Vec<u8> {
    let mut out = source.to_vec();
    let n = source.len();
    let mut i = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while i < n {
        if i + 1 < n && source[i] == b'/' && source[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < n && source[i] != b'\n' {
                i += 1;
            }
            blank(&mut out, start, i);
            continue;
        }
        if i + 1 < n && source[i] == b'/' && source[i + 1] == b'*' {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i + 1 < n && depth > 0 {
                if source[i] == b'/' && source[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if source[i] == b'*' && source[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                i = n;
            }
            blank(&mut out, start, i);
            continue;
        }
        // Raw string literals: r"..." / r#"..."# / br#"..."# / cr#"..."#.
        let raw_start = if source[i] == b'r' {
            Some(i)
        } else if (source[i] == b'b' || source[i] == b'c') && i + 1 < n && source[i + 1] == b'r' {
            Some(i + 1)
        } else {
            None
        };
        if let Some(raw_r) = raw_start {
            let mut j = raw_r + 1;
            while j < n && source[j] == b'#' {
                j += 1;
            }
            if j < n && source[j] == b'"' {
                let hashes = j - (raw_r + 1);
                let mut k = j + 1;
                let mut end = n;
                while k < n {
                    if source[k] == b'"' {
                        let after = k + 1;
                        if after + hashes <= n
                            && source[after..after + hashes].iter().all(|b| *b == b'#')
                        {
                            end = after + hashes;
                            break;
                        }
                    }
                    k += 1;
                }
                blank(&mut out, i, end);
                i = end;
                continue;
            }
        }
        if source[i] == b'"' {
            let start = i;
            i += 1;
            while i < n {
                if source[i] == b'\\' {
                    i = (i + 2).min(n);
                    continue;
                }
                if source[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            blank(&mut out, start, i);
            continue;
        }
        // Char literals: look for a closing quote without crossing newlines.
        if source[i] == b'\'' {
            let escape = i + 1 < n && source[i + 1] == b'\\';
            let close = if escape {
                (i + 3 < n && source[i + 3] == b'\'')
                    .then_some(i + 3)
                    .or_else(|| (i + 4 < n && source[i + 4] == b'\'').then_some(i + 4))
                    .or_else(|| (i + 6 < n && source[i + 6] == b'\'').then_some(i + 6))
            } else if i + 2 < n && source[i + 2] == b'\'' && source[i + 1] != b'\n' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(end) = close {
                blank(&mut out, i, end + 1);
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn identifier_tokens(stripped: Vec<u8>) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let mut i = 0;
    while i < stripped.len() {
        let byte = stripped[i];
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            let start = i;
            while i < stripped.len() && (stripped[i].is_ascii_alphanumeric() || stripped[i] == b'_')
            {
                i += 1;
            }
            if let Ok(token) = std::str::from_utf8(&stripped[start..i]) {
                tokens.insert(token.to_string());
            }
        } else {
            i += 1;
        }
    }
    tokens
}

/// Extract `(literal, line)` for `include_str!`, `include_bytes!` and
/// `include!` invocations whose argument is a plain string literal. Non-literal
/// build-time expressions (for example `concat!(env!("OUT_DIR"), ...)`) are
/// not repo path assets and are skipped.
fn include_assets(source: &str) -> Vec<(String, usize)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    for macro_name in ["include_str!", "include_bytes!", "include!"] {
        let mut search = 0usize;
        while let Some(offset) = source[search..].find(macro_name) {
            let at = search + offset;
            search = at + macro_name.len();
            // Skip if inside a comment or string: check line prefix for `//` and
            // that the character before is not an identifier character.
            let line_start = bytes[..at]
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            if bytes[line_start..at].windows(2).any(|w| w == b"//") {
                continue;
            }
            let mut i = at + macro_name.len();
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] != b'(' {
                continue;
            }
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let (literal, next) = if bytes.get(i) == Some(&b'r') {
                let mut j = i + 1;
                let hash_start = j;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                let hashes = j - hash_start;
                if bytes.get(j) != Some(&b'"') {
                    continue;
                }
                j += 1;
                let content_start = j;
                let mut content_end = j;
                let mut end = bytes.len();
                while j < bytes.len() {
                    if bytes[j] == b'"' {
                        let after = j + 1;
                        if after + hashes <= bytes.len()
                            && bytes[after..after + hashes].iter().all(|b| *b == b'#')
                        {
                            content_end = j;
                            end = after + hashes;
                            break;
                        }
                    }
                    j += 1;
                }
                (
                    String::from_utf8_lossy(&bytes[content_start..content_end]).into_owned(),
                    end,
                )
            } else if bytes.get(i) == Some(&b'"') {
                let start = i + 1;
                let mut j = start;
                let mut literal = String::new();
                while j < bytes.len() && bytes[j] != b'"' {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        literal.push(bytes[j + 1] as char);
                        j += 2;
                    } else {
                        literal.push(bytes[j] as char);
                        j += 1;
                    }
                }
                if j >= bytes.len() {
                    continue;
                }
                (literal, j + 1)
            } else {
                continue;
            };
            let _ = next;
            let line = bytes[..at].iter().filter(|b| **b == b'\n').count() + 1;
            out.push((literal, line));
        }
    }
    out
}

fn resolve_asset(
    repo: &Path,
    package_dir: &Path,
    source_relative: &str,
    literal: &str,
) -> Option<String> {
    let literal_path = Path::new(literal);
    if literal_path.is_absolute() {
        return if let Ok(relative) = literal_path.strip_prefix(repo) {
            normalize_components(relative)
        } else {
            normalize_components(literal_path)
        };
    }
    // `include_str!` resolves relative to the containing source file.
    let source_file = package_dir.join(source_relative);
    let parent = source_file.parent()?;
    let joined = parent.join(literal_path);
    if let Ok(relative) = joined.strip_prefix(repo) {
        return normalize_components(relative);
    }
    // Lexically rebase an escaping path on the package's repo-relative prefix.
    let package_rel = relative_to(repo, package_dir)?;
    normalize_components(&PathBuf::from(package_rel).join(literal_path))
}

fn normalize_components(path: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let is_absolute = path.is_absolute();
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Prefix(prefix) => {
                parts.push(prefix.as_os_str().to_string_lossy().into_owned())
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|last| last != "..") {
                    parts.pop();
                } else if !is_absolute {
                    parts.push("..".into());
                }
            }
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
        }
    }
    let joined = parts.join("/");
    Some(if is_absolute {
        format!("/{joined}")
    } else {
        joined
    })
}

fn asset_escapes_package(package_rel: &str, asset_rel: &str) -> bool {
    if asset_rel.starts_with('/') {
        return true;
    }
    let prefix = format!("{package_rel}/");
    !(asset_rel == package_rel || asset_rel.starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_strings_and_raw_strings() {
        let source = br####"
// GoalProtocol in a line comment
/* AgentState in /* nested */ block comment */
const S: &str = "AgentState inside a string";
const R: &str = r#"GoalProtocol inside a raw string"#;
pub enum AgentState { Ready }
"####;
        let tokens = identifier_tokens(strip_rust_noise(source));
        assert!(tokens.contains("AgentState"));
        assert!(tokens.contains("Ready"));
        assert_eq!(
            tokens
                .iter()
                .filter(|token| token.as_str() == "GoalProtocol")
                .count(),
            0
        );
        // The real declaration token remains; the strings/comments are blanked.
        assert_eq!(
            tokens
                .iter()
                .filter(|token| token.as_str() == "AgentState")
                .count(),
            1
        );
    }

    #[test]
    fn extracts_relative_include_assets_with_lines() {
        let source = "const A: &str = include_str!(\"../../../configs/models/x.yaml\");\nconst B: &str = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/x\"));\n";
        let assets = include_assets(source);
        assert_eq!(
            assets,
            vec![("../../../configs/models/x.yaml".to_string(), 1)]
        );
    }

    #[test]
    fn asset_escape_detection_is_lexical_and_exact() {
        assert!(!asset_escapes_package("crates/pkg", "crates/pkg/src/a.txt"));
        assert!(asset_escapes_package("crates/pkg", "configs/models/x.yaml"));
        assert!(asset_escapes_package("crates/pkg", "/abs/path"));
    }
}
