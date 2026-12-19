# Generic Lifecycle Consumer

This independent Rust package exercises the generic session, task and agent lifecycle contracts and their serialized representation. Its manifest requires `leveler-lifecycle` at a version compatible with `1.0.30` and resolves it from `runtime/crates/leveler-lifecycle` for local development.

Generate a standalone source workspace from the repository root with Rust 1.90.0 and Python 3.9 or later. The dependency check verifies the copied crate layout and resolved features. The tests use the consumer's own lockfile.

```sh
source_tree="$PWD"
copy=$(mktemp -d /tmp/leveler-lifecycle-source.XXXXXX)
export CARGO_TARGET_DIR=$(mktemp -d /tmp/leveler-lifecycle-target.XXXXXX)
python3 consumers/sales-agent/scripts/asset_free.py "$source_tree" "$copy" --consumer generic-lifecycle
cd "$copy/consumers/generic-lifecycle"
cargo +1.90.0 test --locked
cargo +1.90.0 build --locked
```

With dependencies already cached, add `--offline` to the closure script and both Cargo commands.

After updating the Runtime sources, run `cargo +1.90.0 update -p leveler-lifecycle` from `consumers/generic-lifecycle` in the source checkout. Review the lockfile diff before generating the standalone workspace and running the locked tests. Change the manifest requirement when the consumer needs a new minimum or a new incompatible major version.
