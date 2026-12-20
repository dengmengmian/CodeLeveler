//! Where releases come from: GitHub Releases, and nothing else.
//!
//! The trait exists so the update policy can be tested against fake metadata
//! without a network. The production implementation talks to the anonymous
//! releases API; `releases/latest` is GitHub's own "latest stable" — it already
//! excludes drafts and pre-releases.

use serde::Deserialize;

use crate::error::UpdateError;
use crate::target::{checksum_asset_name, release_asset_names};
use crate::version::{Version, parse_version};

/// One downloadable file on a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub download_url: String,
}

/// A resolved release, presentation- and transport-free.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

/// The three URLs an install needs for this host, derived from one release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAssets {
    pub asset_name: String,
    pub download_url: String,
    pub checksum_url: String,
}

/// Resolve the release for a host, failing closed when anything is missing.
///
/// Exact-name matching: the workflow builds exactly
/// `leveler-v{version}-{triple}.{ext}`, so "no asset" is the honest answer for
/// a host whose name is not that. A duplicate exact name is malformed
/// metadata, not something to pick from.
///
/// The first candidate is the current archive format. When it is absent the
/// legacy gzip sibling is tried, which keeps `update --version <old tag>`
/// working across the xz switch. An archive that exists without its checksum
/// fails closed rather than silently installing a different format.
pub fn select_asset(release: &Release, triple: &str) -> Result<ReleaseAssets, UpdateError> {
    for asset_name in release_asset_names(&release.version, triple) {
        let checksum_name = checksum_asset_name(&asset_name);

        let mut matching = release.assets.iter().filter(|a| a.name == asset_name);
        let Some(asset) = matching.next() else {
            continue;
        };
        if matching.next().is_some() {
            return Err(UpdateError::Validation(format!(
                "release {} carries two `{asset_name}` assets",
                release.tag
            )));
        }

        let checksum_url = release
            .assets
            .iter()
            .find(|a| a.name == checksum_name)
            .map(|a| a.download_url.clone())
            .ok_or_else(|| UpdateError::NoChecksum {
                tag: release.tag.clone(),
                asset: asset_name.clone(),
            })?;

        return Ok(ReleaseAssets {
            asset_name,
            download_url: asset.download_url.clone(),
            checksum_url,
        });
    }

    Err(UpdateError::NoAsset {
        triple: triple.to_string(),
        tag: release.tag.clone(),
    })
}

/// A source of GitHub releases.
///
/// `async_trait` (not bare `async fn`) so the futures are `Send`: the TUI
/// spawns an update on its runtime, which requires it.
#[async_trait::async_trait]
pub trait ReleaseSource {
    /// The latest stable release.
    async fn latest(&self) -> Result<Release, UpdateError>;

