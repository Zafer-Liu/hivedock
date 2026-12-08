//! 应用出站代理策略（设置 → 常规 → 网络代理）。
//!
//! 三种方式，默认系统代理：
//! - 直连：所有请求绕过代理。
//! - 系统代理：环境变量优先，其次 Windows 系统代理设置（连同它的绕过列表）。
//! - 自定义：非绕过的请求经由用户指定的 HTTP / HTTPS / SOCKS5 代理。
//!
//! 离开本机的请求统一用 [`builder`] / [`blocking_builder`] 创建客户端，每次构建
//! 时读取设置，改动立即生效。凡是显式确定的代理（自定义、环境变量、系统设置）
//! 都不用于回环地址。
//!
//! reqwest 0.12 默认启用 `system-proxy`，自己会读环境变量、Windows 注册表和
//! macOS 网络设置；但它的 Windows 实现只认整体形式的 `ProxyServer`，也识别不了
//! `127.*`、`10.*` 这类通配绕过项。所以 Windows 上由本模块解析并显式装配，
//! 解析不出可用代理时保持 reqwest 的默认行为，macOS 的系统网络设置仍交给它。
//! PAC 脚本与「自动检测设置」无法求值，按未配置处理。
//!
//! 不经过这里的出站流量：网络诊断页的直连 / 代理对照探测（network_info）、
//! 各自显式 `no_proxy()` 的本机服务与向量服务，以及子进程和内嵌网页。

use reqwest::{Proxy, Url};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::telemetry_store::TelemetryStore;

const SETTING: &str = "network.proxy";
/// 连接测试依次尝试的出口 IP 服务，海外与国内各一个，任一成功即通过。
const TEST_TARGETS: &[&str] = &["https://api.ipify.org", "https://4.ipw.cn"];
const TEST_TIMEOUT: Duration = Duration::from_secs(6);
#[cfg(windows)]
const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

// ── 配置 ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    Direct,
    #[default]
    System,
    Custom,
}

/// 单个模型连接的代理模式：跟随全局代理 / 直连 / 自定义代理。
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProxyMode {
    #[default]
    Global,
    Direct,
    Custom,
}

/// 单个模型连接的代理覆盖设置。
/// - `global`：沿用全局代理（设置 → 常规 → 网络代理）。
/// - `direct`：始终直连，忽略全局与系统代理。
/// - `custom`：经由指定的 HTTP / HTTPS / SOCKS5 代理（支持可选用户名与密码）。
///   密码落盘时使用 AES-256-GCM 加密，对外视图不回显明文。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelProxyConfig {
    #[serde(default)]
    pub mode: ModelProxyMode,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default, skip_serializing)]
    pub clear_password: bool,
}

impl ModelProxyConfig {
    pub fn direct() -> Self {
        Self {
            mode: ModelProxyMode::Direct,
            ..Self::default()
        }
    }

    /// 供前端展示的脱敏视图：清除密码明文/密文，仅保留 `has_password` 标记。
    pub fn redacted(&self) -> Self {
        Self {
            mode: self.mode,
            url: self.url.clone(),
            username: self.username.clone(),
            password: String::new(),
            has_password: self.has_password || !self.password.is_empty(),
            clear_password: false,
        }
    }

    fn resolve_plain_password(&self, previous: Option<&Self>, normalized_url: &str) -> String {
        if self.clear_password {
            return String::new();
        }
        if !self.password.is_empty() {
            return crate::llm::decrypt_api_key(&self.password);
        }
        let Some(prev) = previous else {
            return String::new();
        };
        if prev.password.is_empty() {
            return String::new();
        }
        // 更换自定义代理地址时不把旧代理的密码悄悄带到新地址。
        if self.mode == ModelProxyMode::Custom
            && !prev.url.trim().is_empty()
            && prev.url.trim().trim_end_matches('/') != normalized_url.trim_end_matches('/')
        {
            return String::new();
        }
        crate::llm::decrypt_api_key(&prev.password)
    }

    /// 校验并整理为可落盘的配置（密码加密保存）。
    pub fn prepare_for_storage(&self, previous: Option<&Self>) -> Result<Self, String> {
        let mut url = self.url.trim().to_string();
        let username = self.username.trim().to_string();
        if self.mode == ModelProxyMode::Custom {
            url = validate_model_proxy_url(&url)?;
        }
        let plain_password = self.resolve_plain_password(previous, &url);
        let (password, has_password) = if plain_password.is_empty() {
            (String::new(), false)
        } else {
            (crate::llm::encrypt_api_key(&plain_password)?, true)
        };
        Ok(Self {
            mode: self.mode,
            url,
            username,
            password,
            has_password,
            clear_password: false,
        })
    }

    /// 校验并解析为发起请求时使用的配置（未填密码时沿用已保存密码）。
    pub fn resolve_for_request(&self, previous: Option<&Self>) -> Result<Self, String> {
        let mut url = self.url.trim().to_string();
        let username = self.username.trim().to_string();
        if self.mode == ModelProxyMode::Custom {
            url = validate_model_proxy_url(&url)?;
        }
        let password = self.resolve_plain_password(previous, &url);
        let has_password = !password.is_empty();
        Ok(Self {
            mode: self.mode,
            url,
            username,
            password,
            has_password,
            clear_password: false,
        })
    }
}

fn validate_model_proxy_url(raw: &str) -> Result<String, String> {
    match proxy_url(raw) {
        Ok(url) => Ok(url.as_str().trim_end_matches('/').to_string()),
        Err("proxy_url_required") => Err("请填写自定义代理地址".into()),
        Err("proxy_url_scheme") => {
            Err("代理仅支持 http://、https://、socks5:// 或 socks5h://".into())
        }
        Err("proxy_url_credentials") => {
            Err("请不要在代理地址中填写用户名和密码，请使用下方的用户名和密码输入框".into())
        }
        Err(_) => Err("自定义代理地址无效，请使用 http://、https:// 或 socks5:// 格式".into()),
    }
}

/// 云端同步导出模型配置时清除本机代理密码，避免跨设备上传凭据或不可解的本机密文。
pub fn strip_model_proxy_password(value: &mut serde_json::Value) {
    if let Some(proxy) = value.get_mut("proxy").and_then(serde_json::Value::as_object_mut) {
        proxy.insert("password".into(), serde_json::Value::String(String::new()));
        proxy.insert("has_password".into(), serde_json::Value::Bool(false));
    }
}

