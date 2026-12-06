//! Deployment configuration.
//!
//! # Single source of truth (spec 10.4)
//!
//! The running executable reads **only** `<directory of the executable>/.env`.
//! It never falls back to the current working directory or the project root,
//! never reads a second `.env`, and never lets process environment variables
//! override the file. Diagnostics name keys and reasons, never values.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono_tz::Tz;
use cron::Schedule;
use serde::Serialize;

use crate::dotenv::{DotenvError, EnvFile};
use crate::redact::Redactor;

pub const APP_NAME: &str = "AI Egg Radar";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_BIND: &str = "127.0.0.1:7020";

/// A secret value whose `Debug` output is always `[REDACTED]`.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The only way to read the secret. Callers must not log or serialise it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

/// Sanitised configuration problem list.
#[derive(Debug, Default)]
pub struct ConfigError {
    pub env_path: Option<PathBuf>,
    pub fatal: Option<String>,
    pub missing: Vec<String>,
    pub invalid: Vec<(String, String)>,
}

impl ConfigError {
    pub fn fatal(env_path: Option<PathBuf>, message: impl Into<String>) -> Self {
        Self { env_path, fatal: Some(message.into()), ..Default::default() }
    }

    pub fn is_ok(&self) -> bool {
        self.fatal.is_none() && self.missing.is_empty() && self.invalid.is_empty()
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(p) = &self.env_path {
            writeln!(f, "configuration file: {}", p.display())?;
        }
        if let Some(m) = &self.fatal {
            writeln!(f, "error: {m}")?;
        }
        if !self.missing.is_empty() {
            writeln!(f, "missing required settings: {}", self.missing.join(", "))?;
        }
        for (k, reason) in &self.invalid {
            writeln!(f, "invalid setting {k}: {reason}")?;
        }
        writeln!(f, "(values are never printed; fix the file next to the executable and restart)")
    }
}

impl std::error::Error for ConfigError {}

/// Directory of the actually running executable (symlinks resolved).
pub fn exe_dir() -> Result<PathBuf, ConfigError> {
    let exe = std::env::current_exe().map_err(|e| ConfigError::fatal(None, format!("cannot locate the running executable: {e}")))?;
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = resolved.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    Ok(strip_verbatim(dir))
}

/// Removes the Windows `\\?\` verbatim prefix, which is valid for I/O but
/// confusing in diagnostics and rejected by some tools.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => p,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppEnv {
    Production,
    Development,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Ok,
    NotConfigured,
    Invalid,
    Disabled,
}

#[derive(Debug, Clone, Serialize)]
pub struct Capability {
    pub state: CapabilityState,
    pub note: Option<String>,
}

impl Capability {
    fn ok(note: Option<String>) -> Self {
        Self { state: CapabilityState::Ok, note }
    }
    fn not_configured(note: impl Into<String>) -> Self {
        Self { state: CapabilityState::NotConfigured, note: Some(note.into()) }
    }
    fn invalid(note: impl Into<String>) -> Self {
        Self { state: CapabilityState::Invalid, note: Some(note.into()) }
    }
    fn disabled(note: impl Into<String>) -> Self {
        Self { state: CapabilityState::Disabled, note: Some(note.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    StartTls,
    Tls,
    /// Test builds only, loopback only. Rejected at validation otherwise.
    None,
}

/// Configured model prices (USD per million tokens) used for *estimated*
/// cost accounting. Never presented as the provider's actual bill.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LlmPrices {
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: Secret,
    pub model: String,
    pub timeout_seconds: u64,
    pub max_output_tokens: u32,
    pub prices: Option<LlmPrices>,
}

#[derive(Debug, Clone)]
pub struct VisionConfig {
    pub base_url: String,
    pub api_key: Secret,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct SearchConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: Option<Secret>,
    pub paid: bool,
}

#[derive(Debug, Clone)]
pub struct MediaProviderConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: Secret,
    pub mapping_file: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub tls_mode: TlsMode,
    pub username: String,
    pub password: Secret,
    pub from_address: String,
    pub from_name: String,
    pub timeout_seconds: u64,
}

#[derive(Debug, Clone)]
pub struct AdminConfig {
    pub password_hash: Secret,
    pub session_signing_key: Secret,
    pub session_ttl_minutes: u64,
    pub cookie_secure: bool,
}

#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    pub enabled: bool,
    pub collection_cron: String,
    pub report_cron: String,
    pub catch_up: bool,
}

#[derive(Debug, Clone)]
pub struct HttpPolicy {
    pub allow_private_network: bool,
    /// Allow 198.18.0.0/15 (RFC 2544 benchmark range), which is what a local
    /// TUN proxy in fake-IP mode answers for every name. Loopback, private,
    /// link-local, CGNAT and cloud metadata addresses stay blocked.
    pub allow_fake_ip_range: bool,
    pub user_agent: String,
    pub max_body_bytes: usize,
    pub max_redirects: u8,
    pub respect_robots: bool,
    pub robots_cache_hours: u64,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_agent_workers: u32,
    pub max_http_concurrency: u32,
    pub max_llm_concurrency: u32,
    pub max_browser_concurrency: u32,
    pub browser_headless: bool,
    pub browser_no_sandbox: bool,
    pub max_browser_tabs: u32,
    pub browser_executable_path: Option<PathBuf>,
    pub browser_idle_seconds: u64,
    pub http_timeout_seconds: u64,
    pub browser_timeout_seconds: u64,
    pub max_agent_steps: u32,
    pub max_exploration_depth: u32,
    pub max_derived_tasks_per_run: u32,
    pub max_derived_tasks_per_root: u32,
    pub root_budget_factor: u32,
    pub derived_worker_reserve: u32,
    pub max_repeat_actions: u32,
    pub max_no_progress_steps: u32,
    pub max_supervisor_interventions: u32,
    pub max_recovery_attempts: u32,
    pub max_source_task_seconds: u64,
    pub max_explore_task_seconds: u64,
    pub max_recovery_seconds: u64,
    pub max_verification_seconds: u64,
    pub max_recheck_task_seconds: u64,
    pub max_review_seconds: u64,
    pub max_validate_task_seconds: u64,
    pub base_task_budget_percent: u32,
    pub exploration_budget_percent: u32,
    pub task_lease_seconds: u64,
    pub task_heartbeat_seconds: u64,
}

