//! Official Skill marketplace backed by the vendors' own GitHub repositories.
//!
//! Sources (checked against the repositories on 2026-12-07):
//! - OpenAI: `openai/plugins` — the "Codex official" marketplace. Each plugin
//!   bundles its Skills under `plugins/<plugin>/skills/<skill>/`. The older
//!   `openai/skills` repository marks itself deprecated in its README.
//! - Anthropic: `anthropics/skills` — one directory per Skill under `skills/`.
//!
//! Listing resolves each repository's default branch to a commit and reads that
//! commit's git tree through the GitHub API, so the tree and every later file
//! download are pinned to the same version. The tree is cached in memory and
//! each source is cached and reported on its own, so a transient failure of one
//! source neither hides the other nor gets stored as a complete catalog. Each
//! catalog entry is cached separately for six hours.
//!
//! Every downloaded file is checked against the blob SHA recorded in the tree
//! before it is used. That check is what makes the CDN fallback safe: files are
//! tried on raw.githubusercontent.com first and then on jsDelivr's GitHub
//! mirror. The tree itself comes only from the GitHub API; a third-party mirror
//! of the listing would decide which blobs are "official", and no download
//! check can catch that.
//!
//! All requests follow the proxy configured in 设置 → 常规 → 网络代理. A failed
//! request names that route in its message, so a dead or slow proxy is
//! recognizable as the cause.
//!
//! Downloaded scripts are never executed; installation only copies files into
//! the managed Skill registry.

use flate2::read::MultiGzDecoder;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MARKETPLACE_CACHE_KEY: &str = "skill_marketplace_catalog_v2";
const CACHE_TTL_HOURS: i64 = 6;
/// GitHub allows 60 unauthenticated API requests per hour; the trees are large
/// and change rarely, so they are reused across listing, preview and install.
const TREE_TTL: Duration = Duration::from_secs(15 * 60);
/// Limit for a whole request, and for setting up one connection. A host that is
/// unreachable from some networks does not refuse connections, it never
/// answers, so the connection phase gets its own shorter limit before the next
/// download host is tried.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The OpenAI tree is about 2.5 MB of JSON, or about 350 KB with gzip.
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
/// Attempts for a GitHub API request. An intermittent proxy failure clears on
/// a second attempt; a timeout is not retried.
const API_ATTEMPTS: usize = 2;
/// A download host whose connection failed is skipped for this long, so a
/// multi-file install does not wait for the same timeout on every file.
const HOST_COOLDOWN: Duration = Duration::from_secs(5 * 60);
/// Download hosts in preference order. The jsDelivr entries are the same CDN
/// network behind different providers.
const FILE_HOSTS: [&str; 4] = [
    "raw.githubusercontent.com",
    "cdn.jsdelivr.net",
    "fastly.jsdelivr.net",
    "gcore.jsdelivr.net",
];
const MAX_PACKAGE_FILES: usize = 200;
const MAX_PACKAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TEXT_BYTES: u64 = 256 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 400;
const MAX_CAUSE_CHARS: usize = 160;

#[derive(Clone, Copy)]
enum Layout {
    /// `<root>/<skill>/SKILL.md`
    Skills,
    /// `plugins/<plugin>/skills/<skill>/SKILL.md`
    Plugins,
}

#[derive(Clone, Copy)]
struct MarketplaceSource {
    id: &'static str,
    label: &'static str,
    owner: &'static str,
    repo: &'static str,
    revision: &'static str,
    layout: Layout,
}

const SOURCES: [MarketplaceSource; 2] = [
    MarketplaceSource {
        id: "openai",
        label: "OpenAI",
        owner: "openai",
        repo: "plugins",
        revision: "main",
        layout: Layout::Plugins,
    },
    MarketplaceSource {
        id: "anthropic",
        label: "Anthropic",
        owner: "anthropics",
        repo: "skills",
        revision: "main",
        layout: Layout::Skills,
    },
];

/// One Skill directory inside a repository.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MarketplaceSkillRef {
    /// `<source id>:<directory path>`，预览与安装都用它定位。
    pub id: String,
    pub name: String,
    pub path: String,
    pub url: String,
    pub file_count: usize,
}