/// 一份代理配置，整体以 JSON 存在 app_settings。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    /// 仅自定义方式使用；其余方式下原样保留，切回自定义时无需重填。
    #[serde(default)]
    pub url: String,
    /// 自定义方式下不走代理的地址列表。
    #[serde(default)]
    pub bypass: String,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            url: String::new(),
            bypass: String::new(),
        }
    }
}

impl ProxyConfig {
    /// 校验并规范化为可保存的配置。错误是稳定代码，由前端本地化。
    fn validated(&self) -> Result<Self, &'static str> {
        let mut config = self.clone();
        config.url = config.url.trim().to_string();
        config.bypass = config.bypass.trim().to_string();
        if config.mode == ProxyMode::Custom {
            config.url = proxy_url(&config.url)?
                .as_str()
                .trim_end_matches('/')
                .to_string();
        }
        Ok(config)
    }
}

/// 自定义代理地址：可省略协议（按 http 处理），必须有主机，不含凭据、路径、
/// 查询与片段。socks5 使用本机 DNS，socks5h 由代理解析目标域名。
fn proxy_url(raw: &str) -> Result<Url, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("proxy_url_required");
    }
    let url = parse_proxy_address(raw).ok_or("proxy_url_invalid")?;
    match url.scheme() {
        "http" | "https" | "socks5" | "socks5h" => {}
        "socks4" | "socks4a" => return Err("proxy_url_scheme"),
        _ => return Err("proxy_url_invalid"),
    }
    // SOCKS URL 未写尾斜杠时，解析出的路径是空串，而不是 HTTP 的 "/"。
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err("proxy_url_invalid");
    }
    // 设置以明文存放在本地数据库，不在这里保存代理凭据。
    if !url.username().is_empty() || url.password().is_some() {
        return Err("proxy_url_credentials");
    }
    Ok(url)
}

/// 解析一处代理地址。没写协议的按 http 处理；没有主机的值（`mailto:x` 之类）
/// 不算代理地址。
fn parse_proxy_address(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    let url = if raw.contains("://") {
        Url::parse(raw)
    } else {
        Url::parse(&format!("http://{raw}"))
    }
    .ok()?;
    url.host_str()
        .is_some_and(|host| !host.is_empty())
        .then_some(url)
}

/// 读取已保存的配置；缺失或无法解析（例如写入了未知方式）时取默认值。
pub fn load(store: &TelemetryStore) -> ProxyConfig {
    store.app_setting_get::<ProxyConfig>(SETTING).unwrap_or_default()
}

/// 当前生效的配置。本进程没有共享存储时（导出工具等）取默认值。
fn current() -> ProxyConfig {
    crate::telemetry_store::shared_store()
        .map(|store| load(&store))
        .unwrap_or_default()
}

// ── 设置页命令 ────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct ProxySettingsView {
    #[serde(flatten)]
    config: ProxyConfig,
    /// 探测到的系统代理地址，供设置页提示；未探测到为 None。
    system_proxy: Option<String>,
}

fn view(config: ProxyConfig) -> ProxySettingsView {
    ProxySettingsView {
        config,
        system_proxy: detected_system_proxy(),
    }
}

// 这两个命令放在异步运行时上执行：同步命令跑在主线程，存储连接锁被后台任务
// 占着时会卡住界面。
#[tauri::command]
pub async fn network_proxy_get(
    telemetry: tauri::State<'_, TelemetryStore>,
) -> Result<ProxySettingsView, String> {
    Ok(view(load(&telemetry)))
}

#[tauri::command]
pub async fn network_proxy_set(
    telemetry: tauri::State<'_, TelemetryStore>,
    config: ProxyConfig,
) -> Result<ProxySettingsView, String> {
    let config = config.validated().map_err(String::from)?;
    telemetry.app_setting_set(SETTING, &config)?;
    Ok(view(config))
}

#[derive(Serialize)]
pub struct ProxyTestResult {
    /// 出口 IP；服务返回的不是合法地址时为 None。
    exit_ip: Option<String>,
    latency_ms: u64,
}

/// 用一份配置（通常是尚未保存的草稿）访问公网，验证它能否连通。
/// 失败原因以稳定代码返回：proxy_test_connect / proxy_test_timeout /
/// proxy_test_failed。
#[tauri::command]
pub async fn network_proxy_test(config: ProxyConfig) -> Result<ProxyTestResult, String> {
    let config = config.validated().map_err(String::from)?;
    let client = apply(reqwest::Client::builder(), &config)
        .timeout(TEST_TIMEOUT)
        .build()
        .map_err(|_| "proxy_test_failed".to_string())?;
    let mut refused = false;
    let mut timed_out = false;
    for target in TEST_TARGETS {
        let started = Instant::now();
        match client.get(*target).send().await {
            Ok(response) if response.status().is_success() => {
                let text = response.text().await.unwrap_or_default();
                return Ok(ProxyTestResult {
                    exit_ip: text.trim().parse::<IpAddr>().ok().map(|ip| ip.to_string()),
                    latency_ms: started.elapsed().as_millis() as u64,
                });
            }
            Ok(_) => {}
            Err(error) => {
                refused |= error.is_connect();
                timed_out |= error.is_timeout();
            }
        }
    }
    Err(if refused {
        "proxy_test_connect"
    } else if timed_out {
        "proxy_test_timeout"
    } else {
        "proxy_test_failed"
    }
    .to_string())
}

// ── 应用到客户端 ──────────────────────────────────────────────────────────

/// 带应用代理策略的异步客户端构建器。
pub fn builder() -> reqwest::ClientBuilder {
    apply(reqwest::Client::builder(), &current())
}

/// 带应用代理策略的阻塞客户端构建器。
pub fn blocking_builder() -> reqwest::blocking::ClientBuilder {
    apply_blocking(reqwest::blocking::Client::builder(), &current())
}

/// 按单个模型代理覆盖 + 全局代理构建异步客户端。
pub fn builder_for_model(model_proxy: &ModelProxyConfig) -> reqwest::ClientBuilder {
    apply_model(reqwest::Client::builder(), model_proxy, &current())
}