    /// A specific release by tag (accepts `v1.0.0` or `1.0.0`).
    async fn by_tag(&self, tag: &str) -> Result<Release, UpdateError>;
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// The production source: `api.github.com/repos/{owner}/{repo}/releases`.
#[derive(Clone)]
pub struct GitHubReleaseSource {
    repo: String,
    client: reqwest::Client,
}

impl GitHubReleaseSource {
    pub fn new(repo: impl Into<String>, client: reqwest::Client) -> Self {
        Self {
            repo: repo.into(),
            client,
        }
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// GET a URL and decode it as JSON, mapping transport and HTTP failures.
    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, UpdateError> {
        let token = github_token()?;
        let response = authorized(&self.client, url, token.as_ref())
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;

        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(UpdateError::NoRelease(self.repo.clone()));
        }
        if !status.is_success() {
            return Err(UpdateError::Http {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }

        // This endpoint may return one hundred releases with all their assets.
        let bytes = crate::install::read_metadata(response, 32 * 1024 * 1024).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| UpdateError::Network(format!("decode release JSON: {e}")))
    }
}

/// Decode one GitHub release, keeping the tag's own pre-release identifiers.
fn decode(raw: GhRelease) -> Result<Release, UpdateError> {
    let version = parse_version(&raw.tag_name)
        .ok_or_else(|| UpdateError::UnparseableTag(raw.tag_name.clone()))?;
    Ok(Release {
        tag: raw.tag_name,
        version,
        prerelease: raw.prerelease,
        assets: raw
            .assets
            .into_iter()
            .map(|a| Asset {
                name: a.name,
                download_url: a.browser_download_url,
            })
            .collect(),
    })
}

/// Whether a release is a candidate for automatic update: not a draft, not
/// flagged pre-release, and not a `-`-suffixed tag.
///
/// The tag check is the load-bearing one. GitHub's `releases/latest` only
/// honours the *flag*, and a `v1.0.0-beta.1` tag that was published without it
/// still reads as "latest" — so a stable build would be offered a beta. The
/// updater never trusts the flag alone.
fn is_stable_release(raw: &GhRelease) -> bool {
    if raw.draft || raw.prerelease {
        return false;
    }
    parse_version(&raw.tag_name).is_some_and(|v| !v.is_prerelease())
}

#[async_trait::async_trait]
impl ReleaseSource for GitHubReleaseSource {
    /// The newest stable release.
    ///
    /// Reads the release list rather than `/releases/latest`, because a
    /// hyphen-tagged release published without the pre-release flag is
    /// returned by `latest` and would otherwise be handed to a stable build.
    async fn latest(&self) -> Result<Release, UpdateError> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=100",
            self.repo
        );
        let raw: Vec<GhRelease> = self.get_json(&url).await?;
        let newest = raw
            .into_iter()
            .filter(is_stable_release)
            .filter_map(|r| decode(r).ok())
            .max_by(|a, b| a.version.cmp(&b.version));
        newest.ok_or(UpdateError::NoStableRelease {
            repo: self.repo.clone(),
        })
    }

    /// A specific release by tag. May be a pre-release — an explicit install
    /// is the one way to get one.
    async fn by_tag(&self, tag: &str) -> Result<Release, UpdateError> {
        let tag = normalize_tag(tag);
        let url = format!(
            "https://api.github.com/repos/{}/releases/tags/{tag}",
            self.repo
        );
        let raw: GhRelease = self.get_json(&url).await?;
        decode(raw)
    }
}

/// GitHub tags are `v`-prefixed; accept either form from a user or a caller.
pub fn normalize_tag(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with('v') {
        t.to_string()
    } else {
        format!("v{t}")
    }
}

/// The `owner/repo` used for releases.
///
/// One source: the crate's Cargo `repository` metadata, overridable for
/// forks/tests. No endpoint is spelled out anywhere else in the product.
pub fn github_repo() -> String {
    if let Ok(value) = std::env::var("LEVELER_GITHUB_REPO")
        && !value.trim().is_empty()
    {
        return value.trim().to_string();
    }
    repo_from_url(env!("CARGO_PKG_REPOSITORY")).unwrap_or_else(|| {
        const REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");
        panic!("CARGO_PKG_REPOSITORY must name a GitHub repository, got {REPO_URL}")
    })
}

/// `https://github.com/owner/repo(.git)` → `owner/repo`.
pub fn repo_from_url(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| url.trim().strip_prefix("http://github.com/"))
        .or_else(|| url.trim().strip_prefix("git@github.com:"))?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
    let (owner, repo) = rest.split_once('/')?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// The HTTP client used to fetch a release ASSET.
///
/// `.timeout()` in reqwest budgets the WHOLE request including the body, so a
/// metadata-sized 60 s limit truncated real downloads: a ~20 MB tarball on a
/// slow link died partway with "error decoding response body". An asset is a
/// large, already-validated transfer, so it gets a budget measured in minutes —
/// while `read_timeout` still fails fast when the stream genuinely stalls, so a
/// hung connection cannot hold the updater forever.
pub fn download_client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .user_agent(format!("leveler/{}", crate::version::current_version()))
        .timeout(std::time::Duration::from_secs(20 * 60))
        .read_timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| UpdateError::Network(e.to_string()))
}

