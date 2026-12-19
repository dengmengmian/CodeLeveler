// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.
// Adapted from cua-driver/src/main.rs. Only the two local host tools are linked.
mod check_update_tool;
mod env_vars;
#[allow(dead_code, unexpected_cfgs)]
mod extension_manager;
mod version_check;

mod bundle {
    pub fn state_namespace() -> &'static str {
        "leveler-computer-use"
    }
}

pub fn configure() {
    cua_driver_core::build_info::init("d7c182f4d8b3c8adba82927a1d61797c23802313");
    cua_driver_sdk::configure_perception_client_resolver(
        extension_manager::perception_client_resolver(),
    );
}

pub fn register(registry: &mut cua_driver_core::tool::ToolRegistry) {
    check_update_tool::register_into(registry);
    extension_manager::register_host_tools(registry);
}