/// 按单个模型代理覆盖 + 全局代理构建阻塞客户端。
pub fn blocking_builder_for_model(
    model_proxy: &ModelProxyConfig,
) -> reqwest::blocking::ClientBuilder {
    apply_model_blocking(reqwest::blocking::Client::builder(), model_proxy, &current())
}

enum Policy {
    /// 保持 reqwest 默认的代理解析。
    Default,
    Direct,
    Proxy(Proxy),
}

fn policy(config: &ProxyConfig) -> Policy {
    match config.mode {
        ProxyMode::Direct => Policy::Direct,
        ProxyMode::System => match system_route() {
            Some(route) => Policy::Proxy(route.proxy()),
            None => Policy::Default,
        },
        ProxyMode::Custom => match custom_route(config) {
            Some(route) => Policy::Proxy(route.proxy()),
            // 地址不可用只可能是存储被改坏：宁可直连，也不悄悄换用别的代理。
            None => Policy::Direct,
        },
    }
}

fn model_policy(model_proxy: &ModelProxyConfig, global: &ProxyConfig) -> Policy {
    match model_proxy.mode {
        ModelProxyMode::Global => policy(global),
        ModelProxyMode::Direct => Policy::Direct,
        ModelProxyMode::Custom => match custom_model_route(model_proxy) {
            Some(route) => Policy::Proxy(route.proxy()),
            None => Policy::Direct,
        },
    }
}

/// 把代理策略装到客户端构建器上。
pub fn apply(builder: reqwest::ClientBuilder, config: &ProxyConfig) -> reqwest::ClientBuilder {
    match policy(config) {
        Policy::Default => builder,
        Policy::Direct => builder.no_proxy(),
        Policy::Proxy(proxy) => builder.proxy(proxy),
    }
}

/// [`apply`] 的阻塞客户端版本。
pub fn apply_blocking(
    builder: reqwest::blocking::ClientBuilder,
    config: &ProxyConfig,
) -> reqwest::blocking::ClientBuilder {
    match policy(config) {
        Policy::Default => builder,
        Policy::Direct => builder.no_proxy(),
        Policy::Proxy(proxy) => builder.proxy(proxy),
    }
}

/// 按单个模型代理覆盖装配异步客户端。
pub fn apply_model(
    builder: reqwest::ClientBuilder,
    model_proxy: &ModelProxyConfig,
    global: &ProxyConfig,
) -> reqwest::ClientBuilder {
    match model_policy(model_proxy, global) {
        Policy::Default => builder,
        Policy::Direct => builder.no_proxy(),
        Policy::Proxy(proxy) => builder.proxy(proxy),
    }
}

/// [`apply_model`] 的阻塞客户端版本。
pub fn apply_model_blocking(
    builder: reqwest::blocking::ClientBuilder,
    model_proxy: &ModelProxyConfig,
    global: &ProxyConfig,
) -> reqwest::blocking::ClientBuilder {
    match model_policy(model_proxy, global) {
        Policy::Default => builder,
        Policy::Direct => builder.no_proxy(),
        Policy::Proxy(proxy) => builder.proxy(proxy),
    }
}

/// 一条已确定的代理线路：HTTP / HTTPS 各自的目标，以及不走代理的地址。
#[derive(Debug, PartialEq, Eq)]
struct Route {
    http: Url,
    https: Url,
    bypass: Bypass,
}

impl Route {
    /// 两个协议都有目标才算一条完整线路；缺任何一个都不如交给 reqwest 默认解析。
    fn complete(http: Option<Url>, https: Option<Url>, bypass: &str) -> Option<Self> {
        Some(Self {
            http: http?,
            https: https?,
            bypass: Bypass::parse(bypass),
        })
    }

    fn proxy(self) -> Proxy {
        Proxy::custom(move |url| self.target(url).cloned())
    }

    /// 请求应经由的代理。回环地址与命中绕过规则的地址返回 None，即直连。
    fn target(&self, url: &Url) -> Option<&Url> {
        let host = url.host_str()?;
        let port = url.port_or_known_default()?;
        let proxy = match url.scheme() {
            "http" => &self.http,
            "https" => &self.https,
            _ => return None,
        };
        if is_loopback(host) || self.bypass.matches(host, port) {
            None
        } else {
            Some(proxy)
        }
    }
}

/// 回环地址与 `localhost` 永不经过显式指定的代理，与系统代理的默认行为一致。
fn is_loopback(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn custom_route(config: &ProxyConfig) -> Option<Route> {
    let target = proxy_url(&config.url).ok()?;
    Route::complete(Some(target.clone()), Some(target), &config.bypass)
}

fn custom_model_route(config: &ModelProxyConfig) -> Option<Route> {
    let mut target = proxy_url(&config.url).ok()?;
    let username = config.username.trim();
    let password = crate::llm::decrypt_api_key(&config.password);
    if !username.is_empty() || !password.is_empty() {
        target.set_username(username).ok()?;
        target
            .set_password((!password.is_empty()).then_some(password.as_str()))
            .ok()?;
    }
    Route::complete(Some(target.clone()), Some(target), "")
}

/// 系统代理线路：环境变量优先，系统设置补位。只有 HTTP 与 HTTPS 都能确定目标
/// 时才接管；缺任何一个都返回 None 交给 reqwest 原生解析，由它补上本模块读不到
/// 的平台配置（macOS 的系统网络设置）。
fn system_route() -> Option<Route> {
    let all = first_env(&["ALL_PROXY", "all_proxy"]);
    let system = platform_proxy();
    let registry = system
        .as_ref()
        .and_then(|proxy| parse_proxy_address(&proxy.url));
    let bypass = match &system {
        Some(proxy) => format!("{};{}", proxy.bypass, no_proxy_env()),
        None => no_proxy_env(),
    };
    Route::complete(
        scheme_target(&["HTTP_PROXY", "http_proxy"], all.as_deref(), registry.as_ref()),
        scheme_target(&["HTTPS_PROXY", "https_proxy"], all.as_deref(), registry.as_ref()),
        &bypass,
    )
}

/// 某个协议的目标：专用变量 → `ALL_PROXY` → 系统设置。
fn scheme_target(names: &[&str], all: Option<&str>, registry: Option<&Url>) -> Option<Url> {
    first_env(names)
        .and_then(|value| parse_proxy_address(&value))
        .or_else(|| all.and_then(parse_proxy_address))
        .or_else(|| registry.cloned())
}

/// 与 reqwest 一致：同名变量取第一个已设置的，哪怕值为空。
fn first_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| std::env::var(name).ok())
}