#[derive(Debug, Clone, Default)]
pub struct DailyLimits {
    pub llm_token_limit: Option<u64>,
    pub llm_cost_limit: Option<f64>,
    pub search_request_limit: Option<u64>,
    pub media_request_limit: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct RunConfig {
    pub max_run_minutes: u64,
    pub lookback_hours: u64,
    pub report_reserve_minutes: u64,
    pub expiring_hours: u64,
    pub offer_recheck_days: u64,
    pub llm_digest: bool,
    pub auto_enable_discovered: bool,
    pub source_interval_default_hours: u64,
    pub source_interval_min_hours: u64,
    pub source_interval_max_hours: u64,
}

#[derive(Debug, Clone)]
pub struct MailPolicy {
    pub retry_max: u32,
    pub backoff_minutes: Vec<u64>,
}

#[derive(Debug, Clone)]
pub struct WebPolicy {
    pub public_rate_limit_per_minute: u32,
    pub login_max_failures: u32,
    pub login_lockout_minutes: u64,
    pub sse_max_connections: u32,
    pub admin_body_limit_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct RetentionPolicy {
    pub evidence_body_days: u64,
    pub tool_log_days: u64,
}

#[derive(Debug)]
pub struct Config {
    pub env_path: PathBuf,
    pub base_dir: PathBuf,
    pub app_env: AppEnv,
    pub bind: SocketAddr,
    pub public_base_url: Option<String>,
    pub timezone: Tz,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    pub log_dir: PathBuf,
    pub database_path: PathBuf,
    pub log_level: String,
    pub llm: Option<LlmConfig>,
    pub vision: Option<VisionConfig>,
    pub search: Option<SearchConfig>,
    pub search_fallback: Option<SearchConfig>,
    pub wechat: Option<MediaProviderConfig>,
    pub xiaohongshu: Option<MediaProviderConfig>,
    pub github_token: Option<Secret>,
    pub smtp: Option<SmtpConfig>,
    pub initial_recipients: Vec<String>,
    pub initial_email_enabled: bool,
    pub admin: Option<AdminConfig>,
    pub scheduler: SchedulerConfig,
    pub collection_schedule: Schedule,
    pub report_schedule: Schedule,
    pub http: HttpPolicy,
    pub limits: Limits,
    pub daily: DailyLimits,
    pub run: RunConfig,
    pub mail_policy: MailPolicy,
    pub web: WebPolicy,
    pub retention: RetentionPolicy,
    pub capabilities: BTreeMap<String, Capability>,
    pub redactor: Redactor,
}

/// Everything the status API may expose: no secrets, no recipients.
#[derive(Debug, Serialize, Clone)]
pub struct ConfigSummary {
    pub env: AppEnv,
    pub timezone: String,
    pub config_path: String,
    pub capabilities: BTreeMap<String, Capability>,
    pub scheduler: SchedulerInfo,
    pub llm_model: Option<String>,
    pub browser_headless: bool,
    pub limits_public: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Clone)]
pub struct SchedulerInfo {
    pub enabled: bool,
    pub collection_cron: String,
    pub report_cron: String,
}

struct Reader<'a> {
    env: &'a EnvFile,
    missing: Vec<String>,
    invalid: Vec<(String, String)>,
}

impl<'a> Reader<'a> {
    fn raw(&self, key: &str) -> Option<String> {
        self.env.get(key).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
    }

    fn bad(&mut self, key: &str, reason: impl Into<String>) {
        self.invalid.push((key.to_string(), reason.into()));
    }

    fn req(&mut self, key: &str) -> Option<String> {
        match self.raw(key) {
            Some(v) => Some(v),
            None => {
                self.missing.push(key.to_string());
                None
            }
        }
    }

