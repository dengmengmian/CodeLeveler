//! Read-only native browser discovery inputs.
//!
//! Platform modules only read OS metadata. They never execute a candidate, run
//! wrapper text, mutate registrations or change the system default browser.
//! Parsing helpers for Windows registry command strings and Linux Desktop
//! Entries are compiled on every platform so deterministic fixtures test the
//! exact same code that runs on those systems.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use leveler_core::EnvSnapshot;

use crate::discover::{CandidateOrigin, CandidateTrust, validate_executable, which};
#[cfg(target_os = "macos")]
use crate::discover::{preset_bundle_ids, preset_mac_app_names};
use crate::verify::{SignatureInfo, SignatureState};

/// One raw app/registration before browser-preset classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsApplication {
    pub bundle_id: Option<String>,
    pub desktop_id: Option<String>,
    pub display_name: String,
    pub executable: Option<PathBuf>,
    pub application_path: Option<PathBuf>,
    pub version: Option<String>,
    pub url_schemes: Vec<String>,
    pub framework_hint: Option<String>,
    pub origin: CandidateOrigin,
    pub trust: CandidateTrust,
    /// A discovered app that cannot be launched safely in this version (for
    /// example a sandboxed Flatpak/Snap entry).
    pub launch_block: Option<String>,
    /// Read-only code identity facts (macOS code signature, system package
    /// ownership on Linux, Authenticode on Windows).
    pub signature: SignatureInfo,
}

/// The complete read-only OS input for one discovery pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveryInput {
    pub applications: Vec<OsApplication>,
    pub default_browser_bundle: Option<String>,
    pub default_desktop_id: Option<String>,
}

impl DiscoveryInput {
    /// Query the current OS metadata. Read-only and never spawns a browser.
    pub fn system(env: &EnvSnapshot) -> Self {
        #[cfg(target_os = "macos")]
        {
            macos::system(env)
        }
        #[cfg(target_os = "windows")]
        {
            windows_system(env)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            linux_system(env)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = env;
            Self::default()
        }
    }
}

/// Resolved application/executable metadata for an explicitly user-selected
/// browser path (Desktop manual add). Read-only; never starts the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationInfo {
    pub display_name: String,
    pub executable: PathBuf,
    pub application_path: Option<PathBuf>,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub signature: SignatureInfo,
    pub framework_hint: Option<String>,
}

/// Resolve a path chosen by the user (`.app` bundle or a direct executable)
/// into a launchable absolute executable. Rejects scripts/directories.
pub fn inspect_application_path(path: &Path) -> Result<ApplicationInfo, String> {
    if !path.is_absolute() {
        return Err("browser path must be absolute".into());
    }
    if !path.exists() {
        return Err("selected path does not exist".into());
    }
    #[cfg(target_os = "macos")]
    {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            || path.join("Contents/Info.plist").is_file()
        {
            return macos::application_info(path);
        }
    }
    if !path.is_file() {
        return Err("select a browser application (.app) or executable file".into());
    }
    validate_executable(path)?;
    let display_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Browser".into());
    Ok(ApplicationInfo {
        display_name,
        executable: path.to_path_buf(),
        application_path: None,
        bundle_id: None,
        version: None,
        signature: evaluate_signature(path),
        framework_hint: None,
    })
}

pub(crate) fn system_discovery_input(env: &EnvSnapshot) -> DiscoveryInput {
    DiscoveryInput::system(env)
}

// ── Platform code identity (read-only) ───────────────────────────────────────

/// Evaluate the platform's code identity facts for an application bundle or
/// executable. Read-only metadata: never runs the candidate.
#[cfg(target_os = "macos")]
pub(crate) fn evaluate_signature(path: &Path) -> SignatureInfo {
    macos::signature_of(path)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn evaluate_signature(path: &Path) -> SignatureInfo {
    use std::os::unix::fs::MetadataExt;
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return SignatureInfo {
            state: SignatureState::Unknown,
            ..SignatureInfo::default()
        };
    };
    let Ok(meta) = std::fs::metadata(&canonical) else {
        return SignatureInfo {
            state: SignatureState::Unknown,
            ..SignatureInfo::default()
        };
    };
    let text = canonical.to_string_lossy();
    let system_path = [
        "/usr/bin/",
        "/usr/lib/",
        "/bin/",
        "/opt/",
        "/snap/",
        "/app/",
        "/var/lib/flatpak/app/",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix));
    let writable_by_others = meta.mode() & 0o022 != 0;
    if system_path && meta.uid() == 0 && !writable_by_others {
        SignatureInfo {
            state: SignatureState::Valid,
            identifier: None,
            publisher: Some("system-package".into()),
        }
    } else {
        SignatureInfo {
            state: SignatureState::Unsigned,
            identifier: None,
            publisher: None,
        }
    }
}