fn no_proxy_env() -> String {
    first_env(&["NO_PROXY", "no_proxy"]).unwrap_or_default()
}

// ── 系统代理设置 ──────────────────────────────────────────────────────────

/// 一台系统代理服务器。
#[derive(Clone, Debug, PartialEq, Eq)]
struct SystemProxy {
    /// reqwest 可用的地址，形如 `http://host:port`。
    url: String,
    /// 展示用地址。
    display: String,
    /// 不走代理的地址列表，保留系统里的原始写法。
    bypass: String,
}

/// Windows 系统代理设置（Clash / v2ray 等开启「系统代理」时写入的注册表项）。
struct RegistryProxy {
    /// `ProxyEnable`：系统代理开关。
    enabled: bool,
    /// `ProxyServer`：`host:port` 或 `http=…;https=…` 形式。
    server: String,
    /// `ProxyOverride`：分号分隔的绕过列表。
    bypass: String,
}

#[cfg(windows)]
fn read_registry_proxy() -> Option<RegistryProxy> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let settings = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(INTERNET_SETTINGS)
        .ok()?;
    Some(RegistryProxy {
        enabled: settings.get_value::<u32, _>("ProxyEnable").unwrap_or(0) != 0,
        server: settings.get_value::<String, _>("ProxyServer").ok()?,
        bypass: settings
            .get_value::<String, _>("ProxyOverride")
            .unwrap_or_default(),
    })
}

#[cfg(not(windows))]
fn read_registry_proxy() -> Option<RegistryProxy> {
    None
}

/// 系统设置提供的代理。只有 Windows 有可读的系统代理配置；其他平台没有，或由
/// reqwest 自行读取。
fn platform_proxy() -> Option<SystemProxy> {
    let registry = read_registry_proxy()?;
    registry_system_proxy(registry.enabled, &registry.server, &registry.bypass)
}

/// 系统设置中可供本应用使用的代理：开关未开启视为未配置。
fn registry_system_proxy(enabled: bool, server: &str, bypass: &str) -> Option<SystemProxy> {
    if !enabled {
        return None;
    }
    let (url, display) = normalize_proxy_url(app_registry_proxy(server)?)?;
    Some(SystemProxy {
        url,
        display,
        bypass: bypass.trim().to_string(),
    })
}

/// 设置页展示的系统代理地址，与 [`proxy_from_env`] / [`platform_proxy`] 的取值
/// 口径一致：环境变量优先，其次系统设置。
fn detected_system_proxy() -> Option<String> {
    proxy_from_env()
        .map(|(_, display)| display)
        .or_else(|| platform_proxy().map(|proxy| proxy.display))
}

/// 当前 HTTPS 请求经由的代理，形如 `socks5://127.0.0.1:7897`，用于向用户说明
/// 某个请求走的是哪条线路；直连时为 None。与 [`policy`] 的判定一致，只取
/// 协议、主机与端口，不带凭据。
pub(crate) fn https_proxy_display() -> Option<String> {
    let config = current();
    match config.mode {
        ProxyMode::Direct => None,
        ProxyMode::Custom => custom_route(&config).map(|route| proxy_display(&route.https)),
        ProxyMode::System => match system_route() {
            Some(route) => Some(proxy_display(&route.https)),
            // 没有完整线路时由 reqwest 读环境变量，HTTPS 请求只会用这两类。
            None => first_env(&["HTTPS_PROXY", "https_proxy"])
                .or_else(|| first_env(&["ALL_PROXY", "all_proxy"]))
                .and_then(|value| parse_proxy_address(&value))
                .map(|url| proxy_display(&url)),
        },
    }
}

/// `协议://主机:端口`。自定义地址本身不含凭据，环境变量里的凭据也不带出来。
fn proxy_display(url: &Url) -> String {
    let authority = match (url.host_str(), url.port_or_known_default()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        // 没有主机的地址不会成为线路；保险起见不输出原始文本。
        _ => String::new(),
    };
    format!("{}://{authority}", url.scheme())
}

// ── 网络诊断页使用的检测 ──────────────────────────────────────────────────

/// 检测系统代理：优先环境变量（HTTPS_PROXY/ALL_PROXY），再查系统代理设置。
/// 返回 (reqwest 代理 URL, 展示用地址)。诊断需要一个只走代理的客户端，
/// 所以在这里读出来显式交给 reqwest。
pub(crate) fn detect_system_proxy() -> Option<(String, String)> {
    if let Some(found) = proxy_from_env() {
        return Some(found);
    }
    proxy_from_registry()
}

pub(crate) fn proxy_from_env() -> Option<(String, String)> {
    for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(found) = normalize_proxy_url(&value) {
                return Some(found);
            }
        }
    }
    None
}

/// 系统代理开关已开启时才采用。
fn proxy_from_registry() -> Option<(String, String)> {
    let registry = read_registry_proxy()?;
    registry
        .enabled
        .then(|| {
            diagnostic_registry_proxy(&registry.server).and_then(normalize_proxy_url)
        })
        .flatten()
}

/// 宽松版注册表代理：无视 ProxyEnable，只要 ProxyServer 有值。
/// 用于测速等可选走代理的场景——常见状态是用户关掉了系统代理开关，
/// 但本地代理内核仍在运行、端口仍可连。
pub(crate) fn proxy_from_registry_loose() -> Option<(String, String)> {
    let registry = read_registry_proxy()?;
    diagnostic_registry_proxy(&registry.server).and_then(normalize_proxy_url)
}

/// 诊断页的取法：https → http → 其余条目（如 socks）按书写顺序兜底。
fn diagnostic_registry_proxy(raw: &str) -> Option<&str> {
    registry_scheme(raw, "https")
        .or_else(|| registry_scheme(raw, "http"))
        .or_else(|| {
            registry_entries(raw)
                .find(|(key, _)| {
                    !key.eq_ignore_ascii_case("http") && !key.eq_ignore_ascii_case("https")
                })
                .map(|(_, value)| value)
        })
}

