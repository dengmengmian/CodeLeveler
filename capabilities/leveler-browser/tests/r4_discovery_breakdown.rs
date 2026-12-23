//! R4 discovery performance breakdown (real macOS OS metadata, opt-in).
//!
//! ```text
//! cargo test -p leveler-browser --test r4_discovery_breakdown -- --ignored --nocapture
//! ```
//!
//! Reports repeated samples of OS input discovery (Launch Services + plist +
//! framework hint + code identity), pure classification/dedup/sort, and the
//! public `discover_all` path. It never launches a browser or mutates OS state.

use std::ffi::OsString;
use std::time::Instant;

use leveler_browser::{
    DiscoveryInput, discover_all, discover_from_input, inspect_application_path,
};

fn real_env() -> leveler_core::EnvSnapshot {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let tmp = std::env::temp_dir();
    vars.push((OsString::from("TMPDIR"), tmp.as_os_str().to_os_string()));
    leveler_core::EnvSnapshot::new(vars, tmp.clone(), tmp)
}

fn stats(mut samples: Vec<f64>) -> serde_json::Value {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len();
    let median = if n == 0 {
        0.0
    } else if n.is_multiple_of(2) {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    } else {
        samples[n / 2]
    };
    let p95 = samples
        .get(
            ((n as f64 * 0.95).ceil() as usize)
                .saturating_sub(1)
                .min(n.saturating_sub(1)),
        )
        .copied()
        .unwrap_or(0.0);
    serde_json::json!({
        "n": n,
        "median_ms": (median * 1000.0 * 100.0).round() / 100.0,
        "p95_ms": (p95 * 1000.0 * 100.0).round() / 100.0,
        "min_ms": (samples.first().copied().unwrap_or(0.0) * 1000.0 * 100.0).round() / 100.0,
        "max_ms": (samples.last().copied().unwrap_or(0.0) * 1000.0 * 100.0).round() / 100.0,
        "samples_ms": samples.iter().map(|v| (v * 1000.0 * 100.0).round() / 100.0).collect::<Vec<_>>(),
    })
}

#[test]
#[ignore = "real OS discovery performance measurement; run explicitly"]
fn r4_macos_discovery_breakdown() {
    let env = real_env();
    // Warm-up: OS caches are intentionally not primed before the first sample;
    // report cold separately, then 20 warm samples.
    let cold_total = Instant::now();
    let first = DiscoveryInput::system(&env);
    let cold_ms = cold_total.elapsed().as_secs_f64() * 1000.0;
    let first_classify = Instant::now();
    let first_report = discover_from_input(&env, &first);
    let first_classify_ms = first_classify.elapsed().as_secs_f64() * 1000.0;

    let mut os_samples = Vec::new();
    let mut classify_samples = Vec::new();
    let mut total_samples = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let input = DiscoveryInput::system(&env);
        os_samples.push(t.elapsed().as_secs_f64());
        let t = Instant::now();
        let _ = discover_from_input(&env, &input);
        classify_samples.push(t.elapsed().as_secs_f64());
        let t = Instant::now();
        let _ = discover_all(&env);
        total_samples.push(t.elapsed().as_secs_f64());
    }
    let mut plist_signature = Vec::new();
    for app in &first.applications {
        if let Some(path) = &app.application_path {
            let t = Instant::now();
            let _ = inspect_application_path(path);
            plist_signature.push((
                path.display().to_string(),
                (t.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
            ));
        }
    }
    let output = serde_json::json!({
        "platform": std::env::consts::OS,
        "applications": first.applications.len(),
        "browsers": first_report.browsers.len(),
        "candidates": first_report.browsers.iter().map(|b| serde_json::json!({"id": b.id, "product": b.product.map(|p| p.as_str()), "channel": b.channel, "status": b.status.as_str()})).collect::<Vec<_>>(),
        "cold_first_system_ms": (cold_ms * 100.0).round() / 100.0,
        "cold_first_classify_ms": (first_classify_ms * 1000.0 * 100.0).round() / 100.0,
        "os_input_20": stats(os_samples),
        "classify_20": stats(classify_samples),
        "total_discover_all_20": stats(total_samples),
        "inspect_application_path_ms": plist_signature,
    });
    println!(
        "R4_DISCOVERY_BREAKDOWN {}",
        serde_json::to_string(&output).unwrap()
    );
}
