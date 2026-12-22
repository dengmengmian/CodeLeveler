#!/bin/sh
set -x
mkdir -p docs/dev/mindspace-r4/evidence
{
  echo "baseline from $(git rev-parse HEAD) tree $(git rev-parse HEAD^{tree})"
  echo "rustc $(rustc --version) cargo $(cargo --version)"
  cargo test -p leveler-mindspace 2>&1
  echo "EXIT_MINDSPACE=$?"
  cargo test -p leveler-memory 2>&1
  echo "EXIT_MEMORY=$?"
  cargo test -p leveler-app --lib mindspace 2>&1
  echo "EXIT_APP_LIB=$?"
  cargo test -p leveler-app --test mindspace_integration 2>&1
  echo "EXIT_APP_INTEGRATION=$?"
  cargo test -p leveler-cli --test mindspace_commands 2>&1
  echo "EXIT_CLI=$?"
  cargo check --workspace --all-targets --locked 2>&1
  echo "EXIT_WORKSPACE_CHECK=$?"
  ./dev arch 2>&1
  echo "EXIT_ARCH=$?"
} > docs/dev/mindspace-r4/evidence/baseline-r4.0.log 2>&1