/// Mirror prefixes tried after the direct URL, in order.
///
/// `LEVELER_UPDATE_MIRRORS` is a comma-separated list of prefixes (a GitHub
/// proxy such as `https://ghproxy.example/`), and the canonical asset URL is
/// appended to each. Empty entries are ignored, so a trailing comma is safe.
/// The direct URL is always tried first.
pub fn mirror_prefixes() -> Vec<String> {
    let Ok(raw) = std::env::var("LEVELER_UPDATE_MIRRORS") else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            if p.ends_with('/') {
                p.to_string()
            } else {
                format!("{p}/")
            }
        })
        .collect()
}

/// Every URL to try for `direct`, in order: the canonical one, then mirrors.
///
/// `asset_name` lets a host with a different directory layout offer the same
/// artifact through [`asset_bases`]; `version` is the release being fetched,
/// which that base's `{version}` expands to. The GitHub URL is still tried
/// first.
pub fn download_candidates(direct: &str, asset_name: &str, version: &str) -> Vec<String> {
    candidate_urls_with(
        direct,
        &mirror_prefixes(),
        &asset_bases(version),
        asset_name,
    )
}

/// The ordering rule with both mirror kinds passed in, for tests.
///
/// Prefix mirrors take the whole canonical URL; asset bases take only the file
/// name, for a host whose directory layout differs from GitHub's.
pub fn candidate_urls_with(
    direct: &str,
    mirrors: &[String],
    bases: &[String],
    asset_name: &str,
) -> Vec<String> {
    let mut urls = vec![direct.to_string()];
    urls.extend(mirrors.iter().map(|p| format!("{p}{direct}")));
    urls.extend(bases.iter().map(|base| format!("{base}{asset_name}")));
    urls
}

/// Hosts that hold our artifacts under their own layout.
///
/// `LEVELER_UPDATE_ASSET_BASE` is a comma-separated list of directories that
/// take the bare asset file name (optionally with `{version}` substituted), for
/// a mirror whose paths do not match GitHub's — AtomGit, for example:
///
/// ```text
/// LEVELER_UPDATE_ASSET_BASE=https://atomgit.com/o/r/releases/download/v{version}/
/// ```
///
/// `{version}` expands to `version` — the release being FETCHED, never the
/// running binary's own version. Those differ in every upgrade, and the mixed
/// URL the running version would build (a v1.0.17 directory holding a v1.0.18
/// file name) is a 404 on the mirror that exists to rescue exactly that fetch.
///
/// A mirror only ever ADDS a candidate: the canonical URL is still tried first,
/// and the checksum is what decides whether what arrived is authentic.
pub fn asset_bases(version: &str) -> Vec<String> {
    let Ok(raw) = std::env::var("LEVELER_UPDATE_ASSET_BASE") else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(|b| {
            let b = b.replace("{version}", version);
            if b.ends_with('/') { b } else { format!("{b}/") }
        })
        .collect()
}

/// The HTTP client used for release METADATA.
///
/// Reuses the process proxy settings (reqwest reads `HTTPS_PROXY` etc.) and
/// sets a finite timeout: a startup check must never hang the product.
///
/// Downloads do NOT use this budget — see [`download_client`].
pub fn http_client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .user_agent(format!("leveler/{}", crate::version::current_version()))
        .timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| UpdateError::Network(format!("build HTTP client: {e}")))
}

