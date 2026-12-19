// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.
// Adapted from cua-driver-sdk/build.rs. Swift rpaths belong to the final binary.
fn main() {
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && !flags
            .split('\x1f')
            .any(|arg| arg == "link-arg=-Wl,-rpath,/usr/lib/swift")
    {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
}
