//! Browser automation as a CodeLeveler capability.
//!
//! ```text
//! Browser Pack enabled
//!         ↓
//! browser_tab · browser_act · browser_inspect
//!         ↓
//! Browser session          (refs, generations, tab ownership)
//!         ↓
//! Chrome / Edge / Chromium over CDP     or     Safari over WebDriver
//! ```
//!
//! Three facts define this crate:
//!
//! - **Browser automation has its own default.** A product is chosen by call,
//!   then `[browser].default`, then the first installed CDP product in the
//!   stable Chrome, Edge, Chromium order. Safari WebDriver is opt-in because
//!   its isolated Automation Window and missing observation channels make it
//!   a poor default for frontend debugging. An explicit or configured product
//!   is never substituted after failure ([`discover`]).
//! - **A product is not a protocol.** Chrome, Edge and Chromium are three
//!   browsers that happen to share CDP; an Edge default launches Edge.
//! - **The browser is network-authorised.** Exposing the capability IS the
//!   authorisation, so localhost, LAN dev servers and the public internet are
//!   all reachable, and nothing in this crate re-litigates that per request.
//!
//! What CodeLeveler owns: product selection, capability availability, session
//! and tab ownership, refs and their generations, cancellation, and the
//! browser's process lifetime. What the protocols own: navigation, the DOM,
//! rendering, input and observation.

mod backend;
mod cdp;
mod discover;
mod environment;
mod error;
mod platform;
mod process;
mod session;
mod types;
mod verify;
mod webdriver;

pub use backend::Act;
pub use discover::{
    BrowserCandidate, BrowserConfiguration, BrowserDiscovery, BrowserSelection, CandidateOrigin,
    CandidateStatus, CandidateTrust, CustomBrowser, DiscoveredBrowser, DiscoveryReport, Launcher,
    ProtocolHint, automation_default_from_input, automation_default_product, availability,
    discover_all, discover_all_with_custom, discover_from_input, discover_from_input_with_custom,
    discovery, discovery_in, merge_custom_browsers, select_product, validate_executable, which,
};
pub use environment::{
    BrowserDefaultEnvironment, BrowserEnvironment, BrowserEnvironmentBinding,
    BrowserEnvironmentKind, BrowserEnvironmentRef, BrowserEnvironmentStatus, BrowserHostConfig,
    BrowserInstanceState, BrowserMode, binding_from_candidate, cleanup_ephemeral_profile,
    cleanup_managed_profile, cleanup_stale_ephemeral, cleanup_stale_managed,
    cleanup_temporary_profile, compare_versions, create_ephemeral_profile, create_managed_profile,
    environment_id_valid, is_child_scope, managed_profile_marker_matches, prepare_profile_dir,
    remove_managed_profile_data, remove_tree_without_following_symlinks,
};
pub use error::{BrowserError, BrowserResult};
pub use platform::{ApplicationInfo, DiscoveryInput, OsApplication, inspect_application_path};
pub use session::Browser;
pub use types::{
    ActionOutcome, BrowserCapabilityCandidate, BrowserCapabilityFact, BrowserProduct,
    BrowserSessionId, BrowserSnapshot, BrowserStatus, ConsoleEntry, InspectKind, InspectReport,
    NetworkEntry, ProductSource, SelectedProduct, SelectedTarget, TabId, TabInfo,
};
pub use verify::{
    BrowserCapabilities, BrowserIdentity, CapabilityFact, CapabilityState, IdentityTrust,
    SignatureInfo, SignatureState, VerificationFact, VerificationFailure, VerificationFailureKind,
    VerificationResult, VerificationState,
};