/// The GITHUB_TOKEN as a header value, when one is configured.
///
/// A token raises the unauthenticated rate limit; it is never required, and a
/// malformed value is a validation error rather than a silent downgrade. It is
/// read at REQUEST time and attached per request ([`authorized`]): a client's
/// default headers would follow every download, including the ones that go to
/// a third-party mirror.
pub(crate) fn github_token() -> Result<Option<reqwest::header::HeaderValue>, UpdateError> {
    let Ok(token) = std::env::var("GITHUB_TOKEN") else {
        return Ok(None);
    };
    if token.is_empty() {
        return Ok(None);
    }
    format!("Bearer {token}")
        .parse()
        .map(Some)
        .map_err(|_| UpdateError::Validation("GITHUB_TOKEN is not a valid header".into()))
}

/// Whether `url` addresses GitHub itself. `api.github.com` and any other
/// `*.github.com` host are GitHub's; a mirror that merely relays a GitHub URL
/// (ghproxy-style) is not.
pub(crate) fn is_github_host(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()))
        .is_some_and(|host| host == "github.com" || host.ends_with(".github.com"))
}

/// A GET that carries the token only when it goes to GitHub.
///
/// GitHub asset URLs redirect to a CDN host; reqwest strips sensitive headers
/// on cross-host redirects, so the token travels to github.com and no further.
pub(crate) fn authorized(
    client: &reqwest::Client,
    url: &str,
    token: Option<&reqwest::header::HeaderValue>,
) -> reqwest::RequestBuilder {
    let request = client.get(url);
    if !is_github_host(url) {
        return request;
    }
    let Some(token) = token else {
        return request;
    };
    request
        .header(reqwest::header::AUTHORIZATION, token.clone())
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
}

#[cfg(test)]
mod candidate_tests {
    use super::{asset_bases, candidate_urls_with, is_github_host, mirror_prefixes};

    /// The canonical URL is always first: a mirror is a rescue, not a replacement.
    #[test]
    fn the_canonical_url_comes_first_and_mirrors_follow() {
        let mirrors = vec!["https://ghproxy.example/".to_string()];
        assert_eq!(
            candidate_urls_with(
                "https://github.com/o/r/releases/download/v1/a.tgz",
                &mirrors,
                &[],
                "a.tgz",
            ),
            vec![
                "https://github.com/o/r/releases/download/v1/a.tgz".to_string(),
                "https://ghproxy.example/https://github.com/o/r/releases/download/v1/a.tgz"
                    .to_string(),
            ]
        );
    }

    /// An asset base adds a candidate that takes the bare file name, so a host
    /// whose directory layout differs from GitHub can still serve the artifact.
    #[test]
    fn asset_bases_are_appended_after_the_canonical_url() {
        let bases = vec!["https://atomgit.com/o/r/releases/download/v1/".to_string()];
        let urls = candidate_urls_with(
            "https://github.com/o/r/releases/download/v1/a.tgz",
            &[],
            &bases,
            "a.tgz",
        );
        assert_eq!(
            urls,
            vec![
                "https://github.com/o/r/releases/download/v1/a.tgz".to_string(),
                "https://atomgit.com/o/r/releases/download/v1/a.tgz".to_string(),
            ]
        );
    }

    #[test]
    fn no_mirrors_means_exactly_one_candidate() {
        let urls = candidate_urls_with("https://example.com/a.tgz", &[], &[], "a.tgz");
        assert_eq!(urls, vec!["https://example.com/a.tgz".to_string()]);
    }

    /// A `{version}` base expands to the release being FETCHED. Expanding the
    /// running binary's own version instead builds mixed URLs whose directory
    /// and file name disagree (`.../download/v1.0.17/leveler-v1.0.18-...`), and
    /// no mirror serves those — the rescue path would 404 exactly when the
    /// GitHub path is the broken one.
    #[test]
    fn asset_base_version_comes_from_the_release_being_fetched() {
        // SAFETY: a single-threaded test process for this variable.
        unsafe {
            std::env::set_var(
                "LEVELER_UPDATE_ASSET_BASE",
                "https://atomgit.example/releases/download/v{version}/",
            )
        };
        let bases = asset_bases("1.0.19");
        unsafe { std::env::remove_var("LEVELER_UPDATE_ASSET_BASE") };
        assert_eq!(
            bases,
            vec!["https://atomgit.example/releases/download/v1.0.19/".to_string()]
        );
        // The composed URL and the fetched asset's own name agree on a version.
        let asset = "leveler-v1.0.19-aarch64-apple-darwin.tar.xz";
        let urls = candidate_urls_with("https://github.com/o/r/x.tgz", &[], &bases, asset);
        assert_eq!(
            urls[1],
            format!("https://atomgit.example/releases/download/v1.0.19/{asset}")
        );
    }