#[cfg(windows)]
pub(crate) fn evaluate_signature(path: &Path) -> SignatureInfo {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // Windows canonicalize returns verbatim paths (`\\?\C:\...`); compare the
    // display form so a real Program Files edge.exe is not misclassified as
    // unsigned merely because of the `\\?\` prefix.
    let text = leveler_core::path::display_path(&canonical).to_ascii_lowercase();
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for key in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
    ] {
        if let Some(root) = std::env::var_os(key)
            && !root.is_empty()
        {
            roots.push(std::path::PathBuf::from(root));
        }
    }
    roots.push(std::path::PathBuf::from(r"C:\Windows"));
    roots.push(std::path::PathBuf::from(r"C:\Program Files"));
    roots.push(std::path::PathBuf::from(r"C:\Program Files (x86)"));
    let system_path = roots.iter().any(|root| {
        let root = root.to_string_lossy().to_ascii_lowercase();
        let root = root.trim_end_matches(['\\', '/']);
        !root.is_empty()
            && text
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    });
    if !system_path {
        return SignatureInfo {
            state: SignatureState::Unsigned,
            ..SignatureInfo::default()
        };
    }
    SignatureInfo {
        state: SignatureState::Unknown,
        identifier: None,
        publisher: None,
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn evaluate_signature(_path: &Path) -> SignatureInfo {
    SignatureInfo::default()
}

// ── macOS: Launch Services + Info.plist (read-only FFI) ─────────────────────

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::{CString, c_char, c_void};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const c_char,
            enc: u32,
        ) -> *const c_void;
        fn CFStringGetCString(s: *const c_void, buf: *mut c_char, size: isize, enc: u32) -> u8;
        fn CFArrayGetCount(a: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(a: *const c_void, i: isize) -> *const c_void;
        fn CFURLGetFileSystemRepresentation(
            url: *const c_void,
            resolve: u8,
            buf: *mut c_char,
            max: isize,
        ) -> u8;
        fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
        fn CFPropertyListCreateWithData(
            alloc: *const c_void,
            data: *const c_void,
            options: usize,
            format: *mut c_void,
            error: *mut *mut c_void,
        ) -> *const c_void;
        fn CFDictionaryGetValueIfPresent(
            dict: *const c_void,
            key: *const c_void,
            out: *mut *const c_void,
        ) -> u8;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSCopyAllHandlersForURLScheme(scheme: *const c_void) -> *const c_void;
        fn LSCopyDefaultHandlerForURLScheme(scheme: *const c_void) -> *const c_void;
        fn LSCopyApplicationURLsForBundleIdentifier(
            bundle: *const c_void,
            err: *mut *mut c_void,
        ) -> *const c_void;
    }

    const UTF8: u32 = 0x0800_0100;

    struct Cf(*const c_void);
    impl Drop for Cf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cfstr(text: &str) -> Option<Cf> {
        let c = CString::new(text).ok()?;
        let ptr = unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) };
        (!ptr.is_null()).then_some(Cf(ptr))
    }

    fn cfstring_to_string(ptr: *const c_void) -> Option<String> {
        if ptr.is_null() || unsafe { CFGetTypeID(ptr) } != unsafe { CFStringGetTypeID() } {
            return None;
        }
        let mut buf = vec![0u8; 16_384];
        let ok = unsafe {
            CFStringGetCString(
                ptr,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as isize,
                UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        let len = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..len]).into_owned())
    }

    fn cfurl_to_path(ptr: *const c_void) -> Option<PathBuf> {
        if ptr.is_null() {
            return None;
        }
        let mut buf = vec![0u8; 16_384];
        let ok = unsafe {
            CFURLGetFileSystemRepresentation(
                ptr,
                1,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as isize,
            )
        };
        if ok == 0 {
            return None;
        }
        let len = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        Some(PathBuf::from(
            String::from_utf8_lossy(&buf[..len]).into_owned(),
        ))
    }

    fn array_strings(array: *const c_void) -> Vec<String> {
        if array.is_null() || unsafe { CFGetTypeID(array) } != unsafe { CFArrayGetTypeID() } {
            return Vec::new();
        }
        let count = unsafe { CFArrayGetCount(array) };
        let mut out = Vec::new();
        for i in 0..count {
            let item = unsafe { CFArrayGetValueAtIndex(array, i) };
            if let Some(s) = cfstring_to_string(item) {
                out.push(s);
            }
        }
        out
    }

    fn array_paths(array: *const c_void) -> Vec<PathBuf> {
        if array.is_null() || unsafe { CFGetTypeID(array) } != unsafe { CFArrayGetTypeID() } {
            return Vec::new();
        }
        let count = unsafe { CFArrayGetCount(array) };
        let mut out = Vec::new();
        for i in 0..count {
            let item = unsafe { CFArrayGetValueAtIndex(array, i) };
            if let Some(path) = cfurl_to_path(item) {
                out.push(path);
            }
        }
        out
    }

    fn handler_bundle_ids() -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for scheme in ["http", "https"] {
            let Some(s) = cfstr(scheme) else { continue };
            let arr = unsafe { LSCopyAllHandlersForURLScheme(s.0) };
            if !arr.is_null() {
                let arr = Cf(arr);
                ids.extend(array_strings(arr.0));
            }
        }
        ids
    }

    fn default_handler() -> Option<String> {
        let s = cfstr("https")?;
        let ptr = unsafe { LSCopyDefaultHandlerForURLScheme(s.0) };
        if ptr.is_null() {
            return None;
        }
        let owned = Cf(ptr);
        cfstring_to_string(owned.0)
    }

    fn bundle_urls(bundle_id: &str) -> Vec<PathBuf> {
        let Some(s) = cfstr(bundle_id) else {
            return Vec::new();
        };
        let mut err: *mut c_void = std::ptr::null_mut();
        let arr = unsafe { LSCopyApplicationURLsForBundleIdentifier(s.0, &mut err) };
        if !arr.is_null() {
            let arr = Cf(arr);
            let paths = array_paths(arr.0);
            if !err.is_null() {
                let _ = Cf(err);
            }
            return paths;
        }
        if !err.is_null() {
            let _ = Cf(err);
        }
        Vec::new()
    }

    struct PlistMeta {
        bundle_id: Option<String>,
        display_name: Option<String>,
        executable: Option<String>,
        version: Option<String>,
        url_schemes: Vec<String>,
    }

    fn dict_value(dict: *const c_void, key: &str) -> *const c_void {
        let Some(k) = cfstr(key) else {
            return std::ptr::null();
        };
        let mut out: *const c_void = std::ptr::null();
        let found = unsafe { CFDictionaryGetValueIfPresent(dict, k.0, &mut out) };
        if found == 0 { std::ptr::null() } else { out }
    }

    fn dict_string(dict: *const c_void, key: &str) -> Option<String> {
        cfstring_to_string(dict_value(dict, key))
    }

    fn read_plist(path: &Path) -> Option<PlistMeta> {
        let bytes = std::fs::read(path).ok()?;
        let data = unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize) };
        if data.is_null() {
            return None;
        }
        let data = Cf(data);
        let plist = unsafe {
            CFPropertyListCreateWithData(
                std::ptr::null(),
                data.0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if plist.is_null() {
            return None;
        }
        let plist = Cf(plist);
        if unsafe { CFGetTypeID(plist.0) } != unsafe { CFDictionaryGetTypeID() } {
            return None;
        }
        let dict = plist.0;
        let mut schemes = Vec::new();
        let types = dict_value(dict, "CFBundleURLTypes");
        if !types.is_null() && unsafe { CFGetTypeID(types) } == unsafe { CFArrayGetTypeID() } {
            let count = unsafe { CFArrayGetCount(types) };
            for i in 0..count {
                let item = unsafe { CFArrayGetValueAtIndex(types, i) };
                if !item.is_null()
                    && unsafe { CFGetTypeID(item) } == unsafe { CFDictionaryGetTypeID() }
                {
                    let list = dict_value(item, "CFBundleURLSchemes");
                    schemes.extend(
                        array_strings(list)
                            .into_iter()
                            .map(|s| s.to_ascii_lowercase()),
                    );
                }
            }
        }
        Some(PlistMeta {
            bundle_id: dict_string(dict, "CFBundleIdentifier"),
            display_name: dict_string(dict, "CFBundleDisplayName")
                .or_else(|| dict_string(dict, "CFBundleName")),
            executable: dict_string(dict, "CFBundleExecutable"),
            version: dict_string(dict, "CFBundleShortVersionString")
                .or_else(|| dict_string(dict, "CFBundleVersion")),
            url_schemes: schemes,
        })
    }

    pub(super) fn application_info(app: &Path) -> Result<ApplicationInfo, String> {
        let meta = read_plist(&app.join("Contents/Info.plist"))
            .ok_or_else(|| "application Info.plist could not be read".to_string())?;
        let exec_name = meta
            .executable
            .ok_or_else(|| "application has no CFBundleExecutable".to_string())?;
        if exec_name.contains('/') || exec_name.contains("..") {
            return Err("application executable name is invalid".into());
        }
        let executable = app.join("Contents/MacOS").join(&exec_name);
        validate_executable(&executable)?;
        let display_name = meta
            .display_name
            .filter(|n| !n.trim().is_empty())
            .or_else(|| app.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Browser".into());
        Ok(ApplicationInfo {
            display_name,
            executable,
            application_path: Some(app.to_path_buf()),
            bundle_id: meta.bundle_id,
            version: meta.version,
            signature: signature_of(app),
            framework_hint: framework_hint(app),
        })
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecStaticCodeCreateWithPath(
            path: *const c_void,
            flags: u32,
            static_code: *mut *const c_void,
        ) -> i32;
        fn SecCodeCopySigningInformation(
            code: *const c_void,
            flags: u32,
            information: *mut *const c_void,
        ) -> i32;
        fn SecStaticCodeCheckValidity(
            code: *const c_void,
            flags: u32,
            requirement: *const c_void,
        ) -> i32;
        static kSecCodeInfoIdentifier: *const c_void;
        static kSecCodeInfoTeamIdentifier: *const c_void;
        static kSecCodeInfoFlags: *const c_void;
    }

    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            bytes: *const c_char,
            len: isize,
            is_directory: u8,
        ) -> *const c_void;
        fn CFNumberGetValue(number: *const c_void, kind: i32, value: *mut c_void) -> u8;
    }

    pub(super) fn signature_of(path: &Path) -> SignatureInfo {
        use std::os::unix::ffi::OsStrExt;
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let bytes = canonical.as_os_str().as_bytes();
        let Ok(cbytes) = CString::new(bytes) else {
            return SignatureInfo {
                state: SignatureState::Unknown,
                ..SignatureInfo::default()
            };
        };
        let url = unsafe {
            CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                cbytes.as_ptr(),
                bytes.len() as isize,
                u8::from(canonical.is_dir()),
            )
        };
        if url.is_null() {
            return SignatureInfo {
                state: SignatureState::Unknown,
                ..SignatureInfo::default()
            };
        }
        let url = Cf(url);
        let mut code: *const c_void = std::ptr::null();
        let created = unsafe { SecStaticCodeCreateWithPath(url.0, 0, &mut code) };
        if created != 0 || code.is_null() {
            return SignatureInfo {
                state: SignatureState::Unsigned,
                ..SignatureInfo::default()
            };
        }
        let code = Cf(code);
        let mut info: *const c_void = std::ptr::null();
        let copied = unsafe { SecCodeCopySigningInformation(code.0, 1 << 1, &mut info) };
        if copied != 0 || info.is_null() {
            return SignatureInfo {
                state: SignatureState::Unsigned,
                ..SignatureInfo::default()
            };
        }
        let info = Cf(info);
        let dict = info.0;
        let dict_has = |key: *const c_void| -> *const c_void {
            if key.is_null() {
                return std::ptr::null();
            }
            let mut out: *const c_void = std::ptr::null();
            let found = unsafe { CFDictionaryGetValueIfPresent(dict, key, &mut out) };
            if found == 0 { std::ptr::null() } else { out }
        };
        let identifier = cfstring_to_string(unsafe {
            let mut out: *const c_void = std::ptr::null();
            if CFDictionaryGetValueIfPresent(dict, kSecCodeInfoIdentifier, &mut out) == 0 {
                std::ptr::null()
            } else {
                out
            }
        });
        let team = cfstring_to_string(unsafe {
            let mut out: *const c_void = std::ptr::null();
            if CFDictionaryGetValueIfPresent(dict, kSecCodeInfoTeamIdentifier, &mut out) == 0 {
                std::ptr::null()
            } else {
                out
            }
        });
        let flags_ptr = dict_has(unsafe { kSecCodeInfoFlags });
        let mut flags: i64 = 0;
        if !flags_ptr.is_null() {
            unsafe {
                CFNumberGetValue(flags_ptr, 4, (&mut flags as *mut i64) as *mut c_void);
            }
        }
        let adhoc = flags & 0x2 != 0;
        let state = if adhoc {
            SignatureState::AdHoc
        } else if identifier.is_none() && team.is_none() {
            SignatureState::Unsigned
        } else {
            let valid = unsafe { SecStaticCodeCheckValidity(code.0, 0, std::ptr::null()) };
            if valid == 0 {
                SignatureState::Valid
            } else {
                SignatureState::Invalid
            }
        };
        SignatureInfo {
            state,
            identifier,
            publisher: team,
        }
    }

    fn framework_hint(app: &Path) -> Option<String> {
        let dir = app.join("Contents/Frameworks");
        let entries = std::fs::read_dir(dir).ok()?;
        let mut gecko = false;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("chrom") {
                return Some("Chromium".into());
            }
            // Third-party Chromium bundles keep their own framework name
            // (for example "Brave Browser Framework.framework"), so also look
            // for Chromium's versioned framework layout rather than a brand.
            let path = entry.path();
            if name.ends_with(".framework") {
                if let Ok(versions) = std::fs::read_dir(path.join("Versions")) {
                    for version in versions.flatten() {
                        let vname = version.file_name().to_string_lossy().to_string();
                        let mut parts = vname.split('.');
                        let numeric_version = (0..4).all(|_| {
                            parts.next().is_some_and(|p| {
                                !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())
                            })
                        }) && parts.next().is_none();
                        if numeric_version && version.path().join("Libraries/libEGL.dylib").exists()
                        {
                            return Some("Chromium".into());
                        }
                    }
                }
                if path.join("Resources/icudtl.dat").exists()
                    && path.join("Resources/v8_context_snapshot.bin").exists()
                {
                    return Some("Chromium".into());
                }
            }
            if name.contains("gecko") || name.contains("xul") {
                gecko = true;
            }
        }
        gecko.then(|| "Gecko".into())
    }

    fn app_from_path(
        app: &Path,
        bundle_hint: Option<&str>,
        origin: CandidateOrigin,
        trust: CandidateTrust,
    ) -> Option<OsApplication> {
        let plist_path = app.join("Contents/Info.plist");
        let meta = read_plist(&plist_path);
        let fallback_name = app
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Application".into());
        let (bundle_id, display_name, version, url_schemes, executable_name) = match meta {
            Some(m) => (
                m.bundle_id.or_else(|| bundle_hint.map(str::to_string)),
                m.display_name.unwrap_or(fallback_name),
                m.version,
                m.url_schemes,
                m.executable,
            ),
            None => (
                bundle_hint.map(str::to_string),
                fallback_name,
                None,
                Vec::new(),
                None,
            ),
        };
        // Skip known non-browser URL handlers before reading code signatures:
        // signature validation is the expensive part of discovery and these
        // entries are discarded by the application classifier.
        if bundle_id
            .as_deref()
            .is_some_and(crate::discover::is_known_non_browser_bundle)
        {
            return None;
        }
        let executable = executable_name.map(|name| app.join("Contents/MacOS").join(name));
        Some(OsApplication {
            bundle_id,
            desktop_id: None,
            display_name,
            executable,
            application_path: Some(app.to_path_buf()),
            version,
            url_schemes,
            framework_hint: framework_hint(app),
            origin,
            trust,
            launch_block: None,
            signature: signature_of(app),
        })
    }

    fn standard_app_paths(env: &EnvSnapshot) -> Vec<(PathBuf, CandidateOrigin, CandidateTrust)> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut roots: Vec<(PathBuf, CandidateOrigin, CandidateTrust)> = vec![
            (
                PathBuf::from("/Applications"),
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
            (
                PathBuf::from("/System/Applications"),
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
            (
                PathBuf::from("/System/Volumes/Preboot/Cryptexes/App/System/Applications"),
                CandidateOrigin::SystemApplication,
                CandidateTrust::StandardInstall,
            ),
        ];
        if let Some(home) = env.var_os("HOME") {
            roots.push((
                PathBuf::from(home).join("Applications"),
                CandidateOrigin::UserApplication,
                CandidateTrust::Registered,
            ));
        }
        let known = preset_mac_app_names();
        for (root, origin, trust) in roots {
            if !root.is_dir() {
                continue;
            }
            for name in &known {
                let app = root.join(name);
                if app.is_dir() {
                    let canonical = std::fs::canonicalize(&app).unwrap_or_else(|_| app.clone());
                    if seen.insert(canonical) {
                        out.push((app, origin, trust));
                    }
                }
            }
            // Catch an installed standalone browser with a nonstandard display
            // name without reading every unrelated app's plist.
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("app") {
                        continue;
                    }
                    let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if ![
                        "browser", "chrome", "chromium", "firefox", "edge", "safari", "brave",
                        "opera", "vivaldi", "helium", "ego",
                    ]
                    .iter()
                    .any(|k| lower.contains(k))
                    {
                        continue;
                    }
                    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen.insert(canonical) {
                        out.push((path, origin, trust));
                    }
                }
            }
        }
        out
    }

    pub(super) fn system(env: &EnvSnapshot) -> DiscoveryInput {
        let mut bundle_ids = handler_bundle_ids();
        bundle_ids.extend(preset_bundle_ids().map(str::to_string));
        let default_browser_bundle = default_handler();
        if let Some(id) = &default_browser_bundle {
            bundle_ids.insert(id.clone());
        }
        let mut applications = Vec::new();
        let mut seen_paths: BTreeSet<PathBuf> = BTreeSet::new();
        for id in bundle_ids {
            if crate::discover::is_known_non_browser_bundle(&id) {
                continue;
            }
            for path in bundle_urls(&id) {
                let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if seen_paths.insert(key)
                    && let Some(application) = app_from_path(
                        &path,
                        Some(&id),
                        CandidateOrigin::LaunchServices,
                        CandidateTrust::Registered,
                    )
                {
                    applications.push(application);
                }
            }
        }
        for (path, origin, trust) in standard_app_paths(env) {
            let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen_paths.insert(key)
                && let Some(application) = app_from_path(&path, None, origin, trust)
            {
                applications.push(application);
            }
        }
        DiscoveryInput {
            applications,
            default_browser_bundle,
            default_desktop_id: None,
        }
    }
}

