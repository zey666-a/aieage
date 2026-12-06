//! In-process test harness: scripted model gateway, fixture HTTP server,
//! mock SMTP transport, and end-to-end acceptance tests (design doc 05).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::{Html, Redirect};
use axum::routing::get;
use axum::Router;
use parking_lot::Mutex;
use radar_core::config::Config;
use radar_db::Db;
use radar_llm::metered::MeteredOutcome;
use radar_llm::{ChatRequest, ChatResponse, LlmContext, LlmError, Message, Role, ToolCall, Usage};
use radar_mail::{MailService, MailTransport};
use radar_runtime::gateway::Gateway;
use radar_runtime::Runtime;
use radar_web::AppState;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub type ScriptFn = Box<dyn FnMut(&LlmContext, &ChatRequest) -> ChatResponse + Send + Sync>;

/// Scripted model gateway: pops responses from a queue or calls a handler.
pub struct ScriptedGateway {
    model: String,
    queue: Mutex<VecDeque<ChatResponse>>,
    fallback: Mutex<Option<ScriptFn>>,
    pub calls: Mutex<Vec<(String, usize)>>,
}

impl ScriptedGateway {
    pub fn new(responses: Vec<ChatResponse>) -> Self {
        Self {
            model: "scripted-test".into(),
            queue: Mutex::new(responses.into()),
            fallback: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn with_handler<F>(f: F) -> Self
    where
        F: FnMut(&LlmContext, &ChatRequest) -> ChatResponse + Send + Sync + 'static,
    {
        Self {
            model: "scripted-test".into(),
            queue: Mutex::new(VecDeque::new()),
            fallback: Mutex::new(Some(Box::new(f))),
            calls: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Gateway for ScriptedGateway {
    fn model(&self) -> String {
        self.model.clone()
    }

    async fn chat(&self, ctx: &LlmContext, req: &ChatRequest, cancel: &CancellationToken) -> Result<MeteredOutcome, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        self.calls.lock().push((ctx.purpose.clone(), req.messages.len()));
        let resp = if let Some(r) = self.queue.lock().pop_front() {
            r
        } else if let Some(ref mut f) = *self.fallback.lock() {
            f(ctx, req)
        } else {
            ChatResponse {
                model: Some(self.model.clone()),
                message: Message { role: Role::Assistant, content: Some(Value::String("done".into())), ..Default::default() },
                finish_reason: Some("stop".into()),
                usage: Usage { prompt_tokens: Some(10), completion_tokens: Some(5), total_tokens: Some(15), ..Default::default() },
                request_id: Some("req-scripted".into()),
            }
        };
        Ok(MeteredOutcome { response: resp, attempts: 1, call_ids: vec!["call-scripted".into()] })
    }
}

pub fn tool_response(name: &str, args: Value) -> ChatResponse {
    ChatResponse {
        model: Some("scripted-test".into()),
        message: Message::assistant(
            None,
            vec![ToolCall {
                id: radar_core::ids::new_id("tc"),
                kind: "function".into(),
                function: radar_llm::types::FunctionCall { name: name.into(), arguments: args.to_string() },
            }],
        ),
        finish_reason: Some("tool_calls".into()),
        usage: Usage { prompt_tokens: Some(50), completion_tokens: Some(30), total_tokens: Some(80), ..Default::default() },
        request_id: Some("req-scripted".into()),
    }
}

pub struct MockMail {
    pub fail: Mutex<bool>,
    pub sent: Mutex<Vec<(String, String)>>,
}

impl MockMail {
    pub fn new(fail: bool) -> Arc<Self> {
        Arc::new(Self { fail: Mutex::new(fail), sent: Mutex::new(Vec::new()) })
    }
}

#[async_trait]
impl MailTransport for MockMail {
    async fn send(&self, to: &str, subject: &str, _html: &str, _text: &str) -> Result<()> {
        if *self.fail.lock() {
            anyhow::bail!("mock smtp refused");
        }
        self.sent.lock().push((to.to_string(), subject.to_string()));
        Ok(())
    }
}

/// Starts a local HTTP fixture server on `127.0.0.1:0` with test pages.
pub async fn start_fixture_site() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/official/qoder",
            get(|| async {
                Html("<html><head><title>Qoder 官方福利</title></head><body><h1>Qoder 新用户福利</h1><p>新用户注册即送 1000000 tokens 免费额度，活动时间 2026-12-01 至 2026-12-31。</p><a href=\"/official/qoder/claim\">立即领取</a></body></html>")
            }),
        )
        .route(
            "/official/qoder/claim",
            get(|| async { Html("<html><body><p>点击登录即可领取 1000000 tokens。</p></body></html>") }),
        )
        .route(
            "/aggregator/news",
            get(|| async {
                Html("<html><head><title>今日 AI 汇总</title></head><body><p>Qoder 新用户注册即送 1000000 tokens 免费额度。</p><p>另据消息，WorkBuddy 近期可能开启内测送积分活动。</p></body></html>")
            }),
        )
        .route(
            "/xss",
            get(|| async {
                Html("<html><head><title><script>alert(1)</script>XSS 测试</title></head><body><p>测试免费送 500 积分</p></body></html>")
            }),
        )
        .route("/broken", get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream error") }))
        .route("/redirect-loopback", get(|| async { Redirect::temporary("http://127.0.0.1:9/secret") }));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

pub struct TestEnv {
    pub dir: TempDir,
    pub cfg: Arc<Config>,
    pub db: Db,
    pub rt: Arc<Runtime>,
    pub mail: Arc<MailService>,
    pub mock_mail: Arc<MockMail>,
    pub state: Arc<AppState>,
    pub router: Router,
}

impl TestEnv {
    pub async fn new(gw: Arc<dyn Gateway>, extra_env: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), "<!doctype html><html><body>OK</body></html>").unwrap();

        let env_text = format!(
            "APP_ENV=test\n\
             LLM_BASE_URL=http://127.0.0.1:9/v1\n\
             LLM_API_KEY=sk-test-1234567890abcdef\n\
             LLM_MODEL=scripted\n\
             HTTP_ALLOW_PRIVATE_NETWORK=true\n\
             HTTP_RESPECT_ROBOTS=false\n\
             MAX_AGENT_STEPS=10\n\
             MAX_AGENT_WORKERS=4\n\
             MAX_REPEAT_ACTIONS=2\n\
             MAX_NO_PROGRESS_STEPS=3\n\
             MAX_SUPERVISOR_INTERVENTIONS=2\n\
             TASK_LEASE_SECONDS=15\n\
             TASK_HEARTBEAT_SECONDS=2\n\
             {extra_env}"
        );
        let cfg = Arc::new(Config::from_env_text(&env_text, dir.path().to_path_buf()).unwrap());
        let db = Db::open(&cfg.database_path, 4).await.unwrap();
        let rt = Runtime::new(Arc::clone(&cfg), db.clone(), gw);
        let mock_mail = MockMail::new(false);
        let mail = Arc::new(MailService::with_transport(mock_mail.clone()));
        let state = AppState::new(Arc::clone(&rt), Arc::clone(&mail));
        let router = radar_web::router(Arc::clone(&state));
        Self { dir, cfg, db, rt, mail, mock_mail, state, router }
    }
}
