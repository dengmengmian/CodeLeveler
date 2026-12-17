//! Presentation-only path simplification for tool rows and details.
//!
//! A displayed path is derived from the path recorded in the tool call and the
//! workspace the session actually ran in: files inside that workspace show
//! workspace-relative, files under the user's home use `~/`, and everything
//! else keeps its absolute form. Long paths are middle-elided to the width the
//! row actually has, keeping the filename and as much identifying context as
//! fits. Nothing in this module changes a tool argument, file identity,
//! permission check or persisted record.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::state::AppState;

/// Path display context captured from the session being shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PathDisplay {
    workspace: Option<String>,
    home: Option<String>,
}

impl PathDisplay {
    pub(crate) fn new(workspace: Option<&str>, home: Option<&str>) -> Self {
        Self {
            workspace: workspace
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            home: home
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        }
    }

    /// The context for the session currently on screen. The workspace comes
    /// from the session's own snapshot (`AppState::repository`), never from
    /// the process working directory or a global default.
    pub(crate) fn from_state(state: &AppState) -> Self {
        let home = user_home();
        Self::new(state.repository.as_deref(), home.as_deref())
    }

    pub(crate) fn workspace_key(&self) -> Option<&str> {
        self.workspace.as_deref()
    }

    pub(crate) fn home_key(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// The path as a tool row shows it: workspace-relative inside the
    /// workspace, `~/` under the user's home, absolute otherwise.
    pub(crate) fn display(&self, raw: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        let flat = flatten_controls(raw);
        display_parsed(&flat, self.workspace.as_deref(), self.home.as_deref())
    }

    /// Display and middle-elide `raw` to `max_width` display columns.
    pub(crate) fn display_fit(&self, raw: &str, max_width: usize) -> String {
        let displayed = self.display(raw);
        fit_path(&displayed, max_width)
    }
}

fn user_home() -> Option<String> {
    let env = leveler_core::environment();
    env.var_os("HOME")
        .or_else(|| env.var_os("USERPROFILE"))
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
}

fn flatten_controls(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Root {
    Relative,
    Unix,
    Home,
    /// Drive letter with its colon, e.g. `C:`.
    Drive(String),
    Unc {
        server: String,
        share: Option<String>,
    },
    WindowsAbs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedPath {
    root: Root,
    sep: char,
    windows: bool,
    segments: Vec<String>,
}

fn strip_windows_verbatim(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return raw.to_string();
    };
    if let Some(unc) = rest
        .strip_prefix("UNC\\")
        .or_else(|| rest.strip_prefix("unc\\"))
        && !unc.is_empty()
    {
        return format!(r"\\{unc}");
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return rest.to_string();
    }
    raw.to_string()
}

fn normalize_segments(raw_segments: impl Iterator<Item = String>, root: &Root) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    for segment in raw_segments {
        match segment.as_str() {
            "" | "." => {}
            ".." => match root {
                Root::Relative => {
                    if segments.last().is_some_and(|last| last != "..") {
                        segments.pop();
                    } else {
                        segments.push("..".to_string());
                    }
                }
                _ => {
                    segments.pop();
                }
            },
            _ => segments.push(segment),
        }
    }
    segments
}

fn parse_path(raw: &str) -> ParsedPath {
    let raw = strip_windows_verbatim(raw);
    let bytes = raw.as_bytes();

    // `C:\...` / `C:/...` / `C:` drive absolute form.
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = format!("{}:", raw.chars().next().unwrap_or('C'));
        let rest = &raw[2..];
        let sep = if rest.contains('/') && !rest.contains('\\') {
            '/'
        } else {
            '\\'
        };
        let rest = rest.strip_prefix(sep).unwrap_or(rest);
        let segments = normalize_segments(
            rest.split(['/', '\\']).map(str::to_string),
            &Root::Drive(drive.clone()),
        );
        return ParsedPath {
            root: Root::Drive(drive),
            sep,
            windows: true,
            segments,
        };
    }

    if let Some(rest) = raw.strip_prefix(r"\\") {
        let mut parts = rest.split(['/', '\\']);
        let server = parts.next().unwrap_or("").to_string();
        let share = parts
            .next()
            .filter(|part| !part.is_empty())
            .map(str::to_string);
        let root = Root::Unc {
            server,
            share: share.clone(),
        };
        let segments = normalize_segments(
            parts.filter(|part| !part.is_empty()).map(str::to_string),
            &root,
        );
        return ParsedPath {
            root,
            sep: '\\',
            windows: true,
            segments,
        };
    }

