# Contributing to CodeLeveler

[中文](CONTRIBUTING.zh-CN.md) · [Project home](README.md)

## Build locally

From the repository root, use Rust via rustup. The repository pins the toolchain in [`rust-toolchain.toml`](rust-toolchain.toml).

```sh
rustup show active-toolchain
cargo build --locked -p leveler-cli --bin leveler
cargo run --locked -p leveler-cli -- --version
```

## Run the desktop client locally

See the [desktop build instructions](products/codeleveler/desktop/README.md).

## Make and verify a change

1. Reproduce a bug before changing behavior. Add a focused regression test and confirm it fails for the expected reason. Use reproducible manual steps or integration tests for behavior that is hard to cover with unit tests.
2. After the change, rerun the focused test and cover the affected package or target as needed. Run `./dev help` from the repository root for the development commands and see [`AGENTS.md`](AGENTS.md#验证策略) for verification scope.
3. Update the English and Chinese docs when a public command, configuration option, or contract changes. For docs-only changes, check links and verify examples against the command or configuration they describe.

Open a pull request with the problem, the change, and the verification you ran. Include the platform and reproduction steps for bug fixes. For UI changes, include a screenshot or the steps needed to see the behavior.

See [Product quality goals](docs/PRODUCT_QUALITY.md) for the product goals and acceptance dimensions.

## Closing a project and handing off

When a multi-step project closes, its report must record the workspace that changed, the branch / worktree, the current HEAD, whether the work is committed, integrated into the target mainline, and pushed, which commit the build artifact came from, whether the local install was updated, which commit the test evidence belongs to, and whether any valid work remains uncollected or another task has concurrent changes.

`IMPLEMENTATION COMPLETE`, `VALIDATION COMPLETE`, `COMMITTED`, `INTEGRATED`, `INSTALLED` and `RELEASED` are distinct states and cannot substitute for one another. Code that is complete but not on the target mainline is `NOT INTEGRATED` and must not be described as “all done”. Ordinary commits need no extra paperwork.

Projects also keep `RESULT.md` and a static `audit.html`. The HTML report works offline and carries the commit, build identity, gate states, evidence links and remaining risks without overwriting historical FAIL / PARTIAL / BLOCKED conclusions.

## Report an issue

Use the [issue forms](https://github.com/dengmengmian/CodeLeveler/issues/new/choose) for bugs, compatibility problems, feature requests, and documentation feedback. For a bug, include `leveler --version`, the OS and architecture, expected and observed behavior, and the smallest reproduction you can share. Send security reports privately using the [security policy](SECURITY.md#reporting-a-vulnerability).
