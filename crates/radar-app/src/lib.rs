//! Application wiring: startup sequence, scheduler, mail worker, and CLI.

use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use argon2::{Argon2, PasswordHasher};
use async_trait::async_trait;
use clap::{Parser, Subcommand};
use radar_core::clock;
use radar_core::config::{CapabilityState, Config};
use radar_core::ids::new_id;
use radar_db::repo::{mail, ops, reports, runs, sources};
use radar_db::Db;
use radar_llm::metered::MeteredOutcome;
use radar_llm::{ChatRequest, LlmContext, LlmError, MeteredLlm, OpenAiCompatibleClient};
use radar_mail::MailService;
use radar_runtime::gateway::{Gateway, SharedGateway};
use radar_runtime::{run, validate, Runtime};
use radar_web::AppState;
use rand::Rng;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

struct UnconfiguredGateway;

#[async_trait]
impl Gateway for UnconfiguredGateway {
    fn model(&self) -> String {
        "unconfigured".into()
    }

    async fn chat(&self, _ctx: &LlmContext, _req: &ChatRequest, _cancel: &CancellationToken) -> Result<MeteredOutcome, LlmError> {
        Err(LlmError::Internal("LLM is not configured".into()))
    }
}

pub fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn init_logging(level: &str) {
    let spec = if level.contains("html5ever") {
        level.to_string()
    } else {
        format!("{level},html5ever=error")
    };
    let filter = EnvFilter::try_new(&spec).unwrap_or_else(|_| EnvFilter::new("info,html5ever=error"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_target(false).try_init();
}

pub async fn boot(cfg: Arc<Config>) -> Result<(Arc<Runtime>, Arc<MailService>, Arc<AppState>)> {
    if let Some(parent) = cfg.database_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::create_dir_all(&cfg.data_dir).await?;
    tokio::fs::create_dir_all(&cfg.log_dir).await?;

    let db = Db::open(&cfg.database_path, 8).await?;
    if sources::count(&db).await? == 0 {
        let stats = sources::import_seed(&db).await?;
        tracing::info!(inserted = stats.inserted, "imported embedded 300-source seed");
    }

    // Seed mail settings only once; never overwrite admin edits on restart.
    if ops::get_setting(&db, ops::setting_keys::MAIL_INITIALIZED).await?.is_none() {
        ops::set_setting_if_absent(
            &db,
            ops::setting_keys::EMAIL_ENABLED,
            if cfg.initial_email_enabled { "true" } else { "false" },
        )
        .await?;
        for addr in &cfg.initial_recipients {
            let _ = mail::recipient_insert(&db, &new_id("rcp"), addr, true).await;
        }
        if !cfg.initial_recipients.is_empty() {
            ops::set_setting_if_absent(&db, ops::setting_keys::MAIL_INITIALIZED, "1").await?;
        }
    }

    let gateway: SharedGateway = match &cfg.llm {
        Some(llm_cfg) => {
            let client = OpenAiCompatibleClient::from_config(llm_cfg);
            Arc::new(MeteredLlm::new(
                client,
                db.clone(),
                cfg.limits.max_llm_concurrency.max(1) as usize,
                cfg.daily.clone(),
                llm_cfg.prices,
                cfg.timezone,
                cfg.redactor.clone(),
            ))
        }
        None => Arc::new(UnconfiguredGateway),
    };

    let rt = Runtime::new(Arc::clone(&cfg), db.clone(), gateway);
    let settled = run::recover_interrupted(&rt).await?;
    if settled > 0 {
        tracing::warn!(settled, "settled interrupted run(s) from previous process");
    }

    let mail_svc = Arc::new(MailService::from_config(cfg.smtp.clone()));
    let uncertain = mail_svc.recover_sending(&db).await?;
    if uncertain > 0 {
        tracing::warn!(uncertain, "marked interrupted mail deliveries as uncertain");
    }

    let state = AppState::new(Arc::clone(&rt), Arc::clone(&mail_svc));
    Ok((rt, mail_svc, state))
}

pub async fn serve(cfg: Arc<Config>) -> Result<()> {
    let (rt, mail_svc, state) = boot(Arc::clone(&cfg)).await?;
    let shutdown = CancellationToken::new();

    // Background mail worker + report enqueue loop.
    let mail_rt = Arc::clone(&rt);
    let mail_bg = Arc::clone(&mail_svc);
    let mail_cancel = shutdown.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = mail_cancel.cancelled() => break,
                _ = ticker.tick() => {
                    if let Ok(Some(rep)) = reports::report_latest(&mail_rt.db).await {
                        if let Some(rid) = &rep.run_id {
                            if let Ok(Some(r)) = runs::run_get(&mail_rt.db, rid).await {
                                if r.send_mail && rep.mail_status == "none" {
                                    let _ = mail_bg.enqueue_report(&mail_rt.db, &rep).await;
                                }
                            }
                        }
                    }
                    let _ = mail_bg.process_due(&mail_rt.db).await;
                }
            }
        }
    });

    // Background scheduler loop.
    if cfg.scheduler.enabled {
        let sched_rt = Arc::clone(&rt);
        let sched_cancel = shutdown.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    _ = sched_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = clock::now().with_timezone(&sched_rt.cfg.timezone);
                        let fire_key = now.format("%Y-%m-%d-%H-%M").to_string();
                        if let Some(prev) = sched_rt.cfg.collection_schedule.after(&(now - chrono::Duration::seconds(60))).next() {
                            let llm_ok = sched_rt.cfg.capabilities.get("llm").is_some_and(|c| c.state == CapabilityState::Ok);
                            if prev <= now && llm_ok {
                                if ops::fire_claim(&sched_rt.db, "collection", &fire_key, None, &sched_rt.now_sql()).await.unwrap_or(false) {
                                    if let Ok(run_id) = run::start_run(&sched_rt, runs::run_type::DAILY, true).await {
                                        let _ = ops::fire_attach_run(&sched_rt.db, "collection", &fire_key, &run_id).await;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    let app = radar_web::router(state);
    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    tracing::info!(bind = %cfg.bind, env_path = %cfg.env_path.display(), "AI Egg Radar listening");

    let sig_cancel = shutdown.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down gracefully...");
            sig_cancel.cancel();
        })
        .await?;

    rt.shutdown().await;
    Ok(())
}

#[derive(Parser)]
#[command(name = "ai-egg-radar", version, about = "AI 鸡蛋雷达 — 多 Agent 福利采集与验证系统")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// 启动 Web 服务、调度器与邮件队列（默认）
    Serve,
    /// 执行一次采集并生成简报后退出
    Run {
        #[arg(long)]
        send_mail: bool,
    },
    /// 验证候选或指定来源
    Validate {
        #[arg(long)]
        ids: Vec<String>,
        #[arg(long)]
        enable_valid: bool,
    },
    /// 导入内置 300 个候选来源
    ImportSeed,
    /// 生成管理员口令 Argon2id 哈希
    HashPassword {
        #[arg(long)]
        password: Option<String>,
    },
    /// 生成随机 SESSION_SIGNING_KEY
    GenSessionKey,
    /// 校验可执行文件同目录的 .env 配置（脱敏输出）
    CheckConfig,
    /// 诊断数据库、浏览器与能力状态
    Doctor,
}

pub async fn run_cli() -> Result<()> {
    init_tls();
    let cli = Cli::parse();
    let cmd = cli.command.unwrap_or(Command::Serve);

    match cmd {
        Command::HashPassword { password } => {
            let pass = match password {
                Some(p) => p,
                None => {
                    eprintln!("请输入管理员口令并按 Ctrl+D / Ctrl+Z 结束：");
                    let mut buf = String::new();
                    io::stdin().read_to_string(&mut buf)?;
                    buf.trim().to_string()
                }
            };
            anyhow::ensure!(!pass.is_empty(), "口令不能为空");
            let hash = Argon2::default()
                .hash_password(pass.as_bytes())
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .to_string();
            println!("ADMIN_PASSWORD_HASH={hash}");
            return Ok(());
        }
        Command::GenSessionKey => {
            let mut bytes = [0u8; 32];
            rand::rng().fill_bytes(&mut bytes);
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            println!("SESSION_SIGNING_KEY={hex}");
            return Ok(());
        }
        _ => {}
    }

    let cfg = Arc::new(Config::load()?);
    init_logging(&cfg.log_level);

    match cmd {
        Command::Serve => serve(cfg).await,
        Command::Run { send_mail } => {
            let llm_ok = cfg.capabilities.get("llm").is_some_and(|c| c.state == CapabilityState::Ok);
            anyhow::ensure!(llm_ok, "LLM 未配置，无法执行采集");
            let (rt, mail_svc, _) = boot(Arc::clone(&cfg)).await?;
            let run_id = run::start_run(&rt, runs::run_type::MANUAL, send_mail).await?;
            println!("started run: {run_id}");
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Some(r) = runs::run_get(&rt.db, &run_id).await? {
                    if r.status != runs::run_status::ACTIVE {
                        println!("finished: status={} phase={} report_id={:?}", r.status, r.phase, r.report_id);
                        if send_mail {
                            if let Some(rep_id) = &r.report_id {
                                if let Some(rep) = reports::report_get(&rt.db, rep_id).await? {
                                    let _ = mail_svc.enqueue_report(&rt.db, &rep).await;
                                    let _ = mail_svc.process_due(&rt.db).await;
                                }
                            }
                        }
                        break;
                    }
                }
            }
            rt.shutdown().await;
            Ok(())
        }
        Command::Validate { ids, enable_valid } => {
            let (rt, _, _) = boot(Arc::clone(&cfg)).await?;
            let res = validate::validate_sources(&rt, &ids, enable_valid).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            rt.shutdown().await;
            Ok(())
        }
        Command::ImportSeed => {
            let db = Db::open(&cfg.database_path, 8).await?;
            let stats = sources::import_seed(&db).await?;
            println!("{}", serde_json::to_string_pretty(&stats)?);
            Ok(())
        }
        Command::CheckConfig => {
            println!("config file: {}", cfg.env_path.display());
            println!("bind: {}", cfg.bind);
            println!("database: {}", cfg.database_path.display());
            println!("web_dir: {}", cfg.web_dir.display());
            let caps = &cfg.capabilities;
            println!("{}", serde_json::to_string_pretty(&caps)?);
            Ok(())
        }
        Command::Doctor => {
            println!("config file: {}", cfg.env_path.display());
            let db = Db::open(&cfg.database_path, 8).await?;
            let src_n = sources::count(&db).await?;
            let caps = &cfg.capabilities;
            let ok = caps.get("llm").is_some_and(|c| c.state == CapabilityState::Ok);
            println!("db_ok: true (sources={src_n})");
            println!("llm_ok: {ok}");
            println!("capabilities: {}", serde_json::to_string_pretty(&caps)?);
            Ok(())
        }
        Command::HashPassword { .. } | Command::GenSessionKey => unreachable!(),
    }
}
