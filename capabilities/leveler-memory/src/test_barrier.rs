//! Compiled only for integration tests. The harness arms one checkpoint after
//! seeding the isolated home, then verifies the child's PID before SIGKILL.
use std::io::Write;
use std::time::{Duration, Instant};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub fn hit(checkpoint: &str) {
    if std::env::var("MSM_BARRIER").as_deref() != Ok(checkpoint) {
        return;
    }
    let (Some(home), Ok(nonce)) = (
        std::env::var_os("LEVELER_HOME"),
        std::env::var("MSM_BARRIER_NONCE"),
    ) else {
        return;
    };
    let home = PathBuf::from(home);
    if !home.is_absolute() || nonce.len() != 32 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let pid = std::process::id();
    let marker = format!("{checkpoint} {nonce} {pid}");
    let armed = home.join(format!(".msm-armed-{nonce}"));
    if std::fs::read_to_string(armed).as_deref().ok() != Some(marker.as_str()) {
        return;
    }
    let path = home.join(format!(".msm-hit-{nonce}"));
    let mut file = std::fs::File::create_new(path).expect("exclusive barrier marker");
    writeln!(file, "{marker}").unwrap();
    file.sync_all().unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        std::thread::park_timeout(Duration::from_secs(1));
    }
    panic!("test harness did not terminate the checkpoint process");
}

pub fn child_context() -> (PathBuf, u8, String) {
    let home = PathBuf::from(env::var_os("LEVELER_HOME").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        env::current_dir()
            .unwrap()
            .parent()
            .unwrap()
            .join("home/leveler"),
        home
    );
    let phase = env::var("MSM_PHASE").unwrap();
    let case = env::var("MSM_CASE").unwrap();
    let num: u8 = case.strip_prefix('K').unwrap().parse().unwrap();
    (home, num, phase)
}

pub fn arm(home: &Path) {
    let barrier = env::var("MSM_BARRIER").unwrap();
    let nonce = env::var("MSM_BARRIER_NONCE").unwrap();
    assert!(nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    fs::write(
        home.join(format!(".msm-armed-{nonce}")),
        format!("{barrier} {nonce} {}", std::process::id()),
    )
    .unwrap();
}