    fn bool(&mut self, key: &str, default: bool) -> bool {
        match self.raw(key) {
            None => default,
            Some(v) => match v.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => {
                    self.bad(key, "expected true or false");
                    default
                }
            },
        }
    }

    fn num<T: FromStr + PartialOrd + Copy + fmt::Display>(&mut self, key: &str, default: T, min: T, max: T) -> T {
        match self.raw(key) {
            None => default,
            Some(v) => match v.trim().parse::<T>() {
                Ok(n) if n >= min && n <= max => n,
                _ => {
                    self.bad(key, format!("expected a number between {min} and {max}"));
                    default
                }
            },
        }
    }

    fn opt_num<T: FromStr + PartialOrd + Copy + fmt::Display>(&mut self, key: &str, min: T, max: T) -> Option<T> {
        match self.raw(key) {
            None => None,
            Some(v) => match v.trim().parse::<T>() {
                Ok(n) if n >= min && n <= max => Some(n),
                _ => {
                    self.bad(key, format!("expected a number between {min} and {max}, or empty"));
                    None
                }
            },
        }
    }

    fn tz(&mut self, key: &str, default: &str) -> Tz {
        let raw = self.raw(key).unwrap_or_else(|| default.to_string());
        match raw.parse::<Tz>() {
            Ok(tz) => tz,
            Err(_) => {
                self.bad(key, "unknown IANA time zone (e.g. Asia/Shanghai)");
                default.parse().unwrap()
            }
        }
    }

    fn cron(&mut self, key: &str, default: &str) -> Schedule {
        let raw = self.raw(key).unwrap_or_else(|| default.to_string());
        match Schedule::from_str(&raw) {
            Ok(s) => s,
            Err(_) => {
                self.bad(key, "expected a 6-field cron expression: sec min hour day month weekday");
                Schedule::from_str(default).unwrap()
            }
        }
    }

    fn list(&mut self, key: &str) -> Vec<String> {
        match self.raw(key) {
            None => Vec::new(),
            Some(v) => v
                .split(|c| c == ',' || c == ';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }
}

fn valid_http_url(s: &str) -> bool {
    matches!(url::Url::parse(s), Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

fn valid_email(s: &str) -> bool {
    let s = s.trim();
    let ok_chars = !s.is_empty() && !s.chars().any(|c| c.is_control() || c.is_whitespace() || c == '<' || c == '>' || c == ',' || c == ';');
    match s.rfind('@') {
        Some(at) => ok_chars && at > 0 && at + 1 < s.len() && s[..at].contains('@') == false && s[at + 1..].contains('.'),
        None => false,
    }
}

/// Decodes the session signing key: hex (preferred), base64, or raw bytes.
fn decode_signing_key(raw: &str) -> Option<Vec<u8>> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 64 && compact.len() % 2 == 0 && compact.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Ok(bytes) = hex::decode(&compact) {
            return Some(bytes);
        }
    }
    if let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD_NO_PAD, compact.replace('-', "+").replace('_', "/")) {
        if bytes.len() >= 32 {
            return Some(bytes);
        }
    }
    let raw_bytes = raw.as_bytes();
    (raw_bytes.len() >= 32).then(|| raw_bytes.to_vec())
}

fn resolve(base: &Path, value: &str) -> PathBuf {
    let p = PathBuf::from(value);
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

fn search_config(r: &mut Reader, prefix: &str, daily_search_limit: Option<u64>) -> Option<SearchConfig> {
    let provider_key = format!("{prefix}PROVIDER");
    let Some(provider) = r.raw(&provider_key) else {
        // Keys without a provider are a misconfiguration worth flagging.
        if r.raw(&format!("{prefix}API_KEY")).is_some() || r.raw(&format!("{prefix}API_BASE_URL")).is_some() {
            r.bad(&provider_key, "API key/base URL present but provider is not selected");
        }
        return None;
    };
    let provider = provider.to_ascii_lowercase();
    let (default_base, paid) = match provider.as_str() {
        "bing_rss" => ("https://www.bing.com", false),
        "tavily" => ("https://api.tavily.com", true),
        "serper" => ("https://google.serper.dev", true),
        "brave" => ("https://api.search.brave.com/res/v1", true),
        other => {
            r.bad(&provider_key, format!("unknown search provider `{other}` (supported: bing_rss, tavily, serper, brave)"));
            return None;
        }
    };
    let base_key = format!("{prefix}API_BASE_URL");
    let base_url = r.raw(&base_key).unwrap_or_else(|| default_base.to_string());
    if !valid_http_url(&base_url) {
        r.bad(&base_key, "expected an http(s) URL");
        return None;
    }
    let key_key = format!("{prefix}API_KEY");
    let api_key = r.raw(&key_key).map(Secret::new);
    if api_key.is_none() && paid {
        r.missing.push(key_key);
        return None;
    }
    if paid && daily_search_limit.is_none() {
        r.bad("DAILY_SEARCH_REQUEST_LIMIT", format!("paid search provider `{provider}` requires a daily request limit before it can be enabled"));
        return None;
    }
    Some(SearchConfig { provider, base_url: base_url.trim_end_matches('/').to_string(), api_key, paid })
}

fn media_config(r: &mut Reader, prefix: &str, daily_media_limit: Option<u64>) -> Option<MediaProviderConfig> {
    let provider_key = format!("{prefix}PROVIDER");
    let Some(provider) = r.raw(&provider_key) else { return None };
    let base_key = format!("{prefix}API_BASE_URL");
    let Some(base_url) = r.raw(&base_key) else {
        r.missing.push(base_key);
        return None;
    };
    if !valid_http_url(&base_url) {
        r.bad(&base_key, "expected an http(s) URL");
        return None;
    }
    let key_key = format!("{prefix}API_KEY");
    let Some(api_key) = r.raw(&key_key) else {
        r.missing.push(key_key);
        return None;
    };
    if daily_media_limit.is_none() {
        r.bad("DAILY_MEDIA_REQUEST_LIMIT", format!("media provider `{provider}` requires a daily request limit before it can be enabled"));
        return None;
    }
    let mapping_key = format!("{prefix}MAPPING_FILE");
    let mapping_file = r.raw(&mapping_key).map(|p| p.into());
    Some(MediaProviderConfig { provider: provider.to_ascii_lowercase(), base_url: base_url.trim_end_matches('/').to_string(), api_key: Secret::new(api_key), mapping_file })
}

impl Config {
    /// Production path: the `.env` next to the running executable.
    pub fn load() -> Result<Self, ConfigError> {
        let dir = exe_dir()?;
        Self::load_in(&dir)
    }

    pub fn load_in(dir: &Path) -> Result<Self, ConfigError> {
        let env_path = dir.join(".env");
        let env = EnvFile::load_from(&env_path).map_err(|e: DotenvError| ConfigError::fatal(Some(env_path), e.to_string()))?;
        Self::build(env, dir.to_path_buf())
    }

    /// Builds a configuration from `.env`-format text without reading a file
    /// (tests of the upper crates, diagnostics on arbitrary files).
    pub fn from_env_text(text: &str, base_dir: PathBuf) -> Result<Self, ConfigError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let env = EnvFile::from_text(base_dir.join(".env"), text);
        Self::build(env, base_dir)
    }

    fn build(env: EnvFile, base_dir: PathBuf) -> Result<Self, ConfigError> {
        let env_path = env.path().to_path_buf();
        let mut r = Reader { env: &env, missing: Vec::new(), invalid: Vec::new() };

        let app_env = match r.raw("APP_ENV").unwrap_or_else(|| "production".into()).to_ascii_lowercase().as_str() {
            "production" | "prod" => AppEnv::Production,
            "development" | "dev" => AppEnv::Development,
            "test" => AppEnv::Test,
            other => {
                r.bad("APP_ENV", format!("unknown value `{other}` (production | development | test)"));
                AppEnv::Production
            }
        };

        let bind = match r.raw("APP_BIND").unwrap_or_else(|| DEFAULT_BIND.into()).parse::<SocketAddr>() {
            Ok(a) => a,
            Err(_) => {
                r.bad("APP_BIND", "expected host:port, e.g. 127.0.0.1:7020");
                DEFAULT_BIND.parse().unwrap()
            }
        };

        let public_base_url = r.raw("PUBLIC_BASE_URL").map(|u| {
            let u = u.trim_end_matches('/').to_string();
            if !valid_http_url(&u) {
                r.bad("PUBLIC_BASE_URL", "expected an http(s) URL without path");
            }
            u
        });

        let timezone = r.tz("APP_TIMEZONE", "Asia/Shanghai");
        let data_dir = resolve(&base_dir, &r.raw("DATA_DIR").unwrap_or_else(|| "data".into()));
        let web_dir = resolve(&base_dir, &r.raw("WEB_DIR").unwrap_or_else(|| "web".into()));
        let log_dir = resolve(&base_dir, &r.raw("LOG_DIR").unwrap_or_else(|| "logs".into()));
        let database_path = resolve(&base_dir, &r.raw("DATABASE_PATH").unwrap_or_else(|| "data/radar.db".into()));
        let log_level = r.raw("LOG_LEVEL").unwrap_or_else(|| "info".into()).to_ascii_lowercase();
        if !["trace", "debug", "info", "warn", "error"].contains(&log_level.as_str()) {
            r.bad("LOG_LEVEL", "expected trace | debug | info | warn | error");
        }

        // ---- Daily limits are needed to gate paid capabilities.
        let daily = DailyLimits {
            llm_token_limit: r.opt_num::<u64>("DAILY_LLM_TOKEN_LIMIT", 1, u64::MAX),
            llm_cost_limit: r.opt_num::<f64>("DAILY_LLM_COST_LIMIT", 0.000001, f64::MAX),
            search_request_limit: r.opt_num::<u64>("DAILY_SEARCH_REQUEST_LIMIT", 1, u64::MAX),
            media_request_limit: r.opt_num::<u64>("DAILY_MEDIA_REQUEST_LIMIT", 1, u64::MAX),
        };

        // ---- Model prices (optional; required to enforce a cost limit)
        let price_in = r.opt_num::<f64>("LLM_PRICE_INPUT_USD_PER_MTOK", 0.0, 1_000_000.0);
        let price_out = r.opt_num::<f64>("LLM_PRICE_OUTPUT_USD_PER_MTOK", 0.0, 1_000_000.0);
        let prices = match (price_in, price_out) {
            (Some(a), Some(b)) => Some(LlmPrices { input_usd_per_mtok: a, output_usd_per_mtok: b }),
            (None, None) => None,
            _ => {
                r.bad("LLM_PRICE_INPUT_USD_PER_MTOK", "both LLM_PRICE_INPUT_USD_PER_MTOK and LLM_PRICE_OUTPUT_USD_PER_MTOK are required together");
                None
            }
        };
        if daily.llm_cost_limit.is_some() && prices.is_none() {
            r.bad("DAILY_LLM_COST_LIMIT", "a cost limit cannot be enforced without LLM_PRICE_INPUT_USD_PER_MTOK / LLM_PRICE_OUTPUT_USD_PER_MTOK");
        }

        // ---- LLM
        let llm_base = r.raw("LLM_BASE_URL");
        let llm_key = r.raw("LLM_API_KEY");
        let llm_model = r.raw("LLM_MODEL");
        let mut missing_llm: Vec<&str> = Vec::new();
        if llm_base.is_none() {
            missing_llm.push("LLM_BASE_URL");
        }
        if llm_key.is_none() {
            missing_llm.push("LLM_API_KEY");
        }
        if llm_model.is_none() {
            missing_llm.push("LLM_MODEL");
        }
        let mut llm = None;
        // Fully absent → capability "not configured". Partially present → error.
        if !missing_llm.is_empty() && missing_llm.len() < 3 {
            r.missing.extend(missing_llm.iter().map(|s| s.to_string()));
        }
        if missing_llm.is_empty() {
            if let (Some(base), Some(key), Some(model)) = (llm_base, llm_key, llm_model) {
                if valid_http_url(&base) {
                    llm = Some(LlmConfig {
                        provider: r.raw("LLM_PROVIDER").unwrap_or_else(|| "openai_compatible".into()).to_ascii_lowercase(),
                        base_url: base.trim_end_matches('/').to_string(),
                        api_key: Secret::new(key),
                        model,
                        timeout_seconds: r.num("LLM_TIMEOUT_SECONDS", 120, 5, 3600),
                        max_output_tokens: r.num("LLM_MAX_OUTPUT_TOKENS", 4000, 256, 200_000),
                        prices,
                    });
                } else {
                    r.bad("LLM_BASE_URL", "expected an http(s) URL");
                }
            }
        }

        let mut vision = None;
        let vision_model = r.raw("LLM_VISION_MODEL");
        if let Some(model) = vision_model {
            let base = r.raw("LLM_VISION_BASE_URL").or_else(|| llm.as_ref().map(|l| l.base_url.clone()));
            let key = r.raw("LLM_VISION_API_KEY").or_else(|| llm.as_ref().map(|l| l.api_key.expose().to_string()));
            match (base, key) {
                (Some(base), Some(key)) if valid_http_url(&base) => {
                    vision = Some(VisionConfig { base_url: base.trim_end_matches('/').to_string(), api_key: Secret::new(key), model });
                }
                _ => r.bad("LLM_VISION_MODEL", "vision model also needs a valid LLM_VISION_BASE_URL / LLM_VISION_API_KEY (or the main LLM settings)"),
            }
        } else if llm.is_some() && r.bool("LLM_MAIN_SUPPORTS_VISION", false) {
            let l = llm.as_ref().unwrap().clone();
            vision = Some(VisionConfig { base_url: l.base_url, api_key: l.api_key, model: l.model });
        }

        // ---- Search / media / github
        let search = search_config(&mut r, "SEARCH_", daily.search_request_limit);
        let search_fallback = search_config(&mut r, "SEARCH_FALLBACK_", daily.search_request_limit);
        let wechat = media_config(&mut r, "WECHAT_DATA_", daily.media_request_limit);
        let xiaohongshu = media_config(&mut r, "XIAOHONGSHU_DATA_", daily.media_request_limit);
        let github_token = r.raw("GITHUB_TOKEN").map(Secret::new);

        // ---- SMTP sender
        let smtp_keys = ["SMTP_HOST", "SMTP_PORT", "SMTP_TLS_MODE", "SMTP_USERNAME", "SMTP_PASSWORD", "SMTP_FROM_ADDRESS"];
        let any_smtp = smtp_keys.iter().any(|k| r.raw(k).is_some()) || r.raw("SMTP_FROM_NAME").is_some();
        let mut smtp = None;
        if any_smtp {
            let host = r.req("SMTP_HOST");
            let username = r.req("SMTP_USERNAME");
            let password = r.req("SMTP_PASSWORD");
            let from_address = r.req("SMTP_FROM_ADDRESS");
            let port = r.num::<u16>("SMTP_PORT", 587, 1, 65535);
            let mode_raw = r.raw("SMTP_TLS_MODE").unwrap_or_else(|| "starttls".into()).to_ascii_lowercase();
            let tls_mode = match mode_raw.as_str() {
                "starttls" => Some(TlsMode::StartTls),
                "tls" | "ssl" => Some(TlsMode::Tls),
                "none" | "plain" => {
                    if app_env == AppEnv::Test && host.as_deref().map(|h| h == "127.0.0.1" || h.eq("localhost")).unwrap_or(false) {
                        Some(TlsMode::None)
                    } else {
                        r.bad("SMTP_TLS_MODE", "plaintext SMTP is not allowed (use starttls or tls); `none` exists for loopback tests only");
                        None
                    }
                }
                _ => {
                    r.bad("SMTP_TLS_MODE", "expected starttls or tls");
                    None
                }
            };
            if let Some(addr) = &from_address {
                if !valid_email(addr) {
                    r.bad("SMTP_FROM_ADDRESS", "expected the sender e-mail address (e.g. user@example.com), not a host name");
                }
            }
            if host.as_deref() == Some("smtp.qq.com") && from_address.as_deref() == Some("smtp.qq.com") {
                r.invalid.retain(|(k, _)| k != "SMTP_FROM_ADDRESS");
                r.bad("SMTP_FROM_ADDRESS", "looks like the SMTP host was entered as the sender address");
            }
            if let (Some(host), Some(username), Some(password), Some(from_address), Some(tls_mode)) = (host, username, password, from_address, tls_mode) {
                smtp = Some(SmtpConfig {
                    host,
                    port,
                    tls_mode,
                    username,
                    password: Secret::new(password),
                    from_address,
                    from_name: r.raw("SMTP_FROM_NAME").unwrap_or_else(|| APP_NAME.to_string()),
                    timeout_seconds: r.num("SMTP_TIMEOUT_SECONDS", 30, 5, 600),
                });
            }
        }
        let initial_recipients: Vec<String> = r.list("INITIAL_REPORT_RECIPIENTS").into_iter().filter(|e| valid_email(e)).collect();
        let initial_email_enabled = r.bool("INITIAL_EMAIL_ENABLED", false);

        // ---- Admin auth
        let hash_raw = r.raw("ADMIN_PASSWORD_HASH");
        let sign_raw = r.raw("SESSION_SIGNING_KEY");
        let mut admin = None;
        if hash_raw.is_some() || sign_raw.is_some() {
            let hash_ok = hash_raw.as_deref().and_then(|h| argon2::password_hash::phc::PasswordHash::new(h).ok()).filter(|h| h.algorithm.as_str() == "argon2id");
            let key_bytes = sign_raw.as_deref().and_then(decode_signing_key);
            if hash_ok.is_none() {
                r.bad("ADMIN_PASSWORD_HASH", "expected an Argon2id PHC string from `ai-egg-radar hash-password`");
            }
            if key_bytes.is_none() {
                r.bad("SESSION_SIGNING_KEY", "expected at least 32 random bytes (64 hex characters from `ai-egg-radar gen-session-key`)");
            }
            if let (Some(hash), Some(_)) = (hash_ok, key_bytes) {
                admin = Some(AdminConfig {
                    password_hash: Secret::new(hash.to_string()),
                    session_signing_key: Secret::new(sign_raw.unwrap_or_default()),
                    session_ttl_minutes: r.num("ADMIN_SESSION_TTL_MINUTES", 60, 1, 24 * 60),
                    cookie_secure: r.bool("SESSION_COOKIE_SECURE", true),
                });
            }
        }

        // ---- Scheduler
        let scheduler = SchedulerConfig {
            enabled: r.bool("SCHEDULER_ENABLED", false),
            collection_cron: r.raw("COLLECTION_CRON").unwrap_or_else(|| "0 0 2 * * *".into()),
            report_cron: r.raw("REPORT_CRON").unwrap_or_else(|| "0 0 8 * * *".into()),
            catch_up: r.bool("SCHEDULER_CATCH_UP", true),
        };
        let collection_schedule = r.cron("COLLECTION_CRON", "0 0 2 * * *");
        let report_schedule = r.cron("REPORT_CRON", "0 0 8 * * *");

        // ---- HTTP policy
        let allow_private = r.bool("HTTP_ALLOW_PRIVATE_NETWORK", false);
        if allow_private && app_env == AppEnv::Production {
            r.bad("HTTP_ALLOW_PRIVATE_NETWORK", "private-network access cannot be enabled when APP_ENV=production");
        }
        let http = HttpPolicy {
            allow_private_network: allow_private && app_env != AppEnv::Production,
            allow_fake_ip_range: r.bool("HTTP_ALLOW_FAKE_IP_RANGE", false),
            user_agent: r.raw("HTTP_USER_AGENT").unwrap_or_else(|| format!("AIEggRadar/{VERSION} (+public-source-monitoring)")),
            max_body_bytes: r.num::<u64>("HTTP_MAX_BODY_BYTES", 2 * 1024 * 1024, 16 * 1024, 64 * 1024 * 1024) as usize,
            max_redirects: r.num::<u64>("HTTP_MAX_REDIRECTS", 5, 0, 10) as u8,
            respect_robots: r.bool("HTTP_RESPECT_ROBOTS", true),
            robots_cache_hours: r.num("ROBOTS_CACHE_HOURS", 24, 1, 24 * 30),
        };

        // ---- Limits
        let base_pct = r.num::<u32>("BASE_TASK_BUDGET_PERCENT", 55, 1, 100);
        let expl_pct = r.num::<u32>("EXPLORATION_BUDGET_PERCENT", 20, 0, 100);
        if base_pct + expl_pct > 100 {
            r.bad("BASE_TASK_BUDGET_PERCENT", "BASE_TASK_BUDGET_PERCENT + EXPLORATION_BUDGET_PERCENT must not exceed 100 (the rest is reserved for verification, recovery, review and reporting)");
        }
        let limits = Limits {
            max_agent_workers: r.num("MAX_AGENT_WORKERS", 4, 1, 64),
            max_http_concurrency: r.num("MAX_HTTP_CONCURRENCY", 5, 1, 64),
            max_llm_concurrency: r.num("MAX_LLM_CONCURRENCY", 2, 1, 32),
            max_browser_concurrency: r.num("MAX_BROWSER_CONCURRENCY", 1, 1, 4),
            browser_headless: r.bool("BROWSER_HEADLESS", true),
            browser_no_sandbox: r.bool("BROWSER_NO_SANDBOX", false),
            max_browser_tabs: r.num("MAX_BROWSER_TABS", 2, 1, 8),
            browser_executable_path: r.raw("BROWSER_EXECUTABLE_PATH").map(|p| resolve(&base_dir, &p)),
            browser_idle_seconds: r.num("BROWSER_IDLE_SECONDS", 120, 10, 3600),
            http_timeout_seconds: r.num("HTTP_TIMEOUT_SECONDS", 30, 3, 300),
            browser_timeout_seconds: r.num("BROWSER_TIMEOUT_SECONDS", 60, 5, 600),
            max_agent_steps: r.num("MAX_AGENT_STEPS", 40, 4, 400),
            max_exploration_depth: r.num("MAX_EXPLORATION_DEPTH", 3, 1, 8),
            max_derived_tasks_per_run: r.num("MAX_DERIVED_TASKS_PER_RUN", 100, 1, 5000),
            max_derived_tasks_per_root: r.num("MAX_DERIVED_TASKS_PER_ROOT", 6, 1, 100),
            root_budget_factor: r.num("ROOT_BUDGET_FACTOR", 3, 1, 20),
            derived_worker_reserve: r.num("DERIVED_WORKER_RESERVE", 2, 0, 32),
            max_repeat_actions: r.num("MAX_REPEAT_ACTIONS", 3, 2, 20),
            max_no_progress_steps: r.num("MAX_NO_PROGRESS_STEPS", 5, 2, 50),
            max_supervisor_interventions: r.num("MAX_SUPERVISOR_INTERVENTIONS", 2, 1, 10),
            max_recovery_attempts: r.num("MAX_RECOVERY_ATTEMPTS", 5, 1, 50),
            max_source_task_seconds: r.num("MAX_SOURCE_TASK_SECONDS", 120, 10, 3600),
            max_explore_task_seconds: r.num("MAX_EXPLORE_TASK_SECONDS", 120, 10, 3600),
            max_recovery_seconds: r.num("MAX_RECOVERY_SECONDS", 300, 10, 7200),
            max_verification_seconds: r.num("MAX_VERIFICATION_SECONDS", 300, 10, 7200),
            max_recheck_task_seconds: r.num("MAX_RECHECK_TASK_SECONDS", 120, 10, 3600),
            max_review_seconds: r.num("MAX_REVIEW_SECONDS", 600, 30, 7200),
            max_validate_task_seconds: r.num("MAX_VALIDATE_TASK_SECONDS", 90, 10, 1800),
            base_task_budget_percent: base_pct,
            exploration_budget_percent: expl_pct,
            task_lease_seconds: r.num("TASK_LEASE_SECONDS", 30, 5, 600),
            task_heartbeat_seconds: r.num("TASK_HEARTBEAT_SECONDS", 5, 1, 60),
        };

        // ---- Run policy
        let run = RunConfig {
            max_run_minutes: r.num("MAX_RUN_MINUTES", 300, 5, 24 * 60),
            lookback_hours: r.num("LOOKBACK_HOURS", 72, 1, 24 * 30),
            report_reserve_minutes: r.num("REPORT_RESERVE_MINUTES", 15, 5, 240),
            expiring_hours: r.num("EXPIRING_HOURS", 72, 1, 24 * 30),
            offer_recheck_days: r.num("OFFER_RECHECK_DAYS", 3, 1, 90),
            llm_digest: r.bool("REPORT_LLM_DIGEST", false),
            auto_enable_discovered: r.bool("AUTO_ENABLE_DISCOVERED", false),
            source_interval_default_hours: r.num("SOURCE_INTERVAL_DEFAULT_HOURS", 24, 1, 720),
            source_interval_min_hours: r.num("SOURCE_INTERVAL_MIN_HOURS", 24, 1, 720),
            source_interval_max_hours: r.num("SOURCE_INTERVAL_MAX_HOURS", 720, 24, 24 * 365),
        };
        let backoff: Vec<u64> = r
            .list("MAIL_BACKOFF_MINUTES")
            .iter()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        let mail_policy = MailPolicy {
            retry_max: r.num("MAIL_RETRY_MAX", 5, 0, 20),
            backoff_minutes: if backoff.is_empty() { vec![1, 5, 15, 60, 180] } else { backoff },
        };
        let web = WebPolicy {
            public_rate_limit_per_minute: r.num("PUBLIC_RATE_LIMIT_PER_MINUTE", 120, 6, 6000),
            login_max_failures: r.num("LOGIN_MAX_FAILURES", 5, 1, 100),
            login_lockout_minutes: r.num("LOGIN_LOCKOUT_MINUTES", 10, 1, 24 * 60),
            sse_max_connections: r.num("SSE_MAX_CONNECTIONS", 200, 1, 5000),
            admin_body_limit_bytes: r.num::<u64>("ADMIN_BODY_LIMIT_BYTES", 2 * 1024 * 1024, 16 * 1024, 32 * 1024 * 1024) as usize,
        };
        let retention = RetentionPolicy {
            evidence_body_days: r.num("EVIDENCE_BODY_RETENTION_DAYS", 30, 1, 3650),
            tool_log_days: r.num("TOOL_LOG_RETENTION_DAYS", 14, 1, 365),
        };

        if !r.missing.is_empty() || !r.invalid.is_empty() {
            return Err(ConfigError { env_path: Some(env_path), fatal: None, missing: r.missing, invalid: r.invalid });
        }

        let cfg = Self {
            env_path,
            base_dir,
            app_env,
            bind,
            public_base_url,
            timezone,
            data_dir,
            web_dir,
            log_dir,
            database_path,
            log_level,
            llm,
            vision,
            search,
            search_fallback,
            wechat,
            xiaohongshu,
            github_token,
            smtp,
            initial_recipients,
            initial_email_enabled,
            admin,
            scheduler,
            collection_schedule,
            report_schedule,
            http,
            limits,
            daily,
            run,
            mail_policy,
            web,
            retention,
            capabilities: BTreeMap::new(),
            redactor: Redactor::default(),
        };
        Ok(cfg.with_capabilities_and_redactor())
    }

    /// Computes capability states and the secret redactor. Infallible.
    fn with_capabilities_and_redactor(mut self) -> Self {
        let mut caps = BTreeMap::new();
        caps.insert(
            "llm".into(),
            match &self.llm {
                Some(_) => Capability::ok(None::<String>),
                None => Capability::not_configured("model API is not configured: collection and analysis are disabled, public history stays readable"),
            },
        );
        caps.insert("vision".into(), match (&self.vision, &self.llm) {
            (Some(_), _) => Capability::ok(None::<String>),
            (None, Some(_)) => Capability::disabled("no vision model configured; image content will be reported as not analysed"),
            (None, None) => Capability::not_configured("requires the model API"),
        });
        let search_cap = |s: &Option<SearchConfig>| match s {
            Some(c) => Capability::ok(Some(if c.paid { "paid provider; limited by DAILY_SEARCH_REQUEST_LIMIT".into() } else { "free public RSS interface; polite rate limits apply".into() })),
            None => Capability::not_configured("no search provider: discovery and keyword search are unavailable"),
        };
        caps.insert("search".into(), search_cap(&self.search));
        caps.insert("search_fallback".into(), match (&self.search_fallback, &self.search) {
            (Some(f), _) => Capability::ok(Some(format!("{} used when the primary provider fails", f.provider))),
            (None, Some(_)) => Capability::not_configured("no fallback provider"),
            (None, None) => Capability::not_configured("no search provider"),
        });
        let media_cap = |m: &Option<MediaProviderConfig>, name: &str| match m {
            Some(c) => Capability::ok(Some(format!("provider `{}`; limited by DAILY_MEDIA_REQUEST_LIMIT", c.provider))),
            None => Capability::not_configured(format!("no authorised {name} data provider; {name} sources stay unverified and are never faked")),
        };
        caps.insert("wechat".into(), media_cap(&self.wechat, "WeChat official account"));
        caps.insert("xiaohongshu".into(), media_cap(&self.xiaohongshu, "Xiaohongshu"));
        caps.insert(
            "github".into(),
            match &self.github_token {
                Some(_) => Capability::ok(Some("authenticated API (5000 req/h)".into())),
                None => Capability::ok(Some("anonymous API (60 req/h); set GITHUB_TOKEN to raise the limit".into())),
            },
        );
        caps.insert(
            "smtp".into(),
            match &self.smtp {
                Some(_) => Capability::ok(None::<String>),
                None => Capability::not_configured("SMTP sender is not configured: reports are published to the Web only and never reported as sent"),
            },
        );
        caps.insert(
            "admin_auth".into(),
            match &self.admin {
                Some(_) => Capability::ok(None::<String>),
                None => Capability::not_configured("ADMIN_PASSWORD_HASH / SESSION_SIGNING_KEY missing or invalid: all admin and mail-settings endpoints are closed (public reading unaffected)"),
            },
        );
        caps.insert(
            "scheduler".into(),
            if self.scheduler.enabled { Capability::ok(None::<String>) } else { Capability::disabled("SCHEDULER_ENABLED=false: runs only start manually") },
        );
        caps.insert("browser".into(), Capability::ok(Some(if self.limits.browser_headless { "headless, on demand".into() } else { "headed, on demand".into() })));
        self.capabilities = caps;

        let mut secrets: Vec<String> = Vec::new();
        let push = |s: &Secret, out: &mut Vec<String>| {
            let v = s.expose().trim().to_string();
            if !v.is_empty() {
                out.push(v);
            }
        };
        if let Some(l) = &self.llm {
            push(&l.api_key, &mut secrets);
        }
        if let Some(v) = &self.vision {
            if v.api_key.expose() != self.llm.as_ref().map(|l| l.api_key.expose()).unwrap_or("") {
                push(&v.api_key, &mut secrets);
            }
        }
        for s in [&self.search, &self.search_fallback].into_iter().flatten() {
            if let Some(k) = &s.api_key {
                push(k, &mut secrets);
            }
        }
        for m in [&self.wechat, &self.xiaohongshu].into_iter().flatten() {
            push(&m.api_key, &mut secrets);
        }
        if let Some(t) = &self.github_token {
            push(t, &mut secrets);
        }
        if let Some(s) = &self.smtp {
            push(&s.password, &mut secrets);
        }
        if let Some(a) = &self.admin {
            push(&a.password_hash, &mut secrets);
            push(&a.session_signing_key, &mut secrets);
        }
        self.redactor = Redactor::new(secrets);
        self
    }

    pub fn cap(&self, name: &str) -> &Capability {
        self.capabilities.get(name).unwrap_or(&Capability { state: CapabilityState::NotConfigured, note: None })
    }

    pub fn cap_ok(&self, name: &str) -> bool {
        self.cap(name).state == CapabilityState::Ok
    }

    pub fn summary(&self) -> ConfigSummary {
        let mut limits_public = BTreeMap::new();
        limits_public.insert("max_agent_workers".into(), serde_json::json!(self.limits.max_agent_workers));
        limits_public.insert("max_llm_concurrency".into(), serde_json::json!(self.limits.max_llm_concurrency));
        limits_public.insert("max_browser_concurrency".into(), serde_json::json!(self.limits.max_browser_concurrency));
        limits_public.insert("max_agent_steps".into(), serde_json::json!(self.limits.max_agent_steps));
        limits_public.insert("max_exploration_depth".into(), serde_json::json!(self.limits.max_exploration_depth));
        limits_public.insert("max_derived_tasks_per_run".into(), serde_json::json!(self.limits.max_derived_tasks_per_run));
        limits_public.insert("max_run_minutes".into(), serde_json::json!(self.run.max_run_minutes));
        limits_public.insert("base_task_budget_percent".into(), serde_json::json!(self.limits.base_task_budget_percent));
        limits_public.insert("exploration_budget_percent".into(), serde_json::json!(self.limits.exploration_budget_percent));
        ConfigSummary {
            env: self.app_env,
            timezone: self.timezone.to_string(),
            config_path: self.env_path.display().to_string(),
            capabilities: self.capabilities.clone(),
            scheduler: SchedulerInfo { enabled: self.scheduler.enabled, collection_cron: self.scheduler.collection_cron.clone(), report_cron: self.scheduler.report_cron.clone() },
            llm_model: self.llm.as_ref().map(|l| l.model.clone()),
            browser_headless: self.limits.browser_headless,
            limits_public,
        }
    }

    /// Next time the given schedule fires, in the configured timezone.
    pub fn next_fire(&self, schedule: &Schedule, after: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
        let local = after.with_timezone(&self.timezone);
        schedule.after(&local).next().map(|d| d.with_timezone(&chrono::Utc)).unwrap_or(after)
    }

    pub fn web_public_url(&self) -> Option<String> {
        self.public_base_url.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::password_hash::PasswordHasher;
    use chrono::{TimeZone, Utc};

    fn build(text: &str) -> Result<Config, ConfigError> {
        let dir = std::env::temp_dir().join(format!("radar-cfg-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".env"), text).unwrap();
        let r = Config::load_in(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    const BASE: &str = "LLM_BASE_URL=https://api.example.com/v1\nLLM_API_KEY=sk-test-key-1234567890abcdef\nLLM_MODEL=m1\n";

    #[test]
    fn minimal_config_reports_missing_capabilities_without_failing() {
        let c = build(BASE).unwrap();
        assert!(c.cap_ok("llm"));
        assert!(!c.cap_ok("smtp"));
        assert!(!c.cap_ok("admin_auth"));
        assert!(!c.cap_ok("search"));
        assert_eq!(c.bind, DEFAULT_BIND.parse().unwrap());
        assert!(c.database_path.to_string_lossy().replace('\\', "/").ends_with("data/radar.db"));
    }

    #[test]
    fn missing_llm_is_a_capability_not_an_error() {
        let c = build("").unwrap();
        assert!(c.llm.is_none());
        assert_eq!(c.cap("llm").state, CapabilityState::NotConfigured);
    }

    #[test]
    fn partial_llm_config_is_rejected_without_leaking_values() {
        let e = build("LLM_BASE_URL=https://api.example.com/v1\nLLM_API_KEY=sk-test-key-1234567890abcdef\n").unwrap_err();
        assert!(e.missing.contains(&"LLM_MODEL".to_string()));
        assert!(!e.to_string().contains("sk-test-key"));
    }

    #[test]
    fn private_network_is_refused_in_production() {
        let e = build(&format!("{BASE}HTTP_ALLOW_PRIVATE_NETWORK=true\n")).unwrap_err();
        assert!(e.invalid.iter().any(|(k, _)| k == "HTTP_ALLOW_PRIVATE_NETWORK"));
        let t = build(&format!("{BASE}APP_ENV=test\nHTTP_ALLOW_PRIVATE_NETWORK=true\n")).unwrap();
        assert!(t.http.allow_private_network);
    }

    #[test]
    fn smtp_host_swapped_into_from_address_is_flagged() {
        let e = build(&format!("{BASE}SMTP_PORT=587\nSMTP_USERNAME=u@example.com\nSMTP_PASSWORD=pw-123456789\nSMTP_FROM_ADDRESS=smtp.qq.com\n")).unwrap_err();
        assert!(e.missing.contains(&"SMTP_HOST".to_string()));
        assert!(e.invalid.iter().any(|(k, _)| k == "SMTP_FROM_ADDRESS"));
        assert!(!e.to_string().contains("pw-123456789"));
    }

    #[test]
    fn valid_smtp_and_admin_load() {
        let hash = argon2::Argon2::default().hash_password(b"x").unwrap().to_string();
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let c = build(&format!("{BASE}SMTP_HOST=smtp.example.com\nSMTP_USERNAME=u@example.com\nSMTP_PASSWORD=pw-123456789\nSMTP_FROM_ADDRESS=u@example.com\nADMIN_PASSWORD_HASH='{hash}'\nSESSION_SIGNING_KEY={key}\n")).unwrap();
        assert!(c.cap_ok("smtp"));
        assert!(c.cap_ok("admin_auth"));
        assert!(c.redactor.redact("pw-123456789 and key").contains("[REDACTED]"));
    }

    #[test]
    fn paid_search_requires_daily_limit() {
        assert!(build(&format!("{BASE}SEARCH_PROVIDER=tavily\nSEARCH_API_KEY=tvly-1234567890\n")).is_err());
        assert!(build(&format!("{BASE}SEARCH_PROVIDER=tavily\nSEARCH_API_KEY=tvly-1234567890\nDAILY_SEARCH_REQUEST_LIMIT=100\n")).is_ok());
        assert!(build(&format!("{BASE}SEARCH_PROVIDER=bing_rss\n")).unwrap().cap_ok("search"));
    }

    #[test]
    fn next_fire_respects_timezone() {
        let c = build(BASE).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 12, 5, 3, 0, 0).unwrap(); // 11:00 in Shanghai
        let next = c.next_fire(&c.collection_schedule, after);
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 5, 18, 0, 0).unwrap()); // 02:00 next day Shanghai
    }
}