/// A catalog card: a single Skill, or a plugin that bundles several Skills.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MarketplaceSkill {
    pub id: String,
    pub source: String,
    pub source_label: String,
    /// `plugin`：一组技能的合集；`skill`：单个技能。
    pub kind: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub category: Option<String>,
    pub repository_url: String,
    pub skill_url: String,
    pub skills: Vec<MarketplaceSkillRef>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MarketplaceCatalog {
    pub items: Vec<MarketplaceSkill>,
    pub fetched_at: Option<String>,
    pub from_cache: bool,
    /// 每个来源单独报告：哪个来源加载失败、为什么、是否正在显示上次的结果。
    pub warnings: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MarketplaceSkillPreview {
    pub skill: MarketplaceSkillRef,
    pub content: String,
    /// 写入共享库时使用的名称：SKILL.md 的 `name`，缺失或非法时用目录名。
    pub install_name: String,
    pub installed: bool,
    pub files: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SourceCache {
    items: Vec<MarketplaceSkill>,
    fetched_at: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct MarketplaceCache {
    sources: HashMap<String, SourceCache>,
}

/// `GET /git/ref/heads/<branch>`: the commit a branch currently points to.
#[derive(Deserialize)]
struct GitRefResponse {
    object: GitRefObject,
}

#[derive(Deserialize)]
struct GitRefObject {
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

#[derive(Clone, Deserialize)]
struct GitTreeResponse {
    tree: Vec<GitTreeEntry>,
    truncated: bool,
}

#[derive(Clone, Deserialize)]
struct GitTreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    sha: String,
    mode: String,
    size: Option<u64>,
}

/// One repository tree as read from GitHub, pinned to the commit it belongs to.
struct RepoSnapshot {
    fetched: Instant,
    /// Commit SHA. Downloads address this commit rather than the branch name:
    /// the branch moves on, and a mirror would then serve another version of
    /// a file than the one the tree describes.
    commit: String,
    tree: Arc<Vec<GitTreeEntry>>,
}

/// A GitHub API response before its body is decoded.
struct ApiResponse {
    status: reqwest::StatusCode,
    gzipped: bool,
    bytes: Vec<u8>,
}

/// What a failed request says about the route; it decides the advice given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Connect,
    Timeout,
    Other,
}

#[derive(Clone)]
struct SkillDir {
    name: String,
    path: String,
    files: Vec<GitTreeEntry>,
}

enum SourceOutcome {
    Fresh,
    Fetched(Vec<MarketplaceSkill>),
    Failed(String),
}

fn source_by_id(id: &str) -> Result<MarketplaceSource, String> {
    SOURCES
        .iter()
        .copied()
        .find(|source| source.id == id)
        .ok_or_else(|| "unsupported marketplace source".to_string())
}

/// Follows 设置 → 常规 → 网络代理 like every other outbound client in the app.
fn marketplace_client() -> Result<reqwest::Client, String> {
    crate::network_proxy::builder()
        .user_agent(concat!("HiveDock/", env!("CARGO_PKG_VERSION"), " skill-marketplace"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())
}

fn tree_cache() -> &'static Mutex<HashMap<String, Arc<RepoSnapshot>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<RepoSnapshot>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Download hosts whose connection failed recently.
fn failed_hosts() -> &'static Mutex<HashMap<String, Instant>> {
    static FAILED: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    FAILED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn api_url(source: MarketplaceSource, tail: &str) -> String {
    format!(
        "https://api.github.com/repos/{}/{}{tail}",
        source.owner, source.repo
    )
}

/// One file at a fixed commit, on each download host in preference order.
fn file_urls(source: MarketplaceSource, commit: &str, path: &str) -> Vec<String> {
    let MarketplaceSource { owner, repo, .. } = source;
    FILE_HOSTS
        .iter()
        .map(|host| match *host {
            "raw.githubusercontent.com" => {
                format!("https://{host}/{owner}/{repo}/{commit}/{path}")
            }
            // jsDelivr mirrors GitHub repositories by owner, repo and commit.
            _ => format!("https://{host}/gh/{owner}/{repo}@{commit}/{path}"),
        })
        .collect()
}

fn repository_url(source: MarketplaceSource) -> String {
    format!("https://github.com/{}/{}", source.owner, source.repo)
}

fn folder_url(source: MarketplaceSource, directory: &str) -> String {
    format!(
        "https://github.com/{}/{}/tree/{}/{}",
        source.owner, source.repo, source.revision, directory
    )
}

/// Git identifies a blob by SHA-1 over `blob <size>\0<content>`. The tree API
/// records this value for every file, which lets us verify any download.
fn git_blob_sha1(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Unauthenticated GitHub API calls are limited to 60 per hour.
fn rate_limit_message(status: reqwest::StatusCode) -> Option<String> {
    let limited = status == reqwest::StatusCode::FORBIDDEN
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
    limited.then(|| {
        format!(
            "GitHub 接口拒绝了请求（{status}）。未登录时每小时只能请求 60 次，额度用完请稍后再试"
        )
    })
}

fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

impl ApiResponse {
    /// The body with transport compression removed.
    fn decoded(self) -> Result<Vec<u8>, String> {
        if !self.gzipped {
            return Ok(self.bytes);
        }
        inflate_gzip(&self.bytes)
    }
}

/// Decompress a gzip body, refusing anything above the index size limit.
fn inflate_gzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_INDEX_BYTES {
        return Err("GitHub 接口的响应超过大小上限".into());
    }
    let mut out = Vec::new();
    MultiGzDecoder::new(bytes)
        .take(MAX_INDEX_BYTES as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|error| format!("GitHub 接口的响应无法解压：{error}"))?;
    if out.len() > MAX_INDEX_BYTES {
        return Err("GitHub 接口的响应超过大小上限".into());
    }
    Ok(out)
}

/// GET a GitHub API endpoint. Only the tree asks for gzip: it is the one large
/// response, so the client is spared a general decompression layer.
async fn api_get(
    client: &reqwest::Client,
    url: &str,
    gzip: bool,
) -> Result<ApiResponse, reqwest::Error> {
    let mut request = client.get(url);
    if gzip {
        request = request.header(reqwest::header::ACCEPT_ENCODING, "gzip");
    }
    let response = request.send().await?;
    let status = response.status();
    let gzipped = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"gzip"));
    let bytes = response.bytes().await?.to_vec();
    Ok(ApiResponse {
        status,
        gzipped,
        bytes,
    })
}

/// A GitHub API GET with one retry when the connection itself fails. An
/// intermittent proxy failure clears on the second attempt; a timeout is not
/// retried, it has already cost the user its full duration.
async fn api_request(
    client: &reqwest::Client,
    url: &str,
    gzip: bool,
) -> Result<ApiResponse, reqwest::Error> {
    let mut attempt = 1;
    loop {
        match api_get(client, url, gzip).await {
            Err(error) if error.is_connect() && attempt < API_ATTEMPTS => attempt += 1,
            outcome => return outcome,
        }
    }
}

/// A GitHub API GET as its decoded body. The status responses every endpoint
/// has in common are reported here.
async fn api_body(client: &reqwest::Client, url: &str, gzip: bool) -> Result<Vec<u8>, String> {
    let response = api_request(client, url, gzip)
        .await
        .map_err(|error| network_failure("GitHub 接口", error))?;
    if let Some(message) = rate_limit_message(response.status) {
        return Err(message);
    }
    if !response.status.is_success() {
        return Err(format!("GitHub 接口返回 {}", response.status));
    }
    response.decoded()
}

/// Parse a GitHub API body. serde's message names a type mismatch and a
/// position in the document; the request URL never appears in it.
fn parse_api_body<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|error| {
        format!(
            "GitHub 接口响应无法解析：{}",
            single_line(&error.to_string(), MAX_CAUSE_CHARS)
        )
    })
}

/// Resolve the branch to a commit, so that the tree and the files downloaded
/// against it describe the same version.
async fn resolve_commit(
    client: &reqwest::Client,
    source: MarketplaceSource,
) -> Result<String, String> {
    let url = api_url(source, &format!("/git/ref/heads/{}", source.revision));
    let bytes = api_body(client, &url, false).await?;
    let response: GitRefResponse = parse_api_body(&bytes)?;
    let GitRefObject { kind, sha } = response.object;
    if kind != "commit" || !is_commit_sha(&sha) {
        return Err("GitHub 接口没有返回有效的提交号".into());
    }
    Ok(sha)
}

