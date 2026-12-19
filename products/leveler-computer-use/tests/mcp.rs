use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn local_mcp_handshake_inventory_and_invalid_calls() {
    check_inventory(&[], "computer");
    check_inventory(&["--legacy-mcp"], "list_windows");
    check_inventory(&["--text-only"], "list_windows");
}

fn check_inventory(options: &[&str], tool: &str) {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .arg("mcp")
        .args(options)
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for msg in [
        json!({"jsonrpc":"2.0","method":"tools/list","id":0}),
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","method":"tools/list","id":2}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"click","arguments":[]}}),
        json!({"jsonrpc":"2.0","method":"ping","id":4}),
    ] {
        writeln!(input, "{msg}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 5);
    assert!(replies[0]["error"].is_object());
    assert_eq!(
        replies[1]["result"]["serverInfo"]["name"],
        "leveler-computer-use"
    );
    assert!(
        replies[2]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == tool)
    );
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["result"], json!({}));
}
