#![allow(dead_code)]
use std::path::PathBuf;

use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, Space, SpaceKind, StateStore, init_space,
};
use tempfile::TempDir;

pub struct Fixture {
    pub dir: TempDir,
    pub config: MindSpaceConfig,
    pub space: Space,
}

pub fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let state = dir.path().join("state");
    let mut config = MindSpaceConfig::for_paths(vault, state);
    config.enabled = true;
    let space = init_space(&config, "Test Space", SpaceKind::Personal).unwrap();
    // Keep counts deterministic for tests that create their own files; the
    // default homepage is verified by the CLI/layout tests.
    let home = config.vault_path.join("Home.md");
    if home.exists() {
        std::fs::remove_file(home).unwrap();
    }
    Fixture { dir, config, space }
}

pub fn service(fx: &Fixture) -> MindSpaceService {
    MindSpaceService::open_existing(&fx.config, Some(&fx.space.space_id)).unwrap()
}

pub fn write_vault(fx: &Fixture, rel: &str, content: &str) -> PathBuf {
    let path = fx.config.vault_path.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    path
}

pub fn write_vault_bytes(fx: &Fixture, rel: &str, content: &[u8]) -> PathBuf {
    let path = fx.config.vault_path.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    path
}

pub fn state(fx: &Fixture) -> StateStore {
    StateStore::open_existing(&fx.config.state_db_path()).unwrap()
}