async fn fetch_tree_remote(
    client: &reqwest::Client,
    source: MarketplaceSource,
) -> Result<RepoSnapshot, String> {
    let commit = resolve_commit(client, source).await?;
    let url = api_url(source, &format!("/git/trees/{commit}?recursive=1"));
    let bytes = api_body(client, &url, true).await?;
    let response: GitTreeResponse = parse_api_body(&bytes)?;
    if response.truncated {
        return Err("仓库文件过多，GitHub 返回了不完整的索引".into());
    }
    Ok(RepoSnapshot {
        fetched: Instant::now(),
        commit,
        tree: Arc::new(response.tree),
    })
}

/// The deepest error in the chain. reqwest's own layers only say things like
/// "client error (Connect)"; the actual cause (connection refused, a SOCKS
/// failure, a certificate error) sits at the bottom.
fn root_cause(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut current = error;
    let mut cause = None;
    while let Some(source) = current.source() {
        cause = Some(source);
        current = source;
    }
    cause.map(|cause| single_line(&cause.to_string(), MAX_CAUSE_CHARS))
}

/// Describe a failed request so the user can tell which hop broke: the target,
/// whether it went through the configured proxy, and the underlying cause.
/// reqwest's own message embeds the full request URL, so it is not shown.
fn network_failure(target: &str, error: reqwest::Error) -> String {
    let failure = if error.is_timeout() {
        Failure::Timeout
    } else if error.is_connect() {
        Failure::Connect
    } else {
        Failure::Other
    };
    failure_text(
        target,
        crate::network_proxy::https_proxy_display().as_deref(),
        failure,
        root_cause(&error).as_deref(),
    )
}

fn failure_text(
    target: &str,
    proxy: Option<&str>,
    failure: Failure,
    cause: Option<&str>,
) -> String {
    let settings = "「设置 → 常规 → 网络代理」";
    let detail = |separator: &str| {
        cause.map_or_else(String::new, |cause| format!("{separator}{cause}"))
    };
    // 直连失败时网络本身多半到不了目标，提示用户可以改走代理。
    let unreachable = format!("当前网络可能无法访问 {target}，可在{settings}中配置代理");
    match (failure, proxy) {
        (Failure::Timeout, Some(proxy)) => format!(
            "经代理 {proxy} 连接 {target} 超时。代理节点过慢或不可用，可到{settings}更换"
        ),
        (Failure::Timeout, None) => format!("直连 {target} 超时。{unreachable}"),
        (Failure::Connect, Some(proxy)) => format!(
            "无法经代理 {proxy} 连接 {target}{}。请到{settings}更换代理或节点",
            detail("：")
        ),
        (Failure::Connect, None) => {
            format!("无法直连 {target}{}。{unreachable}", detail("："))
        }
        (Failure::Other, _) => match cause {
            Some(cause) => format!("{target} 请求失败：{cause}"),
            None => format!("{target} 请求失败"),
        },
    }
}

fn download_host(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_lowercase()))
        .unwrap_or_else(|| "下载站点".to_string())
}

/// A host whose connection failed a moment ago is skipped until its cooldown
/// ends. raw.githubusercontent.com is not refused on some networks, it simply
/// never answers; without this, every file of an install would wait for the
/// same timeout before falling back to the mirror.
fn host_cooling_down(url: &str) -> bool {
    let host = download_host(url);
    let failed = failed_hosts()
        .lock()
        .ok()
        .and_then(|hosts| hosts.get(&host).copied());
    is_cooling_down(failed, Instant::now())
}

/// Judged against a supplied instant so the end of the cooldown can be tested.
fn is_cooling_down(failed: Option<Instant>, now: Instant) -> bool {
    failed.is_some_and(|failed| now.saturating_duration_since(failed) < HOST_COOLDOWN)
}

/// The download hosts to try for one file. The cooldown only changes the
/// order: when every host is cooling down the network itself has just had
/// trouble, and the full list is tried again rather than reporting no host.
fn hosts_to_try(all: Vec<String>) -> Vec<String> {
    let ready: Vec<String> = all
        .iter()
        .filter(|url| !host_cooling_down(url))
        .cloned()
        .collect();
    if ready.is_empty() {
        all
    } else {
        ready
    }
}

/// Record a host's connection failure, or clear it after a verified download.
fn set_host_failure(url: &str, failed: Option<Instant>) {
    let host = download_host(url);
    if let Ok(mut hosts) = failed_hosts().lock() {
        match failed {
            Some(failed) => {
                hosts.insert(host, failed);
            }
            None => {
                hosts.remove(&host);
            }
        }
    }
}

async fn load_tree(
    client: &reqwest::Client,
    source: MarketplaceSource,
    force_refresh: bool,
) -> Result<Arc<RepoSnapshot>, String> {
    if !force_refresh {
        if let Ok(cache) = tree_cache().lock() {
            if let Some(cached) = cache.get(source.id) {
                if cached.fetched.elapsed() < TREE_TTL {
                    return Ok(Arc::clone(cached));
                }
            }
        }
    }
    let snapshot = Arc::new(fetch_tree_remote(client, source).await?);
    if let Ok(mut cache) = tree_cache().lock() {
        cache.insert(source.id.to_string(), Arc::clone(&snapshot));
    }
    Ok(snapshot)
}