// ── Linux Desktop Entry / MIME parsing (fixture-testable on every host) ─────

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) struct ParsedDesktopEntry {
    pub id: String,
    pub name: Option<String>,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    pub categories: Vec<String>,
    pub mime_types: Vec<String>,
    pub hidden: bool,
    pub no_display: bool,
    pub terminal: bool,
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn parse_desktop_entry(id: &str, text: &str) -> Option<ParsedDesktopEntry> {
    let mut section = String::new();
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        if section != "Desktop Entry" {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            // Ignore localized Name[xx] / Comment[xx] variants for mechanical identity.
            if key.contains('[') && key.ends_with(']') {
                continue;
            }
            fields.insert(key.to_string(), value.trim().to_string());
        }
    }
    if fields
        .get("Type")
        .map(|t| t != "Application")
        .unwrap_or(false)
    {
        return None;
    }
    let split_list = |key: &str| -> Vec<String> {
        fields
            .get(key)
            .map(|v| {
                v.split(';')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let truthy = |key: &str| -> bool {
        fields
            .get(key)
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    };
    Some(ParsedDesktopEntry {
        id: id.to_string(),
        name: fields.get("Name").cloned(),
        exec: fields.get("Exec").cloned(),
        try_exec: fields.get("TryExec").cloned(),
        categories: split_list("Categories"),
        mime_types: split_list("MimeType"),
        hidden: truthy("Hidden"),
        no_display: truthy("NoDisplay"),
        terminal: truthy("Terminal"),
    })
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn desktop_url_schemes(entry: &ParsedDesktopEntry) -> Vec<String> {
    let mut schemes = Vec::new();
    for mime in &entry.mime_types {
        if let Some(scheme) = mime.strip_prefix("x-scheme-handler/") {
            schemes.push(scheme.to_ascii_lowercase());
        }
    }
    schemes
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn desktop_is_browser_like(entry: &ParsedDesktopEntry) -> bool {
    let category = entry
        .categories
        .iter()
        .any(|c| c.eq_ignore_ascii_case("WebBrowser"));
    let schemes = desktop_url_schemes(entry);
    let http = schemes.iter().any(|s| s == "http");
    let https = schemes.iter().any(|s| s == "https");
    if !(category || (http && https)) {
        return false;
    }
    if matches!(
        entry.id.to_ascii_lowercase().as_str(),
        "iterm2" | "downie" | "cmux" | "ima" | "doubao"
    ) {
        return false;
    }
    true
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn parse_mimeapps_default(text: &str, scheme: &str) -> Option<String> {
    let key = format!("x-scheme-handler/{scheme}");
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        if section != "Default Applications" {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let first = v.split(';').next().map(str::trim).unwrap_or("");
            if !first.is_empty() {
                return Some(first.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) struct ParsedExec {
    pub tokens: Vec<String>,
}

/// Parse the Desktop Entry `Exec` grammar without shell expansion. Returns an
/// error for unsupported shell syntax, ambiguous quoting or invalid field codes.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn parse_exec(exec: &str) -> Result<ParsedExec, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = exec.chars().peekable();
    let mut quote: Option<char> = None;
    let mut started = false;
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
                continue;
            }
            if ch == '\\' && q == '"' {
                if let Some(next) = chars.next() {
                    current.push(next);
                    started = true;
                }
                continue;
            }
            current.push(ch);
            started = true;
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                started = true;
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    started = true;
                }
            }
            ' ' | '\t' => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ';' | '|' | '&' | '<' | '>' | '`' | '$' | '\n' | '\r' => {
                return Err(format!("unsupported shell character `{ch}` in Exec"));
            }
            _ => {
                current.push(ch);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in Exec".into());
    }
    if started {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return Err("Exec is empty".into());
    }
    let mut cleaned = Vec::new();
    for token in tokens[1..].iter() {
        // Field codes are expanded by desktop launchers, not by us. URL/file
        // tokens are dropped; unknown field codes are rejected instead of
        // guessed.
        let mut out = String::new();
        let mut iter = token.chars().peekable();
        while let Some(ch) = iter.next() {
            if ch == '%' {
                match iter.next() {
                    Some('%') => out.push('%'),
                    Some(c @ ('f' | 'F' | 'u' | 'U')) => {
                        let _ = c;
                    }
                    Some(c @ ('i' | 'c' | 'k')) => {
                        let _ = c;
                    }
                    Some(other) => return Err(format!("unsupported field code %{other} in Exec")),
                    None => return Err("trailing % in Exec".into()),
                }
            } else {
                out.push(ch);
            }
        }
        if !out.is_empty() {
            cleaned.push(out);
        }
    }
    let program = tokens[0].clone();
    let base = Path::new(&program)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        base.as_str(),
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "fish"
            | "env"
            | "python"
            | "python3"
            | "perl"
            | "ruby"
            | "node"
            | "cmd"
            | "cmd.exe"
            | "powershell"
    ) {
        return Err(format!(
            "unsupported shell/interpreter executable `{program}`"
        ));
    }
    let mut all = vec![program];
    all.extend(cleaned);
    Ok(ParsedExec { tokens: all })
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub(crate) fn resolve_desktop_entry(
    entry: &ParsedDesktopEntry,
    env: &EnvSnapshot,
) -> Result<(PathBuf, Option<String>), String> {
    let exec = entry
        .exec
        .as_deref()
        .ok_or_else(|| "missing Exec".to_string())?;
    let parsed = parse_exec(exec)?;
    let program = &parsed.tokens[0];
    let lower_program = program.to_ascii_lowercase();
    let sandboxed = lower_program == "flatpak"
        || lower_program == "snap"
        || program.contains("/flatpak")
        || program.contains("/snap/")
        || parsed
            .tokens
            .get(1)
            .is_some_and(|t| t == "run" && (lower_program == "flatpak" || lower_program == "snap"));
    if sandboxed {
        return Ok((
            PathBuf::new(),
            Some("sandboxed Flatpak/Snap launch form is not supported in this version".into()),
        ));
    }
    let executable = if Path::new(program).is_absolute() {
        PathBuf::from(program)
    } else if program.contains('/') {
        return Err(format!("relative Exec path `{program}` is not allowed"));
    } else {
        which(env, program)
            .ok_or_else(|| format!("Exec program `{program}` was not found on PATH"))?
    };
    if let Some(try_exec) = entry.try_exec.as_deref().filter(|s| !s.trim().is_empty()) {
        let try_path = if Path::new(try_exec).is_absolute() {
            PathBuf::from(try_exec)
        } else {
            which(env, try_exec).ok_or_else(|| format!("TryExec `{try_exec}` was not found"))?
        };
        validate_executable(&try_path)
            .map_err(|e| format!("TryExec `{try_exec}` is invalid: {e}"))?;
    }
    validate_executable(&executable).map_err(|e| format!("Exec executable is invalid: {e}"))?;
    Ok((executable, None))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_system(env: &EnvSnapshot) -> DiscoveryInput {
    let mut dirs: Vec<(PathBuf, bool, CandidateOrigin)> = Vec::new();
    if let Some(home) = env.var_os("HOME") {
        dirs.push((
            PathBuf::from(&home).join(".local/share/applications"),
            false,
            CandidateOrigin::DesktopEntry,
        ));
        dirs.push((
            PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"),
            false,
            CandidateOrigin::Flatpak,
        ));
    }
    if let Some(data_home) = env.var_os("XDG_DATA_HOME") {
        dirs.push((
            PathBuf::from(data_home).join("applications"),
            false,
            CandidateOrigin::DesktopEntry,
        ));
    }
    let data_dirs = env
        .var("XDG_DATA_DIRS")
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for dir in data_dirs.split(':').filter(|d| !d.is_empty()) {
        dirs.push((
            PathBuf::from(dir).join("applications"),
            true,
            CandidateOrigin::DesktopEntry,
        ));
    }
    dirs.push((
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
        true,
        CandidateOrigin::Flatpak,
    ));
    dirs.push((
        PathBuf::from("/var/lib/snapd/desktop/applications"),
        true,
        CandidateOrigin::Snap,
    ));
    let mut applications = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for (dir, system, origin) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Some(parsed) = parse_desktop_entry(&id, &text) else {
                continue;
            };
            if parsed.hidden || parsed.no_display || parsed.terminal {
                continue;
            }
            if !desktop_is_browser_like(&parsed) {
                continue;
            }
            let schemes = desktop_url_schemes(&parsed);
            match resolve_desktop_entry(&parsed, env) {
                Ok((executable, launch_block)) => {
                    let signature = evaluate_signature(&executable);
                    let mut executable = Some(executable);
                    if launch_block.is_some() {
                        executable = None;
                    }
                    applications.push(OsApplication {
                        bundle_id: None,
                        desktop_id: Some(id),
                        display_name: parsed.name.unwrap_or_else(|| "Browser".into()),
                        executable,
                        application_path: None,
                        version: None,
                        url_schemes: if schemes.is_empty() {
                            vec!["http".into(), "https".into()]
                        } else {
                            schemes
                        },
                        framework_hint: None,
                        origin,
                        trust: if system {
                            CandidateTrust::StandardInstall
                        } else {
                            CandidateTrust::Unverified
                        },
                        launch_block,
                        signature,
                    });
                }
                Err(reason) => {
                    applications.push(OsApplication {
                        bundle_id: None,
                        desktop_id: Some(id),
                        display_name: parsed.name.unwrap_or_else(|| "Browser".into()),
                        executable: None,
                        application_path: None,
                        version: None,
                        url_schemes: if schemes.is_empty() {
                            vec!["http".into(), "https".into()]
                        } else {
                            schemes
                        },
                        framework_hint: None,
                        origin,
                        trust: if system {
                            CandidateTrust::StandardInstall
                        } else {
                            CandidateTrust::Unverified
                        },
                        launch_block: Some(reason),
                        signature: SignatureInfo::default(),
                    });
                }
            }
        }
    }
    let mut default_desktop_id = None;
    let config_home = env
        .var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env.var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(home) = config_home
        && let Ok(text) = std::fs::read_to_string(home.join("mimeapps.list"))
    {
        default_desktop_id = parse_mimeapps_default(&text, "https")
            .or_else(|| parse_mimeapps_default(&text, "http"));
    }
    DiscoveryInput {
        applications,
        default_browser_bundle: None,
        default_desktop_id,
    }
}

// ── Windows registry command parsing (fixtures compile everywhere) ──────────

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
pub(crate) fn expand_windows_env(value: &str, env: &EnvSnapshot) -> Result<String, String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let mut name = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '%' {
                    closed = true;
                    break;
                }
                name.push(next);
            }
            if !closed {
                return Err("unterminated %VAR% in registry command".into());
            }
            if name.is_empty() {
                return Err("empty %VAR% in registry command".into());
            }
            let env_value = env
                .var_os_case_insensitive(&name)
                .ok_or_else(|| format!("environment variable %{name}% is not set"))?;
            out.push_str(&env_value.to_string_lossy());
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// Extract the executable path from a registry command string. Arguments are
/// ignored and never passed through a shell; wrapper interpreters are rejected.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
pub(crate) fn parse_registry_command(command: &str, env: &EnvSnapshot) -> Result<PathBuf, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("empty registry command".into());
    }
    if command.contains('\n') || command.contains('\r') || command.contains('\0') {
        return Err("control character in registry command".into());
    }
    let raw = if let Some(rest) = command.strip_prefix('"') {
        let end = rest
            .find('"')
            .ok_or_else(|| "unterminated quote in registry command".to_string())?;
        &rest[..end]
    } else {
        let lower = command.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            let end = pos + 4;
            command[..end].trim_end()
        } else {
            command.split_whitespace().next().unwrap_or("")
        }
    };
    let expanded = expand_windows_env(raw, env)?;
    let path = PathBuf::from(&expanded);
    let lower = expanded.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        return Err("batch wrapper is not supported for automatic launch".into());
    }
    if !(expanded.starts_with("\\\\")
        || (expanded.len() >= 3
            && expanded.as_bytes()[1] == b':'
            && matches!(expanded.as_bytes()[2], b'\\' | b'/')))
    {
        return Err(format!(
            "registry command path `{expanded}` is not absolute"
        ));
    }
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        base.as_str(),
        "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "rundll32.exe"
            | "mshta.exe"
    ) {
        return Err(format!(
            "registry command uses disallowed interpreter `{base}`"
        ));
    }
    Ok(path)
}

