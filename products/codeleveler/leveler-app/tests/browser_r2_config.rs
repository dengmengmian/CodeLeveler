//! R2 browser configuration contracts: advanced manual browsers and
//! stable-id defaults stay backward compatible with `[browser].default`.

use leveler_app::global_config::GlobalConfig;

#[test]
fn browser_section_accepts_manual_custom_browser_and_id_default() {
    let executable = if cfg!(windows) {
        r"C:\\Program Files\\My Browser\\My Browser.exe"
    } else {
        "/Applications/My Browser.app/Contents/MacOS/My Browser"
    };
    let cfg = format!(
        "[browser]\ndefault = \"my-browser\"\n\n[[browser.custom]]\nid = \"my-browser\"\nname = \"My Browser\"\nexecutable = \"{executable}\"\n"
    );
    let parsed = GlobalConfig::from_toml_str(&cfg);
    assert!(
        parsed.is_ok(),
        "custom browser config must parse: {parsed:?}"
    );
}

#[test]
fn browser_custom_requires_absolute_executable_path() {
    for bad in [
        "[browser]\n[[browser.custom]]\nid = \"x\"\nname = \"X\"\nexecutable = \"./browser\"\n",
        "[browser]\n[[browser.custom]]\nid = \"x\"\nname = \"X\"\nexecutable = \"sh -c browser\"\n",
    ] {
        let parsed = GlobalConfig::from_toml_str(bad);
        assert!(
            parsed.is_err(),
            "relative/shell executable must be rejected: {bad}"
        );
    }
}

#[test]
fn browser_custom_ids_are_unique_and_cannot_shadow_products() {
    for bad in [
        "[browser]\ndefault = \"x\"\n[[browser.custom]]\nid = \"x\"\nname = \"X\"\nexecutable = \"/tmp/x\"\n[[browser.custom]]\nid = \"x\"\nname = \"Y\"\nexecutable = \"/tmp/y\"\n",
        "[browser]\ndefault = \"chrome\"\n[[browser.custom]]\nid = \"chrome\"\nname = \"Fake Chrome\"\nexecutable = \"/tmp/chrome\"\n",
    ] {
        assert!(
            GlobalConfig::from_toml_str(bad).is_err(),
            "duplicate/shadowing custom id must be rejected: {bad}"
        );
    }
}

#[test]
fn unknown_default_without_matching_custom_definition_is_rejected() {
    // A typo remains an error; only built-in product ids, configured custom
    // ids, or host candidate ids (`prefix:hash`) may be stored.
    assert!(GlobalConfig::from_toml_str("[browser]\ndefault = \"chorome\"\n").is_err());
    assert!(GlobalConfig::from_toml_str("[browser]\ndefault = \"custom-missing\"\n").is_err());
    assert!(
        GlobalConfig::from_toml_str("[browser]\ndefault = \"brave:1ed4601d\"\n").is_ok(),
        "a host candidate id must be storable before discovery resolves it"
    );
}