/// Download one file listed in the tree and verify it against the recorded
/// blob SHA. The download hosts are tried in preference order, and every one
/// of them is skipped while its connection failure is in cooldown.
async fn fetch_blob(
    client: &reqwest::Client,
    source: MarketplaceSource,
    snapshot: &RepoSnapshot,
    path: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let entry = snapshot
        .tree
        .iter()
        .find(|entry| entry.kind == "blob" && entry.path == path)
        .ok_or_else(|| format!("仓库索引中没有 {path}"))?;
    if entry.size.unwrap_or(0) > max_bytes {
        return Err(format!("{path} 超过大小上限"));
    }
    let mut last_error = String::from("没有可用的下载站点");
    for url in hosts_to_try(file_urls(source, &snapshot.commit, path)) {
        let host = download_host(&url);
        let response = match client.get(&url).send().await {
            Ok(response) => response,
            Err(error) => {
                if error.is_connect() || error.is_timeout() {
                    set_host_failure(&url, Some(Instant::now()));
                }
                last_error = network_failure(&host, error);
                continue;
            }
        };
        if !response.status().is_success() {
            last_error = format!("{host} 返回 HTTP {}", response.status());
            continue;
        }
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(error) => {
                last_error = network_failure(&host, error);
                continue;
            }
        };
        if bytes.len() as u64 > max_bytes {
            return Err(format!("{path} 超过大小上限"));
        }
        if git_blob_sha1(&bytes) != entry.sha {
            last_error = format!("{host} 返回的内容与 GitHub 索引不一致");
            continue;
        }
        set_host_failure(&url, None);
        return Ok(bytes.to_vec());
    }
    Err(format!("下载 {path} 失败：{last_error}"))
}

/// Best-effort text used for descriptions: any failure yields `None` instead
/// of failing the whole catalog.
async fn text_at(
    client: &reqwest::Client,
    source: MarketplaceSource,
    snapshot: &RepoSnapshot,
    path: &str,
) -> Option<String> {
    let bytes = fetch_blob(client, source, snapshot, path, MAX_TEXT_BYTES)
        .await
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_safe_slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn files_under(tree: &[GitTreeEntry], directory: &str) -> Vec<GitTreeEntry> {
    let root = format!("{directory}/");
    tree.iter()
        .filter(|entry| entry.kind == "blob" && entry.path.starts_with(&root))
        .cloned()
        .collect()
}

/// Direct `<root>/<skill>/SKILL.md` children. Nested and hidden directories are
/// not separate Skills: they ship inside their parent's package.
fn skill_dirs_under(tree: &[GitTreeEntry], root: &str) -> Vec<SkillDir> {
    let marker = format!("{root}/");
    let mut dirs: BTreeMap<String, SkillDir> = BTreeMap::new();
    for entry in tree {
        if entry.kind != "blob" {
            continue;
        }
        let Some(rest) = entry.path.strip_prefix(&marker) else {
            continue;
        };
        let Some((name, tail)) = rest.split_once('/') else {
            continue;
        };
        if tail != "SKILL.md" || name.starts_with('.') || !is_safe_slug(name) {
            continue;
        }
        dirs.entry(name.to_string()).or_insert_with(|| SkillDir {
            name: name.to_string(),
            path: format!("{root}/{name}"),
            files: Vec::new(),
        });
    }
    finish_dirs(dirs, tree)
}

/// `plugins/<plugin>/skills/<skill>/SKILL.md`, grouped by plugin and sorted.
fn plugin_skill_dirs(tree: &[GitTreeEntry]) -> BTreeMap<String, Vec<SkillDir>> {
    let mut plugins: BTreeMap<String, BTreeMap<String, SkillDir>> = BTreeMap::new();
    for entry in tree {
        if entry.kind != "blob" {
            continue;
        }
        let Some(rest) = entry.path.strip_prefix("plugins/") else {
            continue;
        };
        let parts = rest.split('/').collect::<Vec<_>>();
        if parts.len() != 4 || parts[1] != "skills" || parts[3] != "SKILL.md" {
            continue;
        }
        let (plugin, skill) = (parts[0], parts[2]);
        if !is_safe_slug(plugin) || !is_safe_slug(skill) {
            continue;
        }
        plugins
            .entry(plugin.to_string())
            .or_default()
            .entry(skill.to_string())
            .or_insert_with(|| SkillDir {
                name: skill.to_string(),
                path: format!("plugins/{plugin}/skills/{skill}"),
                files: Vec::new(),
            });
    }
    plugins
        .into_iter()
        .map(|(plugin, dirs)| (plugin, finish_dirs(dirs, tree)))
        .collect()
}

fn finish_dirs(dirs: BTreeMap<String, SkillDir>, tree: &[GitTreeEntry]) -> Vec<SkillDir> {
    dirs.into_values()
        .map(|mut dir| {
            dir.files = files_under(tree, &dir.path);
            dir
        })
        .collect()
}

fn skill_ref(source: MarketplaceSource, dir: &SkillDir) -> MarketplaceSkillRef {
    MarketplaceSkillRef {
        id: format!("{}:{}", source.id, dir.path),
        name: dir.name.clone(),
        path: dir.path.clone(),
        url: folder_url(source, &dir.path),
        file_count: dir.files.len(),
    }
}

fn single_line(value: &str, max_chars: usize) -> String {
    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    cut.push('…');
    cut
}

fn parse_description(content: &str) -> String {
    let Some(frontmatter) = content
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---").map(|(head, _)| head))
    else {
        return String::new();
    };
    let lines = frontmatter.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        let Some(value) = line.trim_end().strip_prefix("description:") else {
            continue;
        };
        let value = value.trim();
        if !value.is_empty() && !matches!(value, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            return value.trim_matches(['\'', '"']).trim().to_string();
        }
        let mut parts = Vec::new();
        for next in lines.iter().skip(index + 1) {
            if next.trim().is_empty() {
                continue;
            }
            if next.starts_with(' ') || next.starts_with('\t') {
                parts.push(next.trim().to_string());
            } else {
                break;
            }
        }
        return parts.join(" ");
    }
    String::new()
}

