# Sales Agent Consumer

This independent Rust package runs an audit over synthetic Sales records. Its three executables share the same `RuntimeBuilder`, authority, context policy, journal, and business completion check. `sales-embedded` calls the runtime handler as a Rust library. `sales-host` and `sales-client` run the same handler across authenticated Unix IPC. Each product slug gets a separate runtime database and Sales store below the supplied base directory.

## Build the standalone package

Run from the repository root with Rust 1.90.0 and Python 3.9 or later. The Sales manifest combines `1.0.30`-compatible version requirements with source paths under `runtime/crates/`. The generated workspace preserves those paths, the checked-in manifests and the locked Sales package. The dependency check defaults to the Rust host target. These commands build from source and the recorded registry dependencies. Package publication is a separate step.

```sh
source_tree="$PWD"
copy=$(mktemp -d /tmp/leveler-sales-source.XXXXXX)
export CARGO_TARGET_DIR=$(mktemp -d /tmp/leveler-sales-target.XXXXXX)
python3 consumers/sales-agent/scripts/asset_free.py "$source_tree" "$copy"
cd "$copy/consumers/sales-agent"
cargo +1.90.0 test --locked
cargo +1.90.0 build --locked --bins
```

With dependencies already cached, add `--offline` to the closure script and both Cargo commands.

## Adopt a newer Runtime

Keep the existing version requirements while the consumer supports that minimum. After updating the Runtime sources, run the following commands from `consumers/sales-agent` in the source checkout. Review the lockfile diff before generating the standalone workspace and running its locked tests. Change the requirements when the consumer needs a new minimum or a new incompatible major version.

```sh
cargo +1.90.0 update -p leveler-agent-core -p leveler-context -p leveler-core \
  -p leveler-engine-core -p leveler-lifecycle -p leveler-model -p leveler-protocol \
  -p leveler-provider -p leveler-runtime-storage
cargo +1.90.0 test --locked
```

## Start the real model

Supply the authorized `TAOTOKEN_API_KEY` in the embedded or host process environment. The standalone client consumes the product's local IPC credentials. Set `base` to a new private temporary directory and use the same lowercase product slug on both sides.

```sh
base=$(mktemp -d /tmp/leveler-sales.XXXXXX)
bin="$CARGO_TARGET_DIR/debug"
"$bin/sales-embedded" "$base" synthetic-sales
```

For IPC, use one terminal for the host and another for the client. Interrupt the host with Ctrl-C to shut down its active work and release the endpoint.

```sh
"$bin/sales-host" "$base" synthetic-sales
"$bin/sales-client" "$base" synthetic-sales
```

Both terminal clients accept one JSON input per line. For example, create a session and use its returned `session_id` in subsequent requests. Generate a new command ID for each new action and retain the same ID when reconnecting to resend the same request.

```json
{"op":"command","request":{"command_id":"first-session","expected_generation":null,"command":{"type":"create"}}}
{"op":"command","request":{"command_id":"start-audit","expected_generation":null,"command":{"type":"send","session":"<session_id>","text":"Validate the Sales dataset and summarize cents and excluded IDs."}}}
{"op":"snapshot","session":"<session_id>"}
{"op":"events","session":"<session_id>","after":0,"limit":20}
```

The snapshot exposes pending approvals or clarification with their IDs and generation. Steer, cancel, and interaction answers require the matching generation. Publishing an audit requires an explicit approval, and the final status follows the actual Sales receipt. The `--hold-publication-ack` flag activates the synthetic audit's crash test barrier after a durable publication. Omit it for normal runs.