    /// The token goes to GitHub's own hosts and nowhere else.
    #[test]
    fn github_hosts_are_exactly_githubs_own() {
        assert!(is_github_host("https://github.com/o/r"));
        assert!(is_github_host("https://api.github.com/repos/o/r"));
        assert!(!is_github_host("https://notgithub.com/x"));
        assert!(!is_github_host("https://github.com.evil.example/x"));
        assert!(!is_github_host(
            "https://ghproxy.example/https://github.com/x"
        ));
        assert!(!is_github_host("https://atomgit.com/o/r"));
    }

    /// Empty entries (a trailing comma, blank lines) are not candidates.
    #[test]
    fn mirror_prefixes_ignore_blank_entries_and_normalise_slashes() {
        // SAFETY: a single-threaded test process for this variable.
        unsafe {
            std::env::set_var(
                "LEVELER_UPDATE_MIRRORS",
                " https://a.example , ,https://b.example/ ",
            )
        };
        let prefixes = mirror_prefixes();
        unsafe { std::env::remove_var("LEVELER_UPDATE_MIRRORS") };
        assert_eq!(
            prefixes,
            vec![
                "https://a.example/".to_string(),
                "https://b.example/".to_string()
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::parse_version;

    fn release(tag: &str, assets: &[&str]) -> Release {
        Release {
            tag: tag.to_string(),
            version: parse_version(tag).unwrap(),
            prerelease: false,
            assets: assets
                .iter()
                .map(|name| Asset {
                    name: (*name).to_string(),
                    download_url: format!("https://example.test/{name}"),
                })
                .collect(),
        }
    }

    #[test]
    fn selects_the_exact_asset_and_its_checksum() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz.sha256",
                "leveler-v1.0.0-x86_64-unknown-linux-gnu.tar.xz",
                "leveler-v1.0.0-x86_64-unknown-linux-gnu.tar.xz.sha256",
            ],
        );
        let picked = select_asset(&rel, "aarch64-apple-darwin").unwrap();
        assert_eq!(
            picked.asset_name,
            "leveler-v1.0.0-aarch64-apple-darwin.tar.xz"
        );
        assert!(picked.download_url.ends_with(".tar.xz"));
        assert!(picked.checksum_url.ends_with(".tar.xz.sha256"));
    }