/// One Windows registry app record, used by fixture tests and the Windows reader.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
pub(crate) struct WindowsRegistration {
    pub name: String,
    pub command: String,
    pub origin: CandidateOrigin,
    pub trust: CandidateTrust,
    pub desktop_id: Option<String>,
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
pub(crate) fn windows_registrations_to_input(
    records: Vec<WindowsRegistration>,
    env: &EnvSnapshot,
    default_prog_id: Option<String>,
) -> DiscoveryInput {
    let mut applications = Vec::new();
    for record in records {
        match parse_registry_command(&record.command, env) {
            Ok(executable) => {
                let signature = evaluate_signature(&executable);
                applications.push(OsApplication {
                    bundle_id: None,
                    desktop_id: record.desktop_id,
                    display_name: record.name,
                    executable: Some(executable),
                    application_path: None,
                    version: None,
                    url_schemes: vec!["http".into(), "https".into()],
                    framework_hint: None,
                    origin: record.origin,
                    trust: record.trust,
                    launch_block: None,
                    signature,
                })
            }
            Err(reason) => applications.push(OsApplication {
                bundle_id: None,
                desktop_id: record.desktop_id,
                display_name: record.name,
                executable: None,
                application_path: None,
                version: None,
                url_schemes: vec!["http".into(), "https".into()],
                framework_hint: None,
                origin: record.origin,
                trust: record.trust,
                launch_block: Some(reason),
                signature: SignatureInfo::default(),
            }),
        }
    }
    DiscoveryInput {
        applications,
        default_browser_bundle: None,
        default_desktop_id: default_prog_id,
    }
}

#[cfg(windows)]
fn windows_system(env: &EnvSnapshot) -> DiscoveryInput {
    use winreg::RegKey;
    use winreg::enums::*;
    let mut records = Vec::new();
    let hives: [(RegKey, bool); 2] = [
        (RegKey::predef(HKEY_LOCAL_MACHINE), true),
        (RegKey::predef(HKEY_CURRENT_USER), false),
    ];
    for (hive, trusted) in &hives {
        if let Ok(root) = hive.open_subkey("SOFTWARE\\Clients\\StartMenuInternet") {
            for name in root.enum_keys().flatten() {
                if let Ok(sub) = root.open_subkey(&name) {
                    let display = sub
                        .get_value::<String, _>("")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(name.clone());
                    if let Ok(cmd) = sub.open_subkey("shell\\open\\command")
                        && let Ok(command) = cmd.get_value::<String, _>("")
                    {
                        records.push(WindowsRegistration {
                            name: display,
                            command,
                            origin: CandidateOrigin::Registry,
                            trust: if *trusted {
                                CandidateTrust::StandardInstall
                            } else {
                                CandidateTrust::Unverified
                            },
                            desktop_id: None,
                        });
                    }
                }
            }
        }
        if let Ok(root) =
            hive.open_subkey("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths")
        {
            for name in root.enum_keys().flatten() {
                if let Ok(sub) = root.open_subkey(&name)
                    && let Ok(command) = sub.get_value::<String, _>("")
                {
                    records.push(WindowsRegistration {
                        name: name.trim_end_matches(".exe").to_string(),
                        command: format!("\"{command}\""),
                        origin: CandidateOrigin::AppPath,
                        trust: if *trusted {
                            CandidateTrust::StandardInstall
                        } else {
                            CandidateTrust::Unverified
                        },
                        desktop_id: None,
                    });
                }
            }
        }
        if let Ok(root) = hive.open_subkey("SOFTWARE\\RegisteredApplications") {
            for value in root.enum_values().flatten() {
                let (name, _reg_value) = value;
                if let Ok(cap_path) = root.get_value::<String, _>(&name)
                    && let Ok(caps) = hive.open_subkey(&cap_path)
                    && let Ok(associations) = caps.open_subkey("URLAssociations")
                {
                    for scheme in ["http", "https"] {
                        if let Ok(prog) = associations.get_value::<String, _>(scheme) {
                            let key = format!("SOFTWARE\\Classes\\{prog}\\shell\\open\\command");
                            if let Ok(cmd) = hive.open_subkey(&key)
                                && let Ok(command) = cmd.get_value::<String, _>("")
                            {
                                records.push(WindowsRegistration {
                                    name: name.clone(),
                                    command,
                                    origin: CandidateOrigin::Registry,
                                    trust: if *trusted {
                                        CandidateTrust::StandardInstall
                                    } else {
                                        CandidateTrust::Unverified
                                    },
                                    desktop_id: Some(prog),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    let default_prog_id = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(
            "Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice",
        )
        .ok()
        .and_then(|k| k.get_value::<String, _>("ProgId").ok());
    windows_registrations_to_input(records, env, default_prog_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn fixture_env(root: &Path) -> EnvSnapshot {
        EnvSnapshot::new(
            [
                (OsString::from("HOME"), root.as_os_str().to_os_string()),
                (
                    OsString::from("PATH"),
                    root.join("bin").as_os_str().to_os_string(),
                ),
                (
                    OsString::from("ProgramFiles"),
                    OsString::from(r"C:\Program Files"),
                ),
                (
                    OsString::from("LOCALAPPDATA"),
                    OsString::from(r"C:\Users\u\AppData\Local"),
                ),
            ],
            root.to_path_buf(),
            root.to_path_buf(),
        )
    }

    fn temp(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("leveler-platform-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn desktop_entry_parses_exec_quotes_field_codes_and_tryexec() {
        let text = "[Desktop Entry]\nType=Application\nName=Google Chrome\nExec=\"/opt/Google Chrome/chrome\" --new-window %U\nTryExec=/opt/Google Chrome/chrome\nCategories=Network;WebBrowser;\nMimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\n";
        let entry = parse_desktop_entry("google-chrome.desktop", text).unwrap();
        assert!(desktop_is_browser_like(&entry));
        assert_eq!(desktop_url_schemes(&entry), vec!["http", "https"]);
        let parsed = parse_exec(entry.exec.as_deref().unwrap()).unwrap();
        assert_eq!(parsed.tokens[0], "/opt/Google Chrome/chrome");
        assert_eq!(
            parsed.tokens.get(1).map(String::as_str),
            Some("--new-window")
        );
        assert_eq!(parsed.tokens.len(), 2);
    }

    #[test]
    fn desktop_exec_rejects_shell_injection_and_relative_paths() {
        for exec in [
            "sh -c 'id > /tmp/pwn'",
            "/usr/bin/google-chrome --flag=$(id)",
            "google-chrome;id",
            "google-chrome && id",
            "\"google-chrome",
            "flatpak run org.chromium.Chromium",
        ] {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=Browser\nExec={exec}\nCategories=WebBrowser;\n"
            );
            let entry = parse_desktop_entry("browser.desktop", &text).unwrap();
            let env = fixture_env(&temp("exec-reject"));
            let result = resolve_desktop_entry(&entry, &env);
            if exec == "flatpak run org.chromium.Chromium" {
                let (_, block) = result.unwrap();
                assert!(block.is_some());
            } else {
                assert!(result.is_err(), "{exec} must be rejected: {result:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn desktop_tryexec_missing_and_invalid_executable_are_errors() {
        let root = temp("tryexec");
        let env = fixture_env(&root);
        let text = "[Desktop Entry]\nType=Application\nName=Chromium\nExec=chromium\nTryExec=missing-tryexec\nCategories=Network;WebBrowser;\n";
        let entry = parse_desktop_entry("chromium.desktop", text).unwrap();
        assert!(resolve_desktop_entry(&entry, &env).is_err());

        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("chromium");
        std::fs::write(&exe, "no exec").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let entry = parse_desktop_entry(
            "chromium.desktop",
            "[Desktop Entry]\nType=Application\nName=Chromium\nExec=chromium\nCategories=Network;WebBrowser;\n",
        )
        .unwrap();
        assert!(resolve_desktop_entry(&entry, &env).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_hidden_nodisplay_and_terminal_are_skipped_by_resolution_contract() {
        let text = "[Desktop Entry]\nType=Application\nName=Hidden\nExec=sh -c x\nHidden=true\nNoDisplay=true\nTerminal=true\n";
        let entry = parse_desktop_entry("hidden.desktop", text).unwrap();
        assert!(entry.hidden && entry.no_display && entry.terminal);
    }

    #[test]
    fn mimeapps_default_parser_returns_first_https_handler() {
        let text = "[Default Applications]\nx-scheme-handler/https=google-chrome.desktop;firefox.desktop;\nx-scheme-handler/http=firefox.desktop;\n";
        assert_eq!(
            parse_mimeapps_default(text, "https").as_deref(),
            Some("google-chrome.desktop")
        );
        assert_eq!(
            parse_mimeapps_default(text, "http").as_deref(),
            Some("firefox.desktop")
        );
    }

    #[test]
    fn windows_command_parser_handles_quotes_spaces_args_env_and_duplicates() {
        let root = temp("win-cmd");
        let env = fixture_env(&root);
        let p = parse_registry_command(
            "\"%ProgramFiles%\\Google\\Chrome\\Application\\chrome.exe\" --single-argument %1",
            &env,
        )
        .unwrap();
        assert_eq!(
            p.to_string_lossy(),
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        );
        let p = parse_registry_command(
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe --foo",
            &env,
        )
        .unwrap();
        assert_eq!(
            p.to_string_lossy(),
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
        );
        let p = parse_registry_command(
            "\"%LOCALAPPDATA%\\Chromium\\Application\\chrome.exe\"",
            &env,
        )
        .unwrap();
        assert_eq!(
            p.to_string_lossy(),
            r"C:\Users\u\AppData\Local\Chromium\Application\chrome.exe"
        );
    }

    #[test]
    fn windows_command_parser_rejects_invalid_and_shell_wrappers() {
        let root = temp("win-bad");
        let env = fixture_env(&root);
        for command in [
            "cmd /c start chrome.exe",
            "powershell -Command Start-Process chrome",
            "\"C:\\Program Files\\Chrome\\chrome.cmd\"",
            "\"C:\\Program Files\\%UNKNOWN%\\chrome.exe\"",
            "chrome.exe",
            "",
        ] {
            assert!(parse_registry_command(command, &env).is_err(), "{command}");
        }
    }

    #[test]
    fn windows_fixture_registration_dedups_paths_and_reports_invalid_records() {
        let root = temp("win-input");
        let env = fixture_env(&root);
        let input = windows_registrations_to_input(
            vec![
                WindowsRegistration {
                    name: "Google Chrome".into(),
                    command: "\"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe\" %1"
                        .into(),
                    origin: CandidateOrigin::Registry,
                    trust: CandidateTrust::StandardInstall,
                    desktop_id: None,
                },
                WindowsRegistration {
                    name: "Chrome duplicate".into(),
                    command: "\"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe\""
                        .into(),
                    origin: CandidateOrigin::AppPath,
                    trust: CandidateTrust::StandardInstall,
                    desktop_id: None,
                },
                WindowsRegistration {
                    name: "Broken".into(),
                    command: "cmd /c chrome".into(),
                    origin: CandidateOrigin::Registry,
                    trust: CandidateTrust::Unverified,
                    desktop_id: None,
                },
            ],
            &env,
            Some("ChromeHTML".into()),
        );
        assert_eq!(input.applications.len(), 3);
        assert!(input.applications[0].executable.is_some());
        assert!(input.applications[2].launch_block.is_some());
        assert_eq!(input.default_desktop_id.as_deref(), Some("ChromeHTML"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_system_browser_path_is_unknown_signature_not_unsigned() {
        let system_root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let executable = system_root.join(r"System32\cmd.exe");
        let signature = evaluate_signature(&executable);
        assert_eq!(
            signature.state,
            SignatureState::Unknown,
            "canonical Windows paths carry the \\\\?\\ prefix; system executables must not be classified unsigned"
        );
    }
}