/// Single-line frontmatter field; `name` never spans lines.
fn frontmatter_field(content: &str, key: &str) -> Option<String> {
    let frontmatter = content
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---").map(|(head, _)| head))?;
    let prefix = format!("{key}:");
    frontmatter.lines().find_map(|line| {
        let value = line.trim_end().strip_prefix(&prefix)?.trim();
        let value = value.trim_matches(['\'', '"']).trim();
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// The shared library names a Skill after its frontmatter `name` whenever that
/// is a usable slug; this mirrors how the registry derives names on import.
fn install_name_for(folder: &str, skill_md: Option<&[u8]>) -> String {
    let content = skill_md.map(String::from_utf8_lossy);
    content
        .as_deref()
        .and_then(|text| frontmatter_field(text, "name"))
        .filter(|name| is_safe_slug(name))
        .unwrap_or_else(|| folder.to_string())
}

fn is_installed(namespace: &str, name: &str) -> bool {
    crate::skill_registry::skill_list_impl()
        .map(|skills| {
            skills
                .iter()
                .any(|skill| skill.source == namespace && skill.name == name)
        })
        .unwrap_or(false)
}

async fn plugin_items(
    client: &reqwest::Client,
    source: MarketplaceSource,
    snapshot: &Arc<RepoSnapshot>,
) -> Vec<MarketplaceSkill> {
    let categories = marketplace_categories(client, source, snapshot).await;
    stream::iter(plugin_skill_dirs(&snapshot.tree).into_iter().map(|(plugin, dirs)| {
        let client = client.clone();
        let snapshot = Arc::clone(snapshot);
        let categories = categories.clone();
        async move {
            let manifest_path = format!("plugins/{plugin}/.codex-plugin/plugin.json");
            let manifest = text_at(&client, source, &snapshot, &manifest_path)
                .await
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let description = manifest
                .as_ref()
                .and_then(|value| value.get("description"))
                .and_then(Value::as_str)
                .map(|value| single_line(value, MAX_DESCRIPTION_CHARS))
                .unwrap_or_default();
            MarketplaceSkill {
                id: format!("{}:plugin/{plugin}", source.id),
                source: source.id.to_string(),
                source_label: source.label.to_string(),
                kind: "plugin".into(),
                name: plugin.clone(),
                description,
                category: categories.get(&plugin).cloned(),
                repository_url: repository_url(source),
                skill_url: folder_url(source, &format!("plugins/{plugin}")),
                skills: dirs.iter().map(|dir| skill_ref(source, dir)).collect(),
            }
        }
    }))
    .buffer_unordered(6)
    .collect::<Vec<_>>()
    .await
}

/// Plugin categories come from the repository's own marketplace manifest.
async fn marketplace_categories(
    client: &reqwest::Client,
    source: MarketplaceSource,
    snapshot: &RepoSnapshot,
) -> HashMap<String, String> {
    let Some(text) =
        text_at(client, source, snapshot, ".agents/plugins/marketplace.json").await
    else {
        return HashMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return HashMap::new();
    };
    value
        .get("plugins")
        .and_then(Value::as_array)
        .map(|plugins| {
            plugins
                .iter()
                .filter_map(|plugin| {
                    let name = plugin.get("name")?.as_str()?;
                    let category = plugin.get("category")?.as_str()?;
                    Some((name.to_string(), category.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn skill_items(
    client: &reqwest::Client,
    source: MarketplaceSource,
    snapshot: &Arc<RepoSnapshot>,
) -> Vec<MarketplaceSkill> {
    stream::iter(skill_dirs_under(&snapshot.tree, "skills").into_iter().map(|dir| {
        let client = client.clone();
        let snapshot = Arc::clone(snapshot);
        async move {
            let skill_md = format!("{}/SKILL.md", dir.path);
            let description = text_at(&client, source, &snapshot, &skill_md)
                .await
                .map(|content| single_line(&parse_description(&content), MAX_DESCRIPTION_CHARS))
                .unwrap_or_default();
            MarketplaceSkill {
                id: format!("{}:{}", source.id, dir.path),
                source: source.id.to_string(),
                source_label: source.label.to_string(),
                kind: "skill".into(),
                name: dir.name.clone(),
                description,
                category: None,
                repository_url: repository_url(source),
                skill_url: folder_url(source, &dir.path),
                skills: vec![skill_ref(source, &dir)],
            }
        }
    }))
    .buffer_unordered(6)
    .collect::<Vec<_>>()
    .await
}

async fn fetch_source_items(source: MarketplaceSource, refresh: bool) -> Result<Vec<MarketplaceSkill>, String> {
    let client = marketplace_client()?;
    let snapshot = load_tree(&client, source, refresh).await?;
    let mut items = match source.layout {
        Layout::Plugins => plugin_items(&client, source, &snapshot).await,
        Layout::Skills => skill_items(&client, source, &snapshot).await,
    };
    items.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(items)
}

/// Fold one round of per-source results into the cache. A failed source keeps
/// its previous entry instead of being dropped, so the next listing shows it
/// again and retries it.
fn merge_catalog(
    cache: &mut MarketplaceCache,
    outcomes: Vec<(MarketplaceSource, SourceOutcome)>,
    now: &str,
) -> (Vec<MarketplaceSkill>, Vec<String>, bool) {
    let mut warnings = Vec::new();
    let mut fetched_any = false;
    for (source, outcome) in outcomes {
        match outcome {
            SourceOutcome::Fresh => {}
            SourceOutcome::Fetched(items) => {
                fetched_any = true;
                cache.sources.insert(
                    source.id.to_string(),
                    SourceCache {
                        items,
                        fetched_at: now.to_string(),
                    },
                );
            }
            SourceOutcome::Failed(error) => {
                if cache.sources.contains_key(source.id) {
                    warnings.push(format!(
                        "{} 目录刷新失败，正在显示上次的结果。{}",
                        source.label, error
                    ));
                } else {
                    warnings.push(format!("{} 目录加载失败。{}", source.label, error));
                }
            }
        }
    }
    let items = SOURCES
        .iter()
        .filter_map(|source| cache.sources.get(source.id))
        .flat_map(|cached| cached.items.iter().cloned())
        .collect();
    (items, warnings, fetched_any)
}

fn read_cache() -> Option<MarketplaceCache> {
    crate::telemetry_store::shared_store()?.app_setting_get(MARKETPLACE_CACHE_KEY)
}

fn cache_is_fresh(cache: &SourceCache) -> bool {
    chrono::DateTime::parse_from_rfc3339(&cache.fetched_at)
        .map(|fetched| {
            chrono::Utc::now()
                .signed_duration_since(fetched.with_timezone(&chrono::Utc))
                .num_hours()
                < CACHE_TTL_HOURS
        })
        .unwrap_or(false)
}

#[tauri::command]
pub async fn skill_marketplace_list(refresh: bool) -> Result<MarketplaceCatalog, String> {
    let mut cache = read_cache().unwrap_or_default();
    // `async move` 会按值捕获：先取出共享引用，缓存本体才能在 await 之后继续可变借用。
    let cached = &cache;
    let outcomes =
        futures_util::future::join_all(SOURCES.into_iter().map(|source| async move {
            if !refresh && cached.sources.get(source.id).is_some_and(cache_is_fresh) {
                return (source, SourceOutcome::Fresh);
            }
            (
                source,
                match fetch_source_items(source, refresh).await {
                    Ok(items) => SourceOutcome::Fetched(items),
                    Err(error) => SourceOutcome::Failed(error),
                },
            )
        }))
        .await;
    let now = chrono::Utc::now().to_rfc3339();
    let (items, warnings, fetched_any) = merge_catalog(&mut cache, outcomes, &now);
    if fetched_any {
        if let Some(store) = crate::telemetry_store::shared_store() {
            let _ = store.app_setting_set(MARKETPLACE_CACHE_KEY, &cache);
        }
    }
    let fetched_at = cache
        .sources
        .values()
        .map(|cached| cached.fetched_at.clone())
        .max();
    Ok(MarketplaceCatalog {
        items,
        fetched_at,
        from_cache: !fetched_any,
        warnings,
    })
}

/// Resolve `<source id>:<directory path>` back to a directory that is listed in
/// the official tree. Anything outside the catalog is rejected here.
async fn select_skill_dir(
    source_id: &str,
    skill_id: &str,
) -> Result<(MarketplaceSource, Arc<RepoSnapshot>, SkillDir), String> {
    let source = source_by_id(source_id)?;
    let client = marketplace_client()?;
    let snapshot = load_tree(&client, source, false).await?;
    let path = skill_id
        .strip_prefix(&format!("{}:", source.id))
        .ok_or("技能标识无效")?;
    let dir = match source.layout {
        Layout::Plugins => plugin_skill_dirs(&snapshot.tree)
            .into_values()
            .flatten()
            .find(|dir| dir.path == path),
        Layout::Skills => skill_dirs_under(&snapshot.tree, "skills")
            .into_iter()
            .find(|dir| dir.path == path),
    }
    .ok_or("该技能不在官方目录中，请刷新目录后重试")?;
    Ok((source, snapshot, dir))
}

#[tauri::command]
pub async fn skill_marketplace_preview(
    source: String,
    skill_id: String,
) -> Result<MarketplaceSkillPreview, String> {
    let (source_config, snapshot, dir) = select_skill_dir(&source, &skill_id).await?;
    let client = marketplace_client()?;
    let content = fetch_blob(
        &client,
        source_config,
        &snapshot,
        &format!("{}/SKILL.md", dir.path),
        MAX_FILE_BYTES,
    )
    .await?;
    let install_name = install_name_for(&dir.name, Some(content.as_slice()));
    Ok(MarketplaceSkillPreview {
        skill: skill_ref(source_config, &dir),
        content: String::from_utf8_lossy(&content).into_owned(),
        installed: is_installed(&format!("market-{}", source_config.id), &install_name),
        install_name,
        files: package_files(&dir)?,
    })
}

fn package_files(dir: &SkillDir) -> Result<Vec<String>, String> {
    let root = format!("{}/", dir.path);
    let mut files = dir
        .files
        .iter()
        .map(|entry| {
            entry
                .path
                .strip_prefix(&root)
                .and_then(safe_relative_path)
                .map(|path| path.to_string_lossy().into_owned())
                .ok_or_else(|| format!("技能包包含不安全路径：{}", entry.path))
        })
        .collect::<Result<Vec<_>, String>>()?;
    files.sort();
    Ok(files)
}

fn safe_relative_path(value: &str) -> Option<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() || value.is_empty() {
        return None;
    }
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    Some(path.to_path_buf())
}

#[tauri::command]
pub async fn skill_marketplace_install(
    source: String,
    skill_id: String,
) -> Result<crate::skill_registry::SkillItem, String> {
    let (source_config, snapshot, dir) = select_skill_dir(&source, &skill_id).await?;
    if dir.files.len() > MAX_PACKAGE_FILES {
        return Err(format!(
            "技能包含 {} 个文件，超过安全上限",
            dir.files.len()
        ));
    }
    if dir
        .files
        .iter()
        .any(|entry| !matches!(entry.mode.as_str(), "100644" | "100755"))
    {
        return Err("技能包包含不支持的符号链接或特殊文件".into());
    }
    let total_size = dir.files.iter().map(|entry| entry.size.unwrap_or(0)).sum::<u64>();
    if total_size > MAX_PACKAGE_BYTES {
        return Err("技能包超过 10 MB 安全上限".into());
    }

    let package_root = format!("{}/", dir.path);
    let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
    let skill_dir = temp.path().join(&dir.name);
    let client = marketplace_client()?;
    let mut downloaded_bytes = 0_u64;
    let mut skill_md: Option<Vec<u8>> = None;
    for entry in &dir.files {
        let relative = entry
            .path
            .strip_prefix(&package_root)
            .and_then(safe_relative_path)
            .ok_or_else(|| format!("技能包包含不安全路径：{}", entry.path))?;
        let bytes =
            fetch_blob(&client, source_config, &snapshot, &entry.path, MAX_FILE_BYTES).await?;
        downloaded_bytes += bytes.len() as u64;
        if downloaded_bytes > MAX_PACKAGE_BYTES {
            return Err("技能包实际下载内容超过 10 MB 安全上限".into());
        }
        if relative.as_path() == Path::new("SKILL.md") {
            skill_md = Some(bytes.clone());
        }
        let target = skill_dir.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&target, bytes).map_err(|error| error.to_string())?;
    }
    let skill_md = skill_md.ok_or("技能包中没有 SKILL.md")?;
    let install_name = install_name_for(&dir.name, Some(skill_md.as_slice()));
    crate::skill_registry::import_marketplace_skill(
        &format!("market-{}", source_config.id),
        &install_name,
        &skill_dir,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn blob(path: &str) -> GitTreeEntry {
        GitTreeEntry {
            path: path.into(),
            kind: "blob".into(),
            sha: "0".repeat(40),
            mode: "100644".into(),
            size: Some(1),
        }
    }

    fn item(name: &str) -> MarketplaceSkill {
        MarketplaceSkill {
            id: name.into(),
            source: "openai".into(),
            source_label: "OpenAI".into(),
            kind: "skill".into(),
            name: name.into(),
            description: String::new(),
            category: None,
            repository_url: String::new(),
            skill_url: String::new(),
            skills: Vec::new(),
        }
    }

    #[test]
    fn blob_hash_matches_git() {
        assert_eq!(
            git_blob_sha1(b""),
            "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
        );
        assert_eq!(
            git_blob_sha1(b"hello"),
            "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0"
        );
        assert_eq!(
            git_blob_sha1(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn skill_repository_lists_only_direct_children() {
        let tree = vec![
            blob("skills/demo/SKILL.md"),
            blob("skills/demo/references/guide.md"),
            blob("skills/demo/nested/SKILL.md"),
            blob("skills/.system/hidden/SKILL.md"),
            blob("README.md"),
        ];
        let dirs = skill_dirs_under(&tree, "skills");
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].name, "demo");
        assert_eq!(dirs[0].path, "skills/demo");
        // 子目录里的文件随技能包一起安装，嵌套的 SKILL.md 不单列。
        assert_eq!(dirs[0].files.len(), 3);
        assert!(package_files(&dirs[0]).unwrap().contains(&"references/guide.md".to_string()));
    }

    #[test]
    fn plugin_repository_groups_skills_by_plugin() {
        let tree = vec![
            blob("plugins/figma/skills/figma-use/SKILL.md"),
            blob("plugins/figma/skills/figma-use/scripts/run.py"),
            blob("plugins/figma/skills/figma-use/sub/SKILL.md"),
            blob("plugins/vercel/skills/web/SKILL.md"),
            blob("plugins/plugin-eval/fixtures/demo/skills/x/SKILL.md"),
            blob(".agents/plugins/marketplace.json"),
        ];
        let plugins = plugin_skill_dirs(&tree);
        let names = plugins.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names, vec!["figma", "vercel"]);
        let figma = &plugins["figma"];
        assert_eq!(figma.len(), 1);
        assert_eq!(figma[0].path, "plugins/figma/skills/figma-use");
        assert_eq!(figma[0].files.len(), 3);
        // 测试夹具目录不是顶层插件技能。
        assert!(!plugins.contains_key("plugin-eval"));
    }

    #[test]
    fn install_name_prefers_frontmatter_and_falls_back_to_folder() {
        let named: &[u8] = b"---\nname: zoom-contact-center-web\ndescription: \"Zoom\"\n---\n# Zoom";
        assert_eq!(install_name_for("web", Some(named)), "zoom-contact-center-web");
        let quoted: &[u8] = b"---\nname: 'figma-use'\n---\n";
        assert_eq!(install_name_for("folder", Some(quoted)), "figma-use");
        let unsafe_name: &[u8] = b"---\nname: '../escape'\n---\n";
        assert_eq!(install_name_for("folder", Some(unsafe_name)), "folder");
        assert_eq!(install_name_for("folder", None), "folder");
    }

    #[test]
    fn official_sources_are_the_current_repositories() {
        // openai/skills 已在 README 中标记弃用；OpenAI 的现行来源是 plugins 仓库。
        let openai = source_by_id("openai").unwrap();
        assert_eq!((openai.owner, openai.repo), ("openai", "plugins"));
        assert!(matches!(openai.layout, Layout::Plugins));
        let anthropic = source_by_id("anthropic").unwrap();
        assert_eq!((anthropic.owner, anthropic.repo), ("anthropics", "skills"));
        assert!(source_by_id("openai/skills").is_err());
    }

    #[test]
    fn a_failed_source_keeps_its_previous_entry_and_is_reported() {
        let mut cache = MarketplaceCache::default();
        let (items, warnings, fetched) = merge_catalog(
            &mut cache,
            vec![
                (SOURCES[0], SourceOutcome::Fetched(vec![item("figma")])),
                (SOURCES[1], SourceOutcome::Failed("GitHub 接口返回 403".into())),
            ],
            "2026-12-07T00:00:00Z",
        );
        assert!(fetched);
        assert_eq!(items.len(), 1);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Anthropic 目录加载失败"));
        assert!(warnings[0].contains("403"));

        // 上一轮成功的 Anthropic 结果在刷新失败时继续显示。
        cache.sources.insert(
            "anthropic".into(),
            SourceCache {
                items: vec![item("docx")],
                fetched_at: "2026-12-07T00:00:00Z".into(),
            },
        );
        let (items, warnings, fetched) = merge_catalog(
            &mut cache,
            vec![
                (SOURCES[0], SourceOutcome::Fresh),
                (SOURCES[1], SourceOutcome::Failed("连接超时".into())),
            ],
            "2026-12-07T01:00:00Z",
        );
        assert!(!fetched);
        assert_eq!(items.len(), 2);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("正在显示上次的结果"));
    }

    #[test]
    fn parses_frontmatter_description() {
        assert_eq!(
            parse_description("---\nname: demo\ndescription: 'Useful demo'\n---\n"),
            "Useful demo"
        );
    }

    #[test]
    fn rejects_path_traversal() {
        assert!(safe_relative_path("scripts/run.py").is_some());
        assert!(safe_relative_path("../secret").is_none());
        assert!(safe_relative_path("/rooted").is_none());
    }

    #[test]
    fn files_are_downloaded_at_the_pinned_commit_from_every_host() {
        let commit = "c82f95bc9d46711013adb11f692bcd915f559ce0";
        let urls = file_urls(
            source_by_id("anthropic").unwrap(),
            commit,
            "skills/docx/SKILL.md",
        );
        // 分支名不出现在下载地址里：镜像站按分支名取文件时会拿到别的版本。
        assert_eq!(
            urls,
            vec![
                format!("https://raw.githubusercontent.com/anthropics/skills/{commit}/skills/docx/SKILL.md"),
                format!("https://cdn.jsdelivr.net/gh/anthropics/skills@{commit}/skills/docx/SKILL.md"),
                format!("https://fastly.jsdelivr.net/gh/anthropics/skills@{commit}/skills/docx/SKILL.md"),
                format!("https://gcore.jsdelivr.net/gh/anthropics/skills@{commit}/skills/docx/SKILL.md"),
            ]
        );
    }

    #[test]
    fn commit_ids_are_full_lowercase_hashes() {
        assert!(is_commit_sha("c82f95bc9d46711013adb11f692bcd915f559ce0"));
        // 提交号会拼进下载地址，其他写法一律不接受。
        for rejected in [
            "",
            "main",
            "c82f95b",
            "C82F95BC9D46711013ADB11F692BCD915F559CE0",
            "../main",
            "c82f95bc9d46711013adb11f692bcd915f559ce0x",
        ] {
            assert!(!is_commit_sha(rejected), "{rejected:?}");
        }
    }

    #[test]
    fn rate_limit_applies_to_forbidden_and_too_many_requests_only() {
        let message = rate_limit_message(reqwest::StatusCode::FORBIDDEN).unwrap();
        assert!(message.contains("60"));
        assert!(rate_limit_message(reqwest::StatusCode::TOO_MANY_REQUESTS).is_some());
        assert!(rate_limit_message(reqwest::StatusCode::NOT_FOUND).is_none());
        assert!(rate_limit_message(reqwest::StatusCode::OK).is_none());
    }

    #[test]
    fn gzip_index_is_decoded_and_oversized_output_is_rejected() {
        fn gzip_of(bytes: &[u8]) -> Vec<u8> {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        }
        let payload = "a gzip stream keeps its bytes intact. ".repeat(500);
        let gzipped = gzip_of(payload.as_bytes());
        assert!(gzipped.len() < payload.len());
        assert_eq!(inflate_gzip(&gzipped).unwrap(), payload.as_bytes());
        // 解压后超过目录上限的响应直接丢弃，不进入解析。
        let oversized = gzip_of(&vec![0_u8; MAX_INDEX_BYTES + 1]);
        assert!(inflate_gzip(&oversized).is_err());
        assert!(inflate_gzip(&vec![0_u8; MAX_INDEX_BYTES + 1]).is_err());
    }

    #[test]
    fn network_failures_name_the_route_and_the_cause() {
        let proxy = Some("socks5://127.0.0.1:7897");
        let refused = Some("由于目标计算机积极拒绝，无法连接。 (os error 10061)");

        let through_proxy = failure_text("GitHub 接口", proxy, Failure::Connect, refused);
        assert!(through_proxy.starts_with("无法经代理 socks5://127.0.0.1:7897 连接 GitHub 接口："));
        assert!(through_proxy.contains("10061"));
        assert!(through_proxy.contains("更换代理或节点"));

        let direct = failure_text("GitHub 接口", None, Failure::Connect, refused);
        assert!(direct.starts_with("无法直连 GitHub 接口："));
        assert!(direct.contains("配置代理"));
        assert!(!direct.contains("更换代理或节点"));

        let slow_proxy =
            failure_text("raw.githubusercontent.com", proxy, Failure::Timeout, None);
        assert!(slow_proxy.starts_with("经代理 socks5://127.0.0.1:7897 连接 raw.githubusercontent.com 超时"));
        let stalled_direct =
            failure_text("raw.githubusercontent.com", None, Failure::Timeout, None);
        assert!(stalled_direct.starts_with("直连 raw.githubusercontent.com 超时"));

        assert_eq!(
            failure_text(
                "GitHub 接口",
                proxy,
                Failure::Other,
                Some("connection closed before message completed")
            ),
            "GitHub 接口 请求失败：connection closed before message completed"
        );
        assert_eq!(
            failure_text("GitHub 接口", None, Failure::Other, None),
            "GitHub 接口 请求失败"
        );
    }

    #[test]
    fn root_cause_reports_the_deepest_error() {
        #[derive(Debug)]
        struct Wrapped(Box<dyn std::error::Error>);

        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("client error (Connect)")
            }
        }

        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&*self.0)
            }
        }

        let leaf = std::io::Error::new(std::io::ErrorKind::Other, "general SOCKS server failure");
        assert_eq!(
            root_cause(&Wrapped(Box::new(leaf))).as_deref(),
            Some("general SOCKS server failure")
        );
        // 没有下层原因时由调用方给出通用说明。
        let alone = std::io::Error::new(std::io::ErrorKind::Other, "client error (Connect)");
        assert_eq!(root_cause(&alone), None);
    }

    #[test]
    fn a_failed_download_host_is_skipped_until_its_cooldown_ends() {
        let failed = "https://cooldown.invalid/skills/docx/SKILL.md";
        assert!(!host_cooling_down(failed));
        set_host_failure(failed, Some(Instant::now()));
        // 同一站点的其他文件一并跳过，别的站点照常尝试。
        assert!(host_cooling_down(failed));
        assert!(host_cooling_down("https://cooldown.invalid/plugins/figma/.codex-plugin/plugin.json"));
        assert!(!host_cooling_down("https://other.invalid/skills/docx/SKILL.md"));
        // 一次校验通过的下载立即恢复该站点。
        set_host_failure(failed, None);
        assert!(!host_cooling_down(failed));

        let start = Instant::now();
        assert!(is_cooling_down(Some(start), start));
        assert!(is_cooling_down(
            Some(start),
            start + HOST_COOLDOWN - Duration::from_millis(1)
        ));
        assert!(!is_cooling_down(Some(start), start + HOST_COOLDOWN));
        assert!(!is_cooling_down(None, start));

        // 冷却只调整顺序：全部站点都在冷却时按原顺序再试，不会无站点可用。
        let urls = vec![
            "https://cooldown.invalid/skills/docx/SKILL.md".to_string(),
            "https://other.invalid/skills/docx/SKILL.md".to_string(),
        ];
        set_host_failure(&urls[0], Some(Instant::now()));
        assert_eq!(
            hosts_to_try(urls.clone()),
            vec!["https://other.invalid/skills/docx/SKILL.md".to_string()]
        );
        set_host_failure(&urls[1], Some(Instant::now()));
        assert_eq!(hosts_to_try(urls.clone()), urls);
        set_host_failure(&urls[0], None);
        set_host_failure(&urls[1], None);
    }

    #[tokio::test]
    #[ignore = "requires GitHub network access"]
    async fn official_catalog_smoke_test() {
        let items = fetch_source_items(SOURCES[1], false).await.unwrap();
        assert!(!items.is_empty());
        assert!(items.iter().all(|item| item.kind == "skill"));
        assert!(items.iter().any(|item| !item.description.is_empty()));
    }
}
