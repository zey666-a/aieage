//! Test support inside the runtime crate: a configuration built from text
//! (loopback HTTP allowed, small budgets) for in-process tests.

use std::path::PathBuf;
use std::sync::Arc;

use radar_core::config::Config;

/// Minimal usable configuration: a dummy model endpoint (never contacted —
/// tests inject a scripted gateway), loopback HTTP allowed so tools can reach
/// the in-process fixture server, short waits.
pub fn test_config() -> Arc<Config> {
    let dir: PathBuf = std::env::temp_dir().join(format!("radar-runtime-test-{}", uuid::Uuid::new_v4().simple()));
    let text = "\
APP_ENV=test
LLM_BASE_URL=http://127.0.0.1:9/v1
LLM_API_KEY=sk-test-key-1234567890abcdef
LLM_MODEL=scripted
HTTP_ALLOW_PRIVATE_NETWORK=true
HTTP_RESPECT_ROBOTS=false
MAX_AGENT_STEPS=12
MAX_AGENT_WORKERS=4
TASK_LEASE_SECONDS=30
TASK_HEARTBEAT_SECONDS=2
MAX_RUN_MINUTES=10
REPORT_RESERVE_MINUTES=5
";
    let cfg = Config::from_env_text(text, dir).expect("test configuration is valid");
    Arc::new(cfg)
}