/// 本应用采用裸地址，或 https → http。不把未标明 SOCKS 版本的 `socks=host:port`
/// 注册表条目当成 HTTP 或 SOCKS5；SOCKS5 地址可在自定义模式中显式指定。
fn app_registry_proxy(raw: &str) -> Option<&str> {
    registry_scheme(raw, "https").or_else(|| registry_scheme(raw, "http"))
}

/// `ProxyServer` 里某个协议的地址；裸 "host:port" 写法对所有协议生效。
fn registry_scheme<'a>(raw: &'a str, scheme: &str) -> Option<&'a str> {
    if !raw.contains('=') {
        let trimmed = raw.trim();
        return (!trimmed.is_empty()).then_some(trimmed);
    }
    registry_entries(raw)
        .find(|(key, _)| key.eq_ignore_ascii_case(scheme))
        .map(|(_, value)| value)
}

/// `"http=…;https=…"` 形式里的各个条目，已去掉首尾空白与空值。
fn registry_entries(raw: &str) -> impl Iterator<Item = (&str, &str)> + '_ {
    raw.split(';').filter_map(|part| {
        let (key, value) = part.split_once('=')?;
        Some((key.trim(), value.trim()))
    })
    .filter(|(_, value)| !value.is_empty())
}

/// 把 "host:port" / "socks5://host:port" 规范化为 reqwest 可用的代理 URL。
/// 返回 (请求用 URL, 展示用地址)。
fn normalize_proxy_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let display = trimmed.to_string();
    let url = if trimmed.contains("://") {
        display.clone()
    } else {
        format!("http://{trimmed}")
    };
    Some((url, display))
}

// ── 不走代理的地址 ────────────────────────────────────────────────────────

/// 不走代理的地址规则。同时接受 NO_PROXY 与 Windows ProxyOverride 两种写法：
/// 逗号、分号或空白分隔；每项可以是 IP、网段（`10.0.0.0/8`）、域名（含子域，
/// `*.example.com` 也按此理解）、`*`、其余位置的通配（`127.*`）、`<local>`
/// （不含点的内网短名），以及可选的 `:端口`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bypass {
    rules: Vec<Rule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    pattern: Pattern,
    /// 只对该端口生效；None 表示任意端口。
    port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pattern {
    All,
    Local,
    Glob(String),
    Net(Net),
    Domain(String),
}

/// 一个网段；单个地址是前缀长度等于位数的特例。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Net {
    network: u128,
    prefix: u8,
    /// 地址族的位数：IPv4 为 32，IPv6 为 128。
    bits: u8,
}

impl Bypass {
    fn parse(list: &str) -> Self {
        Self {
            rules: list
                .split([',', '，', ';', '；', ' ', '\t', '\r', '\n', '\u{3000}'])
                .filter_map(Rule::parse)
                .collect(),
        }
    }

    fn matches(&self, host: &str, port: u16) -> bool {
        // URL 里的 IPv6 主机带方括号。
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        let ip: Option<IpAddr> = host.parse().ok();
        self.rules.iter().any(|rule| {
            rule.port.is_none_or(|expected| expected == port) && rule.matches(&host, ip)
        })
    }
}

impl Rule {
    fn parse(token: &str) -> Option<Self> {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        if token.eq_ignore_ascii_case("<local>") {
            return Some(Self {
                pattern: Pattern::Local,
                port: None,
            });
        }
        // `<-loopback>` 之类的控制项不采用：显式代理始终放行回环地址。
        if token.starts_with('<') {
            return None;
        }
        let token = token.to_ascii_lowercase();
        let (host, port) = split_port(&token)?;
        let pattern = if host == "*" {
            Pattern::All
        } else if host.contains('*') || host.contains('?') {
            // `*.example.com` 指域名及其子域（reqwest 读系统绕过列表时也是这样
            // 解读的）；`127.*`、`www.*.com` 这类其余位置的通配按通配匹配。
            match host.strip_prefix("*.") {
                Some(domain) if !domain.contains(['*', '?']) => plain_pattern(domain)?,
                _ => Pattern::Glob(host.to_string()),
            }
        } else {
            plain_pattern(host)?
        };
        Some(Self { pattern, port })
    }

    fn matches(&self, host: &str, ip: Option<IpAddr>) -> bool {
        match &self.pattern {
            Pattern::All => true,
            Pattern::Local => ip.is_none() && !host.contains('.'),
            Pattern::Glob(pattern) => glob_match(pattern, host),
            Pattern::Net(net) => ip.is_some_and(|ip| net.contains(ip)),
            Pattern::Domain(domain) => {
                ip.is_none()
                    && (host == domain
                        || host
                            .strip_suffix(domain.as_str())
                            .is_some_and(|head| head.ends_with('.')))
            }
        }
    }
}

/// 不含通配的一栏：地址或网段，否则是域名（含子域）。
fn plain_pattern(host: &str) -> Option<Pattern> {
    if let Some(net) = Net::parse(host) {
        return Some(Pattern::Net(net));
    }
    let domain = host.trim_start_matches('.');
    if domain.is_empty() || domain.contains(['[', ']', ':', '/']) {
        // 残缺的地址写法不当成域名，宁可不匹配。
        return None;
    }
    Some(Pattern::Domain(domain.to_string()))
}

/// 拆出可选的 `:端口`。方括号形式写作 `[::1]:8080`；裸 IPv6（`::1`、`fe80::/10`）
/// 自带多个冒号，整项交给地址解析。
fn split_port(token: &str) -> Option<(&str, Option<u16>)> {
    if let Some(rest) = token.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(text) => Some(text.parse().ok()?),
            None if tail.is_empty() => None,
            _ => return None,
        };
        return Some((host, port));
    }
    match token.rsplit_once(':') {
        Some((host, text)) if !host.contains(':') => match text.parse::<u16>() {
            Ok(port) => Some((host, Some(port))),
            Err(_) => Some((token, None)),
        },
        _ => Some((token, None)),
    }
}

/// 仅支持 `*`（任意长度）与 `?`（单个字符）的通配匹配，按字节比较。
fn glob_match(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut at, mut position) = (0, 0);
    let mut star: Option<usize> = None;
    let mut retry = 0;
    while position < text.len() {
        if at < pattern.len() && (pattern[at] == b'?' || pattern[at] == text[position]) {
            at += 1;
            position += 1;
        } else if at < pattern.len() && pattern[at] == b'*' {
            star = Some(at);
            at += 1;
            retry = position;
        } else if let Some(from) = star {
            at = from + 1;
            retry += 1;
            position = retry;
        } else {
            return false;
        }
    }
    pattern[at..].iter().all(|&byte| byte == b'*')
}

