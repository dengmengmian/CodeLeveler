# Cua Driver source snapshot

[trycua/cua d7c182f4d8b3c8adba82927a1d61797c23802313](https://github.com/trycua/cua/tree/d7c182f4d8b3c8adba82927a1d61797c23802313/libs/cua-driver), version 0.78.0.

The local SDK uses the eight crates named in rust/Cargo.toml, the SDK headers, embedded skill resources and the Linux window helper from libs/cua-driver. The workspace members list is narrowed to the linked crates. The parent Cargo.lock pins the resolved dependencies. The upstream CLI installer, update service and telemetry are outside this build. See LICENSE.md and THIRD_PARTY_NOTICES.md.

The local stdio host also uses the upstream CLI's `src/sdk_adapter.rs` and
`src/live/` under `rust/`. The live transport routes only to an embedded
instance. It supports detailed discovery, cancellation on disconnect, a shared
input lock, and Leveler server identification. `crates/cua-driver-host` supplies
the two CLI-owned tools. Component updates belong to the installing package.
Extension verification and the catalog checks remain in the upstream extension
manager. The host supplies no default external catalog.

Local path dependencies are pinned to 0.78.0. Only postcard's allocation API is
used for theme artifacts, so its unused default heapless feature is disabled.