    #[test]
    fn windows_selects_the_zip_never_a_tarball() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-x86_64-unknown-linux-gnu.tar.xz",
                "leveler-v1.0.0-x86_64-pc-windows-msvc.zip",
                "leveler-v1.0.0-x86_64-pc-windows-msvc.zip.sha256",
            ],
        );
        let picked = select_asset(&rel, "x86_64-pc-windows-msvc").unwrap();
        assert_eq!(
            picked.asset_name,
            "leveler-v1.0.0-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn a_missing_asset_fails_closed() {
        let rel = release("v1.0.0", &["leveler-v1.0.0-aarch64-apple-darwin.tar.xz"]);
        let err = select_asset(&rel, "x86_64-unknown-linux-gnu").unwrap_err();
        assert!(matches!(err, UpdateError::NoAsset { .. }), "{err}");
    }

    #[test]
    fn a_missing_checksum_fails_closed() {
        let rel = release("v1.0.0", &["leveler-v1.0.0-aarch64-apple-darwin.tar.xz"]);
        let err = select_asset(&rel, "aarch64-apple-darwin").unwrap_err();
        assert!(matches!(err, UpdateError::NoChecksum { .. }), "{err}");
    }

    #[test]
    fn a_duplicate_asset_name_is_rejected() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz.sha256",
            ],
        );
        let err = select_asset(&rel, "aarch64-apple-darwin").unwrap_err();
        assert!(matches!(err, UpdateError::Validation(_)), "{err}");
    }

    #[test]
    fn xz_is_preferred_when_both_formats_are_published() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz.sha256",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz.sha256",
            ],
        );
        let picked = select_asset(&rel, "aarch64-apple-darwin").unwrap();
        assert_eq!(
            picked.asset_name,
            "leveler-v1.0.0-aarch64-apple-darwin.tar.xz"
        );
    }

    /// Releases published before the xz switch carry only the gzip sibling.
    /// `leveler update --version <old tag>` still has to resolve them.
    #[test]
    fn an_older_release_falls_back_to_the_gzip_sibling() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz.sha256",
            ],
        );
        let picked = select_asset(&rel, "aarch64-apple-darwin").unwrap();
        assert_eq!(
            picked.asset_name,
            "leveler-v1.0.0-aarch64-apple-darwin.tar.gz"
        );
    }

    /// A release that carries the xz archive but not its checksum is broken.
    /// Installing the gzip sibling instead would hide that and install bytes
    /// the caller never selected.
    #[test]
    fn a_broken_xz_pair_fails_closed_instead_of_switching_format() {
        let rel = release(
            "v1.0.0",
            &[
                "leveler-v1.0.0-aarch64-apple-darwin.tar.xz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz",
                "leveler-v1.0.0-aarch64-apple-darwin.tar.gz.sha256",
            ],
        );
        let err = select_asset(&rel, "aarch64-apple-darwin").unwrap_err();
        assert!(matches!(err, UpdateError::NoChecksum { .. }), "{err}");
    }

    #[test]
    fn repo_url_is_normalized() {
        assert_eq!(
            repo_from_url("https://github.com/dengmengmian/CodeLeveler").as_deref(),
            Some("dengmengmian/CodeLeveler")
        );
        assert_eq!(
            repo_from_url("https://github.com/dengmengmian/CodeLeveler.git").as_deref(),
            Some("dengmengmian/CodeLeveler")
        );
        assert_eq!(
            repo_from_url("git@github.com:dengmengmian/CodeLeveler.git").as_deref(),
            Some("dengmengmian/CodeLeveler")
        );
        assert_eq!(repo_from_url("https://example.com/x/y"), None);
    }

    #[test]
    fn the_crate_repository_is_a_github_repo() {
        // The updater's owner/repo has exactly one source; if this fails, the
        // product has no release source and must not pretend otherwise.
        let repo = repo_from_url(env!("CARGO_PKG_REPOSITORY"));
        assert!(repo.is_some(), "{}", env!("CARGO_PKG_REPOSITORY"));
    }

    /// The observed real-world case: this repository's `v0.1.0-beta.1` was
    /// published with `prerelease: false`, so GitHub's `releases/latest`
    /// returns it. The updater must refuse it on the tag alone.
    #[test]
    fn a_hyphen_tag_is_never_stable_even_without_the_prerelease_flag() {
        let raw = |tag: &str, prerelease: bool, draft: bool| GhRelease {
            tag_name: tag.to_string(),
            prerelease,
            draft,
            assets: Vec::new(),
        };
        assert!(!is_stable_release(&raw("v0.1.0-beta.1", false, false)));
        assert!(!is_stable_release(&raw("v1.0.0-rc.1", false, false)));
        assert!(!is_stable_release(&raw("v1.1.0", true, false)));
        assert!(!is_stable_release(&raw("v1.1.0", false, true)));
        assert!(is_stable_release(&raw("v1.0.0", false, false)));
    }
}