    if raw.starts_with('\\') {
        let rest = raw.trim_start_matches('\\');
        let root = Root::WindowsAbs;
        let segments = normalize_segments(rest.split(['/', '\\']).map(str::to_string), &root);
        return ParsedPath {
            root,
            sep: '\\',
            windows: true,
            segments,
        };
    }

    if raw.starts_with('/') {
        let rest = raw.trim_start_matches('/');
        let root = Root::Unix;
        let segments = normalize_segments(rest.split('/').map(str::to_string), &root);
        return ParsedPath {
            root,
            sep: '/',
            windows: false,
            segments,
        };
    }

    if raw == "~" || raw.starts_with("~/") || raw.starts_with(r"~\") {
        let windows = raw.starts_with(r"~\");
        let sep = if windows { '\\' } else { '/' };
        let rest = raw[1..].trim_start_matches(['/', '\\']);
        let root = Root::Home;
        let segments = if windows {
            normalize_segments(rest.split(['/', '\\']).map(str::to_string), &root)
        } else {
            normalize_segments(rest.split('/').map(str::to_string), &root)
        };
        return ParsedPath {
            root,
            sep,
            windows,
            segments,
        };
    }

    let windows = raw.contains('\\');
    let sep = if windows { '\\' } else { '/' };
    let root = Root::Relative;
    let segments = if windows {
        normalize_segments(raw.split(['/', '\\']).map(str::to_string), &root)
    } else {
        normalize_segments(raw.split('/').map(str::to_string), &root)
    };
    ParsedPath {
        root,
        sep,
        windows,
        segments,
    }
}

fn prefix_of(parsed: &ParsedPath) -> String {
    let sep = parsed.sep;
    match &parsed.root {
        Root::Relative => String::new(),
        Root::Unix => "/".to_string(),
        Root::Home => format!("~{sep}"),
        Root::Drive(drive) => format!("{drive}{sep}"),
        Root::Unc { server, share } => match share {
            Some(share) => format!(r"\\{server}{sep}{share}{sep}"),
            None => format!(r"\\{server}{sep}"),
        },
        Root::WindowsAbs => sep.to_string(),
    }
}

fn render_parsed(parsed: &ParsedPath) -> String {
    let sep = parsed.sep.to_string();
    let joined = parsed.segments.join(&sep);
    match &parsed.root {
        Root::Relative => {
            if parsed.segments.is_empty() {
                ".".to_string()
            } else {
                joined
            }
        }
        Root::Unix => {
            if parsed.segments.is_empty() {
                "/".to_string()
            } else {
                format!("/{joined}")
            }
        }
        Root::Home => {
            if parsed.segments.is_empty() {
                "~".to_string()
            } else {
                format!("~{sep}{joined}")
            }
        }
        Root::Drive(drive) => {
            if parsed.segments.is_empty() {
                format!("{drive}{sep}")
            } else {
                format!("{drive}{sep}{joined}")
            }
        }
        Root::Unc { server, share } => {
            let mut out = format!(r"\\{server}");
            if let Some(share) = share {
                out.push(parsed.sep);
                out.push_str(share);
            }
            if !parsed.segments.is_empty() {
                out.push(parsed.sep);
                out.push_str(&joined);
            }
            out
        }
        Root::WindowsAbs => {
            if parsed.segments.is_empty() {
                sep
            } else {
                format!("{sep}{joined}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AbsoluteRoot {
    Unix,
    Drive(char),
    Unc {
        server: String,
        share: Option<String>,
    },
    WindowsRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AbsolutePath {
    root: AbsoluteRoot,
    windows: bool,
    segments: Vec<String>,
}

fn absolute_of(parsed: &ParsedPath, home: Option<&ParsedPath>) -> Option<AbsolutePath> {
    match &parsed.root {
        Root::Relative => None,
        Root::Unix => Some(AbsolutePath {
            root: AbsoluteRoot::Unix,
            windows: false,
            segments: parsed.segments.clone(),
        }),
        Root::Home => {
            let home = home?;
            if matches!(home.root, Root::Relative | Root::Home) {
                return None;
            }
            let mut base = absolute_of(home, None)?;
            base.segments.extend(parsed.segments.iter().cloned());
            Some(base)
        }
        Root::Drive(drive) => Some(AbsolutePath {
            root: AbsoluteRoot::Drive(drive.chars().next().unwrap_or('C')),
            windows: true,
            segments: parsed.segments.clone(),
        }),
        Root::Unc { server, share } => Some(AbsolutePath {
            root: AbsoluteRoot::Unc {
                server: server.clone(),
                share: share.clone(),
            },
            windows: true,
            segments: parsed.segments.clone(),
        }),
        Root::WindowsAbs => Some(AbsolutePath {
            root: AbsoluteRoot::WindowsRoot,
            windows: true,
            segments: parsed.segments.clone(),
        }),
    }
}

fn roots_equal(a: &AbsoluteRoot, b: &AbsoluteRoot, windows: bool) -> bool {
    if !windows {
        return a == b;
    }
    match (a, b) {
        (AbsoluteRoot::Unix, AbsoluteRoot::Unix) => true,
        (AbsoluteRoot::Drive(a), AbsoluteRoot::Drive(b)) => a.eq_ignore_ascii_case(b),
        (
            AbsoluteRoot::Unc {
                server: a,
                share: as_,
            },
            AbsoluteRoot::Unc {
                server: b,
                share: bs,
            },
        ) => {
            a.eq_ignore_ascii_case(b)
                && match (as_, bs) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None, None) => true,
                    _ => false,
                }
        }
        (AbsoluteRoot::WindowsRoot, AbsoluteRoot::WindowsRoot) => true,
        _ => false,
    }
}

fn segments_prefix(path: &[String], base: &[String], windows: bool) -> bool {
    path.len() >= base.len()
        && path.iter().zip(base.iter()).all(|(a, b)| {
            if windows {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        })
}

fn relative_remainder(path: &AbsolutePath, base: &AbsolutePath, sep: char) -> Option<String> {
    if path.windows != base.windows
        || !roots_equal(&path.root, &base.root, path.windows)
        || !segments_prefix(&path.segments, &base.segments, path.windows)
    {
        return None;
    }
    let remainder = &path.segments[base.segments.len()..];
    if remainder.is_empty() {
        Some(".".to_string())
    } else {
        Some(remainder.join(&sep.to_string()))
    }
}

fn home_remainder(path: &AbsolutePath, home: &AbsolutePath, sep: char) -> Option<String> {
    if path.windows != home.windows
        || !roots_equal(&path.root, &home.root, path.windows)
        || !segments_prefix(&path.segments, &home.segments, path.windows)
    {
        return None;
    }
    let remainder = &path.segments[home.segments.len()..];
    if remainder.is_empty() {
        Some("~".to_string())
    } else {
        Some(format!("~{sep}{}", remainder.join(&sep.to_string())))
    }
}

fn display_parsed(raw: &str, workspace: Option<&str>, home: Option<&str>) -> String {
    let parsed = parse_path(raw);
    if matches!(parsed.root, Root::Relative) {
        return render_parsed(&parsed);
    }
    let home_parsed = home
        .map(parse_path)
        .filter(|parsed| !matches!(parsed.root, Root::Relative | Root::Home));

    // A workspace spelled with `~/` can still relativize `~/` paths without a
    // host home directory, because both share the same root.
    if let (Root::Home, Some(workspace)) = (&parsed.root, workspace) {
        let workspace = parse_path(workspace);
        if matches!(workspace.root, Root::Home)
            && segments_prefix(&parsed.segments, &workspace.segments, false)
        {
            let remainder = &parsed.segments[workspace.segments.len()..];
            return if remainder.is_empty() {
                ".".to_string()
            } else {
                remainder.join(&parsed.sep.to_string())
            };
        }
    }

    let path_abs = absolute_of(&parsed, home_parsed.as_ref());
    if let Some(path_abs) = path_abs.as_ref() {
        if let Some(workspace) = workspace {
            let workspace_parsed = parse_path(workspace);
            if let Some(workspace_abs) = absolute_of(&workspace_parsed, home_parsed.as_ref())
                && let Some(relative) = relative_remainder(path_abs, &workspace_abs, parsed.sep)
            {
                return relative;
            }
        }
        if let Some(home_abs) = home_parsed
            .as_ref()
            .and_then(|home| absolute_of(home, None))
            && let Some(shortened) = home_remainder(path_abs, &home_abs, parsed.sep)
        {
            return shortened;
        }
    }
    render_parsed(&parsed)
}

fn grapheme_width(grapheme: &str) -> usize {
    UnicodeWidthStr::width(grapheme)
}

fn truncate_segment_end(segment: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(segment) <= max_width {
        return segment.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let budget = max_width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in segment.graphemes(true) {
        let width = grapheme_width(grapheme);
        if used + width > budget {
            break;
        }
        out.push_str(grapheme);
        used += width;
    }
    out.push('…');
    out
}

fn end_truncate(text: &str, max_width: usize) -> String {
    truncate_segment_end(text, max_width)
}

/// Middle-elide a displayed path to at most `max_width` display columns.
///
/// The filename is kept first, then trailing directories, then leading
/// identifying segments. When the filename itself cannot fit beside an
/// ellipsis the filename is clipped instead; the result never exceeds the
/// budget unless the budget is zero.
pub(crate) fn fit_path(path: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let flat = flatten_controls(path);
    if UnicodeWidthStr::width(flat.as_str()) <= max_width {
        return flat;
    }
    let parsed = parse_path(&flat);
    let sep = parsed.sep;
    let sep_text = sep.to_string();
    let prefix = prefix_of(&parsed);
    let n = parsed.segments.len();
    if n == 0 {
        return end_truncate(&flat, max_width);
    }

    let mut best: Option<((usize, usize, usize, usize), String)> = None;
    for head in 0..n {
        for tail in 1..=n {
            if head + tail >= n {
                continue;
            }
            let mut candidate = String::new();
            candidate.push_str(&prefix);
            if head > 0 {
                candidate.push_str(&parsed.segments[..head].join(&sep_text));
                candidate.push(sep);
            }
            candidate.push('…');
            candidate.push(sep);
            candidate.push_str(&parsed.segments[n - tail..].join(&sep_text));
            if UnicodeWidthStr::width(candidate.as_str()) > max_width {
                continue;
            }
            let score = (head + tail, usize::from(head > 0), tail, head);
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, candidate));
            }
        }
    }
    if let Some((_, candidate)) = best {
        return candidate;
    }

    // Even `…/<filename>` does not fit: keep as much of the filename as the
    // budget allows, after the root prefix and the omission marker.
    let prefix_width = UnicodeWidthStr::width(prefix.as_str());
    let marker_width = 1 + UnicodeWidthStr::width(sep_text.as_str());
    let remaining = max_width.saturating_sub(prefix_width + marker_width);
    if remaining >= 1 && prefix_width + marker_width < max_width {
        let filename = parsed.segments.last().map(String::as_str).unwrap_or("");
        let name = truncate_segment_end(filename, remaining);
        let candidate = format!("{prefix}…{sep_text}{name}");
        if UnicodeWidthStr::width(candidate.as_str()) <= max_width {
            return candidate;
        }
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let fallback = end_truncate(&flat, max_width);
    if UnicodeWidthStr::width(fallback.as_str()) <= max_width {
        fallback
    } else {
        "…".to_string()
    }
}

/// Width of the smallest middle-elided form that still shows the filename.
pub(crate) fn min_path_width(path: &str) -> usize {
    let flat = flatten_controls(path);
    let total = UnicodeWidthStr::width(flat.as_str());
    let parsed = parse_path(&flat);
    if parsed.segments.len() <= 1 {
        return total;
    }
    let prefix_width = UnicodeWidthStr::width(prefix_of(&parsed).as_str());
    let filename_width = parsed
        .segments
        .last()
        .map(|name| UnicodeWidthStr::width(name.as_str()))
        .unwrap_or(0);
    let sep_width = UnicodeWidthStr::width(parsed.sep.to_string().as_str());
    (prefix_width + 1 + sep_width + filename_width).min(total)
}

/// Fair display-width allocation shared with the summary painter.
pub(crate) fn allocate_widths_pub(widths: &[usize], available: usize) -> Vec<usize> {
    allocate_widths(widths, available)
}

fn allocate_widths(widths: &[usize], available: usize) -> Vec<usize> {
    let n = widths.len();
    let mut budgets = vec![0usize; n];
    if n == 0 {
        return budgets;
    }
    let total: usize = widths.iter().sum();
    if total <= available {
        return widths.to_vec();
    }
    let mut remaining = available;
    let mut active: Vec<usize> = (0..n).collect();
    loop {
        if active.is_empty() || remaining == 0 {
            break;
        }
        let share = remaining / active.len();
        let mut satisfied = false;
        let mut still = Vec::new();
        for index in active {
            if widths[index] <= share {
                budgets[index] = widths[index];
                remaining = remaining.saturating_sub(widths[index]);
                satisfied = true;
            } else {
                still.push(index);
            }
        }
        if satisfied {
            active = still;
            continue;
        }
        let count = still.len();
        let base = remaining / count;
        let extra = remaining % count;
        for (position, index) in still.into_iter().enumerate() {
            budgets[index] = base + usize::from(position < extra);
        }
        break;
    }
    budgets
}

/// Fit a list of already-displayed path strings separated by `joiner` into
/// `max_width`, middle-eliding each path as needed.
pub(crate) fn fit_paths_joined(paths: &[String], joiner: &str, max_width: usize) -> String {
    if paths.is_empty() {
        return String::new();
    }
    if max_width == 0 {
        return String::new();
    }
    let joined = paths.join(joiner);
    if UnicodeWidthStr::width(joined.as_str()) <= max_width {
        return joined;
    }
    if paths.len() == 1 {
        return fit_path(&paths[0], max_width);
    }
    let joiner_width = UnicodeWidthStr::width(joiner);
    let separators = joiner_width.saturating_mul(paths.len().saturating_sub(1));
    if separators >= max_width {
        return end_truncate(&joined, max_width);
    }
    let widths: Vec<usize> = paths
        .iter()
        .map(|path| UnicodeWidthStr::width(path.as_str()))
        .collect();
    let budgets = allocate_widths(&widths, max_width - separators);
    let fitted: Vec<String> = paths
        .iter()
        .zip(budgets)
        .map(|(path, budget)| fit_path(path, budget))
        .collect();
    let pieces: Vec<&str> = fitted
        .iter()
        .map(String::as_str)
        .filter(|piece| !piece.is_empty())
        .collect();
    let out = pieces.join(joiner);
    if UnicodeWidthStr::width(out.as_str()) > max_width {
        end_truncate(&out, max_width)
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(workspace: Option<&str>, home: Option<&str>) -> PathDisplay {
        PathDisplay::new(workspace, home)
    }

    #[test]
    fn inside_workspace_is_relative_without_the_root() {
        let paths = ctx(Some("/repo"), Some("/Users/me"));
        assert_eq!(paths.display("/repo/src/main.rs"), "src/main.rs");
        assert_eq!(
            paths.display("/repo/crates/leveler-agent/src/executor/host.rs"),
            "crates/leveler-agent/src/executor/host.rs"
        );
        assert_eq!(
            ctx(Some("/repo/"), None).display("/repo/crates/a.rs"),
            "crates/a.rs"
        );
    }

    #[test]
    fn outside_workspace_stays_absolute() {
        let paths = ctx(Some("/repo"), Some("/Users/me"));
        assert_eq!(paths.display("/other/project/a.rs"), "/other/project/a.rs");
        assert_eq!(
            paths.display("/repo-other/a.rs"),
            "/repo-other/a.rs",
            "a sibling with a shared prefix is not inside the workspace"
        );
    }

    #[test]
    fn home_outside_workspace_uses_tilde() {
        let paths = ctx(Some("/repo"), Some("/Users/me"));
        assert_eq!(
            paths.display("/Users/me/.leveler/config.yaml"),
            "~/.leveler/config.yaml"
        );
        assert_eq!(paths.display("/Users/me"), "~");
        // The workspace wins when it sits inside home.
        let inside = ctx(Some("/Users/me/project"), Some("/Users/me"));
        assert_eq!(inside.display("/Users/me/project/src/a.rs"), "src/a.rs");
    }

    #[test]
    fn home_shorthand_workspace_expands_or_matches_textually() {
        let paths = ctx(Some("~/x"), Some("/Users/me"));
        assert_eq!(paths.display("/Users/me/x/src/a.rs"), "src/a.rs");
        let no_home = ctx(Some("~/x"), None);
        assert_eq!(no_home.display("~/x/src/a.rs"), "src/a.rs");
    }

    #[test]
    fn relative_paths_stay_relative_and_dot_gone() {
        let paths = ctx(Some("/repo"), None);
        assert_eq!(paths.display("src/main.rs"), "src/main.rs");
        assert_eq!(paths.display("./src/main.rs"), "src/main.rs");
    }

    #[test]
    fn same_name_in_different_dirs_stays_distinct() {
        let paths = ctx(Some("/repo"), None);
        assert_eq!(paths.display("/repo/a/mod.rs"), "a/mod.rs");
        assert_eq!(paths.display("/repo/b/mod.rs"), "b/mod.rs");
    }

    #[test]
    fn windows_paths_keep_drive_and_separators() {
        let paths = ctx(Some(r"C:\repo"), Some(r"C:\Users\me"));
        assert_eq!(paths.display(r"C:\repo\src\main.rs"), r"src\main.rs");
        assert_eq!(
            paths.display(r"c:\REPO\src\Main.rs"),
            r"src\Main.rs",
            "windows comparison is case-insensitive"
        );
        assert_eq!(paths.display(r"D:\other\main.rs"), r"D:\other\main.rs");
        assert_eq!(
            paths.display(r"\\?\C:\repo\src\main.rs"),
            r"src\main.rs",
            "verbatim prefix is display-only"
        );
        assert_eq!(
            paths.display(r"C:\Users\me\.leveler\config.yaml"),
            r"~\.leveler\config.yaml"
        );
        assert_eq!(
            ctx(Some(r"C:/repo"), None).display(r"C:/repo/src/main.rs"),
            r"src/main.rs"
        );
    }

    #[test]
    fn long_path_middle_elides_keeping_example_shape() {
        let path = "crates/leveler-agent/src/executor/host.rs";
        assert_eq!(fit_path(path, 25), "crates/…/executor/host.rs");
        let fitted = fit_path(path, 20);
        assert!(UnicodeWidthStr::width(fitted.as_str()) <= 20, "{fitted:?}");
        assert!(fitted.contains("host.rs"), "{fitted:?}");
        assert!(fitted.contains('…'), "{fitted:?}");
    }

    #[test]
    fn middle_elision_preserves_filename_and_fits_unicode_width() {
        let path = "项目/文档/设计稿/最终版本/报告.md";
        for width in [5usize, 8, 12, 16, 20, 24] {
            let fitted = fit_path(path, width);
            assert!(
                UnicodeWidthStr::width(fitted.as_str()) <= width,
                "width {width}: {fitted:?}"
            );
        }
        let fitted = fit_path(path, 16);
        assert!(fitted.contains("报告.md"), "{fitted:?}");
        let spaced = fit_path("some dir/some file/报告 final.md", 18);
        assert!(UnicodeWidthStr::width(spaced.as_str()) <= 18, "{spaced:?}");
        assert!(spaced.ends_with("报告 final.md") || spaced.contains('…'));
    }

    #[test]
    fn middle_elision_never_overflows_narrow_budgets() {
        let path = "crates/leveler-agent/src/executor/host.rs";
        for width in 1..=40 {
            let fitted = fit_path(path, width);
            assert!(
                UnicodeWidthStr::width(fitted.as_str()) <= width,
                "width {width}: {fitted:?}"
            );
        }
        assert_eq!(fit_path(path, 1), "…");
        assert_eq!(fit_path(path, 0), "");
    }

    #[test]
    fn windows_long_path_elides_with_backslashes() {
        let path = r"C:\repo\crates\leveler-agent\src\executor\host.rs";
        let fitted = fit_path(path, 30);
        assert!(UnicodeWidthStr::width(fitted.as_str()) <= 30, "{fitted:?}");
        assert!(fitted.contains("host.rs"), "{fitted:?}");
        assert!(fitted.contains('…'), "{fitted:?}");
        assert!(fitted.contains('\\'), "{fitted:?}");
    }

    #[test]
    fn path_lists_share_the_budget() {
        let paths = vec![
            "crates/very-long-crate/src/executor/host.rs".to_string(),
            "crates/other-crate/src/writer.rs".to_string(),
        ];
        let joined = fit_paths_joined(&paths, ", ", 40);
        assert!(UnicodeWidthStr::width(joined.as_str()) <= 40, "{joined:?}");
        assert!(joined.contains("host.rs"), "{joined:?}");
        assert!(joined.contains("writer.rs"), "{joined:?}");
    }
}