impl Net {
    fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse::<u8>().ok()?)),
            None => (text, None),
        };
        let (network, bits) = numeric(address.parse().ok()?);
        let prefix = prefix.unwrap_or(bits);
        (prefix <= bits).then_some(Self {
            network,
            prefix,
            bits,
        })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let (value, bits) = numeric(ip);
        bits == self.bits
            && (self.prefix == 0
                || value >> (bits - self.prefix) == self.network >> (bits - self.prefix))
    }
}

/// 把地址摊成整数与地址族位数，便于比较网段前缀。
fn numeric(ip: IpAddr) -> (u128, u8) {
    match ip {
        IpAddr::V4(address) => (u32::from(address) as u128, 32),
        IpAddr::V6(address) => (u128::from(address), 128),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(mode: ProxyMode, url: &str, bypass: &str) -> ProxyConfig {
        ProxyConfig {
            mode,
            url: url.into(),
            bypass: bypass.into(),
        }
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn default_is_system_proxy_and_unknown_values_fall_back_to_it() {
        assert_eq!(ProxyConfig::default().mode, ProxyMode::System);
        let store = TelemetryStore::in_memory();
        assert_eq!(load(&store), ProxyConfig::default());

        let custom = config(ProxyMode::Custom, "socks5://127.0.0.1:7897", "localhost")
            .validated()
            .unwrap();
        store.app_setting_set(SETTING, &custom).unwrap();
        assert_eq!(load(&store), custom);

        // 只写方式、缺省字段也能读回。
        store
            .app_setting_set(SETTING, &serde_json::json!({ "mode": "custom" }))
            .unwrap();
        assert_eq!(load(&store), config(ProxyMode::Custom, "", ""));

        store
            .app_setting_set(SETTING, &serde_json::json!({ "mode": "carrier-pigeon" }))
            .unwrap();
        assert_eq!(load(&store), ProxyConfig::default());
    }

    #[test]
    fn custom_address_is_normalized_or_rejected_with_a_stable_code() {
        let custom = |url: &str| config(ProxyMode::Custom, url, "").validated();
        assert_eq!(
            custom(" 127.0.0.1:7890 ").unwrap().url,
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            custom("HTTP://Proxy.Example:8080/").unwrap().url,
            "http://proxy.example:8080"
        );
        assert_eq!(
            custom("https://proxy.example:8443").unwrap().url,
            "https://proxy.example:8443"
        );
        assert_eq!(custom("[::1]:7890").unwrap().url, "http://[::1]:7890");
        assert_eq!(
            custom(" socks5://127.0.0.1:7897 ").unwrap().url,
            "socks5://127.0.0.1:7897"
        );
        assert_eq!(
            custom("socks5h://[::1]:1080/").unwrap().url,
            "socks5h://[::1]:1080"
        );
        assert_eq!(custom("").unwrap_err(), "proxy_url_required");
        assert_eq!(custom("   ").unwrap_err(), "proxy_url_required");
        assert_eq!(
            custom("socks4://127.0.0.1:1080").unwrap_err(),
            "proxy_url_scheme"
        );
        for scheme in ["http", "socks5", "socks5h"] {
            assert_eq!(
                custom(&format!("{scheme}://user:pass@proxy.example:1080")).unwrap_err(),
                "proxy_url_credentials"
            );
        }
        for invalid in [
            "http://",
            "http://proxy.example:8080/path",
            "http://proxy.example:8080?x=1",
            "socks5://",
            "socks5://proxy.example:1080/path",
            "socks5://proxy.example:1080?x=1",
            "socks5h://proxy.example:1080#fragment",
            "ftp://proxy.example",
            "not an address",
        ] {
            assert_eq!(custom(invalid).unwrap_err(), "proxy_url_invalid", "{invalid:?}");
        }

        // 其余方式不校验地址，只去掉首尾空白并原样保留。
        let kept = config(ProxyMode::System, " socks5://127.0.0.1:1080 ", "")
            .validated()
            .unwrap();
        assert_eq!(kept.url, "socks5://127.0.0.1:1080");
    }

    #[test]
    fn scheme_less_addresses_default_to_http_and_need_a_host() {
        let parsed = |raw: &str| parse_proxy_address(raw).map(|url| url.to_string());
        assert_eq!(
            parsed(" 127.0.0.1:7890 ").as_deref(),
            Some("http://127.0.0.1:7890/")
        );
        assert_eq!(parsed("[::1]:7890").as_deref(), Some("http://[::1]:7890/"));
        assert_eq!(
            parsed("https://proxy.example:8443").as_deref(),
            Some("https://proxy.example:8443/")
        );
        for invalid in ["", "   ", "://", "http://", "mailto:x", "file:///run/proxy.sock"] {
            assert_eq!(parsed(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn proxy_display_keeps_only_scheme_host_and_port() {
        assert_eq!(
            proxy_display(&url("socks5://127.0.0.1:7897")),
            "socks5://127.0.0.1:7897"
        );
        assert_eq!(
            proxy_display(&url("http://127.0.0.1:7688/")),
            "http://127.0.0.1:7688"
        );
        // 环境变量里可以带凭据，展示给用户时不能带出来。
        let with_credentials = parse_proxy_address("http://user:secret@proxy.example:8080")
            .expect("proxy address with credentials parses");
        assert_eq!(
            proxy_display(&with_credentials),
            "http://proxy.example:8080"
        );
    }

    #[test]
    fn custom_socks_routes_skip_loopback_and_bypassed_destinations() {
        for address in ["socks5://127.0.0.1:7897", "socks5h://127.0.0.1:7897"] {
            let route = custom_route(&config(
                ProxyMode::Custom,
                address,
                "*.corp.example.com, 10.0.0.0/8",
            ))
            .unwrap();
            let target = |text: &str| route.target(&url(text)).cloned();
            assert_eq!(target("https://api.example.com/v1"), Some(url(address)));
            assert_eq!(target("http://api.example.com"), Some(url(address)));
            // 代理可以在回环地址上监听，但请求的目标为回环地址时仍然直连。
            assert_eq!(target("https://127.0.0.1:8443"), None);
            assert_eq!(target("http://localhost:11434/api/tags"), None);
            assert_eq!(target("http://[::1]:8080/"), None);
            assert_eq!(target("https://build.corp.example.com"), None);
            assert_eq!(target("http://10.1.2.3:8787/health"), None);
            assert_eq!(target("ftp://example.com"), None);
        }
    }

    #[test]
    fn a_route_needs_a_target_for_both_schemes() {
        let proxy = url("http://127.0.0.1:7890");
        assert!(Route::complete(None, Some(proxy.clone()), "").is_none());
        assert!(Route::complete(Some(proxy.clone()), None, "").is_none());
        let route = Route::complete(Some(proxy.clone()), Some(proxy.clone()), "").unwrap();
        assert_eq!(route.target(&url("http://example.com")), Some(&proxy));
        assert_eq!(route.target(&url("https://example.com")), Some(&proxy));
    }

    #[test]
    fn custom_route_uses_one_proxy_and_honors_the_bypass_list() {
        let route = custom_route(&config(
            ProxyMode::Custom,
            "http://127.0.0.1:7890",
            "example.com",
        ))
        .unwrap();
        let proxy = route.https.clone();
        assert_eq!(route.http, route.https);
        assert_eq!(route.target(&url("http://www.example.com")), None);
        assert_eq!(route.target(&url("http://other.example.org")), Some(&proxy));

        // 地址留空或应用用不了的协议都不构成自定义线路。
        assert!(custom_route(&ProxyConfig::default()).is_none());
        assert!(custom_route(&config(ProxyMode::Custom, "socks4://127.0.0.1:1080", "")).is_none());
    }

    #[test]
    fn bypass_accepts_no_proxy_and_windows_override_syntax() {
        let bypass = Bypass::parse(
            "localhost, 192.168.0.0/16，10.*；<local>;[::1];*.corp.example.com:8443\t127.*",
        );
        let hits = |host: &str, port: u16| bypass.matches(host, port);
        assert!(hits("localhost", 80));
        assert!(hits("LOCALHOST", 443));
        assert!(hits("192.168.1.20", 443));
        assert!(!hits("192.169.1.20", 443));
        assert!(hits("10.1.2.3", 443));
        assert!(!hits("100.1.2.3", 443));
        assert!(hits("127.0.0.1", 443));
        assert!(!hits("128.0.0.1", 443));
        assert!(hits("fileserver", 80), "<local> 匹配不含点的短名");
        assert!(!hits("fileserver.corp", 80));
        assert!(hits("[::1]", 443));
        assert!(!hits("[::2]", 443));
        // `*.example.com` 指域名及其子域，并且只对写明的端口生效。
        assert!(hits("build.corp.example.com", 8443));
        assert!(hits("corp.example.com", 8443));
        assert!(!hits("build.corp.example.com", 443));
        assert!(!hits("notcorp.example.com", 8443));
        assert!(!hits("example.com", 8443));
    }

    #[test]
    fn a_star_bypasses_everything_and_unreadable_entries_never_match() {
        let all = Bypass::parse(" * ");
        assert!(all.matches("api.example.com", 443));
        assert!(all.matches("192.0.2.1", 80));

        let broken = Bypass::parse("http://proxy:21, ., <-loopback>, 10.0.0.0/33, :8080");
        assert!(broken.rules.is_empty());
        assert!(!broken.matches("proxy", 21));
    }

    #[test]
    fn system_proxy_needs_the_switch_and_prefers_usable_schemes() {
        let proxy =
            registry_system_proxy(true, " 127.0.0.1:7890 ", " localhost;127.*;<local> ").unwrap();
        assert_eq!(proxy.url, "http://127.0.0.1:7890");
        assert_eq!(proxy.display, "127.0.0.1:7890");
        assert_eq!(proxy.bypass, "localhost;127.*;<local>");

        assert!(
            registry_system_proxy(false, "127.0.0.1:7890", "").is_none(),
            "系统代理开关未开启"
        );
        assert!(registry_system_proxy(true, "", "").is_none());
        assert!(
            registry_system_proxy(true, "socks=10.0.0.3:1080", "").is_none(),
            "只有 socks 条目时应用用不了"
        );
        let split = registry_system_proxy(
            true,
            "http=10.0.0.1:8080; https = 10.0.0.2:8443 ;socks=10.0.0.3:1080",
            "",
        )
        .unwrap();
        assert_eq!(split.url, "http://10.0.0.2:8443");
        assert_eq!(
            registry_system_proxy(true, "http=10.0.0.1:8080", "")
                .unwrap()
                .url,
            "http://10.0.0.1:8080"
        );
    }

    #[test]
    fn registry_entries_are_shared_but_only_http_schemes_reach_the_app() {
        use super::{app_registry_proxy as app, diagnostic_registry_proxy as diagnostic};

        let split = "http=10.0.0.1:8080; https = 10.0.0.2:8443 ;socks=10.0.0.3:1080";
        assert_eq!(app(" 127.0.0.1:7890 "), Some("127.0.0.1:7890"));
        assert_eq!(diagnostic(" 127.0.0.1:7890 "), Some("127.0.0.1:7890"));
        assert_eq!(app(split), Some("10.0.0.2:8443"));
        assert_eq!(diagnostic(split), Some("10.0.0.2:8443"));
        assert_eq!(app("http=10.0.0.1:8080"), Some("10.0.0.1:8080"));
        assert_eq!(app("https="), None);
        assert_eq!(diagnostic("https= ;http="), None);
        // 其余协议的条目只有诊断页拿它兜底。
        assert_eq!(app("socks=10.0.0.3:1080"), None);
        assert_eq!(diagnostic("socks=10.0.0.3:1080"), Some("10.0.0.3:1080"));
        assert_eq!(app("ftp=10.0.0.4:21"), None);
        assert_eq!(
            diagnostic("ftp=10.0.0.4:21;socks=10.0.0.3:1080"),
            Some("10.0.0.4:21")
        );
        assert_eq!(app(""), None);

        assert_eq!(
            normalize_proxy_url(" socks5://proxy:1080 "),
            Some((
                "socks5://proxy:1080".to_string(),
                "socks5://proxy:1080".to_string()
            ))
        );
        assert_eq!(
            normalize_proxy_url("host:8080"),
            Some(("http://host:8080".to_string(), "host:8080".to_string()))
        );
        assert_eq!(normalize_proxy_url("   "), None);
    }

    #[tokio::test]
    async fn custom_socks5_client_tunnels_an_http_request() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let config = config(ProxyMode::Custom, &format!("socks5://{endpoint}"), "")
            .validated()
            .unwrap();
        // 地址由本机解析，但使用固定的解析结果。即使代理未生效也不会访问外网。
        let client = apply(reqwest::Client::builder(), &config)
            .resolve("socks-target.invalid", endpoint)
            .build()
            .unwrap();
        let proxy = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]); // SOCKS5，仅提供无认证方式。
            stream.write_all(&[5, 0]).await.unwrap();

            let mut connect = [0; 10];
            stream.read_exact(&mut connect).await.unwrap();
            assert_eq!(connect[..8], [5, 1, 0, 1, 127, 0, 0, 1]);
            assert_eq!(connect[8..], endpoint.port().to_be_bytes());
            stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();

            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /check HTTP/1.1\r\n");
            loop {
                line.clear();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            stream.get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        };
        let request = async {
            let response = client
                .get(format!("http://socks-target.invalid:{}/check", endpoint.port()))
                .send()
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(proxy, request);
        })
        .await
        .unwrap();
    }

    #[test]
    fn modes_and_custom_schemes_build_both_kinds_of_client() {
        for (mode, address) in [
            (ProxyMode::Direct, ""),
            (ProxyMode::System, ""),
            (ProxyMode::Custom, "http://127.0.0.1:7890"),
            (ProxyMode::Custom, "socks5://127.0.0.1:7897"),
            (ProxyMode::Custom, "socks5h://127.0.0.1:7897"),
        ] {
            let config = config(mode, address, "localhost").validated().unwrap();
            apply(reqwest::Client::builder(), &config).build().unwrap();
            apply_blocking(reqwest::blocking::Client::builder(), &config)
                .build()
                .unwrap();
        }
    }

    #[test]
    fn model_proxy_encrypts_preserves_clears_and_redacts_password() {
        let initial = ModelProxyConfig {
            mode: ModelProxyMode::Custom,
            url: "127.0.0.1:59189".into(),
            username: "alice".into(),
            password: "secret-pass".into(),
            has_password: false,
            clear_password: false,
        };
        let stored = initial.prepare_for_storage(None).unwrap();
        assert_eq!(stored.url, "http://127.0.0.1:59189");
        assert!(stored.password.starts_with("v2:"));
        assert_ne!(stored.password, "secret-pass");
        assert!(stored.has_password);

        let public = stored.redacted();
        assert!(public.password.is_empty());
        assert!(public.has_password);

        // Blank password on same URL keeps stored password.
        let kept = public.prepare_for_storage(Some(&stored)).unwrap();
        assert_eq!(
            crate::llm::decrypt_api_key(&kept.password),
            "secret-pass"
        );
        assert!(kept.has_password);

        // Changing proxy URL without entering a new password does not leak old password.
        let moved = ModelProxyConfig {
            url: "http://127.0.0.1:59999".into(),
            ..public.clone()
        }
        .prepare_for_storage(Some(&stored))
        .unwrap();
        assert!(moved.password.is_empty());
        assert!(!moved.has_password);

        // Explicit clear removes stored password.
        let cleared = ModelProxyConfig {
            clear_password: true,
            ..public
        }
        .prepare_for_storage(Some(&stored))
        .unwrap();
        assert!(cleared.password.is_empty());
        assert!(!cleared.has_password);
    }

    #[test]
    fn model_proxy_validation_and_route_bypass_loopback() {
        let bad_creds = ModelProxyConfig {
            mode: ModelProxyMode::Custom,
            url: "http://user:pass@127.0.0.1:8080".into(),
            ..ModelProxyConfig::default()
        };
        assert!(bad_creds.prepare_for_storage(None).is_err());

        let custom = ModelProxyConfig {
            mode: ModelProxyMode::Custom,
            url: "socks5://127.0.0.1:59189".into(),
            username: "bob".into(),
            password: "pw".into(),
            has_password: false,
            clear_password: false,
        }
        .prepare_for_storage(None)
        .unwrap();
        let route = custom_model_route(&custom).unwrap();
        assert_eq!(route.target(&url("http://127.0.0.1:11434/api/chat")), None);
        assert_eq!(route.target(&url("http://localhost:11434/api/chat")), None);
        let remote_proxy = route.target(&url("https://api.example.com/v1/chat/completions")).unwrap();
        assert_eq!(remote_proxy.scheme(), "socks5");
        assert_eq!(remote_proxy.username(), "bob");
        assert_eq!(remote_proxy.password(), Some("pw"));

        let mut exported = serde_json::json!({ "id": "m1", "proxy": custom });
        strip_model_proxy_password(&mut exported);
        assert_eq!(exported["proxy"]["password"], "");
        assert_eq!(exported["proxy"]["has_password"], false);
    }

    #[tokio::test]
    async fn model_proxy_custom_http_sends_basic_auth_and_overrides_global_direct() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let global = config(ProxyMode::Direct, "", "");
        let model_proxy = ModelProxyConfig {
            mode: ModelProxyMode::Custom,
            url: format!("http://{proxy_addr}"),
            username: "alice".into(),
            password: "secret".into(),
            has_password: false,
            clear_password: false,
        }
        .prepare_for_storage(None)
        .unwrap();
        let client = apply_model(reqwest::Client::builder(), &model_proxy, &global)
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap();

        let proxy = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                headers.push(line);
            }
            assert!(headers[0].starts_with("GET http://model-target.invalid/v1/models HTTP/1.1"));
            // "alice:secret" in base64 is "YWxpY2U6c2VjcmV0".
            assert!(
                headers.iter().any(|h| h.to_ascii_lowercase().starts_with("proxy-authorization: basic ywxpy2u6c2vjcmv0")),
                "expected Proxy-Authorization header, got: {headers:?}"
            );
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        };
        let request = async {
            let response = client
                .get("http://model-target.invalid/v1/models")
                .send()
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "ok");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(proxy, request);
        })
        .await
        .unwrap();
    }
}
