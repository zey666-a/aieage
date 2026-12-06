//! SMTP delivery (`lettre`), report e-mail rendering, and the idempotent
//! delivery queue (design doc 01 & 06 §1.2, §2.5).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use lettre::message::{header::ContentType, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use radar_core::clock;
use radar_core::config::{SmtpConfig, TlsMode};
use radar_db::models::ReportRow;
use radar_db::repo::mail::{self, delivery_status, NewDelivery};
use radar_db::repo::{ops, reports};
use radar_db::Db;

const MAX_ATTEMPTS: i64 = 3;

#[async_trait]
pub trait MailTransport: Send + Sync {
    async fn send(&self, to: &str, subject: &str, html: &str, text: &str) -> Result<()>;
}

pub struct LettreTransport {
    cfg: SmtpConfig,
}

impl LettreTransport {
    pub fn new(cfg: SmtpConfig) -> Self {
        Self { cfg }
    }
}

#[async_trait]
impl MailTransport for LettreTransport {
    async fn send(&self, to: &str, subject: &str, html: &str, text: &str) -> Result<()> {
        let from_addr: Mailbox = format!("{} <{}>", self.cfg.from_name, self.cfg.from_address)
            .parse()
            .map_err(|e| anyhow!("invalid from address: {e}"))?;
        let to_addr: Mailbox = to.parse().map_err(|e| anyhow!("invalid recipient address: {e}"))?;

        let email = Message::builder()
            .from(from_addr)
            .to(to_addr)
            .subject(subject)
            .multipart(
                MultiPart::alternative()
                    .singlepart(SinglePart::builder().header(ContentType::TEXT_PLAIN).body(text.to_string()))
                    .singlepart(SinglePart::builder().header(ContentType::TEXT_HTML).body(html.to_string())),
            )
            .map_err(|e| anyhow!("failed to build email: {e}"))?;

        let timeout = Duration::from_secs(self.cfg.timeout_seconds.max(5));
        let mut builder = match self.cfg.tls_mode {
            TlsMode::Tls => {
                let tls_params = TlsParameters::new(self.cfg.host.clone())?;
                AsyncSmtpTransport::<Tokio1Executor>::relay(&self.cfg.host)?
                    .port(self.cfg.port)
                    .tls(Tls::Wrapper(tls_params))
            }
            TlsMode::StartTls => {
                let tls_params = TlsParameters::new(self.cfg.host.clone())?;
                AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&self.cfg.host)?
                    .port(self.cfg.port)
                    .tls(Tls::Required(tls_params))
            }
            TlsMode::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&self.cfg.host).port(self.cfg.port),
        }
        .timeout(Some(timeout));

        if !self.cfg.username.is_empty() {
            let creds = Credentials::new(self.cfg.username.clone(), self.cfg.password.expose().to_string());
            builder = builder.credentials(creds);
        }

        let mailer = builder.build();
        mailer.send(email).await.map_err(|e| anyhow!("smtp send failed: {e}"))?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct MailService {
    transport: Option<Arc<dyn MailTransport>>,
}

impl MailService {
    pub fn from_config(smtp: Option<SmtpConfig>) -> Self {
        let transport = smtp.map(|c| Arc::new(LettreTransport::new(c)) as Arc<dyn MailTransport>);
        Self { transport }
    }

    pub fn with_transport(transport: Arc<dyn MailTransport>) -> Self {
        Self { transport: Some(transport) }
    }

    pub fn is_configured(&self) -> bool {
        self.transport.is_some()
    }

    /// Marks any rows stuck in `sending` from a previous crash as `uncertain`.
    pub async fn recover_sending(&self, db: &Db) -> Result<u64> {
        mail::deliveries_recover_sending(db).await
    }

    /// Enqueues report deliveries for all enabled recipients (idempotent).
    pub async fn enqueue_report(&self, db: &Db, report: &ReportRow) -> Result<usize> {
        let enabled_setting = ops::get_setting(db, ops::setting_keys::EMAIL_ENABLED).await.ok().flatten();
        let mail_enabled = enabled_setting.as_deref() != Some("false");
        let recipients = mail::recipients_list_enabled(db).await?;
        if recipients.is_empty() {
            return Ok(0);
        }

        let now_sql = clock::fmt_sql(&clock::now());
        let (status, skip_reason, next_attempt) = if !mail_enabled {
            (delivery_status::SKIPPED, Some("mail disabled in settings"), None)
        } else if self.transport.is_none() {
            (delivery_status::SKIPPED, Some("smtp not configured"), None)
        } else {
            (delivery_status::PENDING, None, Some(now_sql.as_str()))
        };

        let mut count = 0;
        let mut tx = db.write().await?;
        for r in &recipients {
            if mail::delivery_insert(
                &mut tx,
                &NewDelivery {
                    kind: "report",
                    report_id: Some(&report.id),
                    recipient_id: Some(&r.id),
                    recipient_email: &r.email,
                    status,
                    skip_reason,
                    next_attempt_at: next_attempt,
                },
            )
            .await?
            {
                count += 1;
            }
        }
        tx.commit().await?;
        Ok(count)
    }

    /// Processes due deliveries with finite retries and backoff.
    pub async fn process_due(&self, db: &Db) -> Result<usize> {
        let Some(transport) = &self.transport else {
            return Ok(0);
        };
        let now = clock::now();
        let now_sql = clock::fmt_sql(&now);
        let due = mail::deliveries_due(db, &now_sql, 20).await?;
        let mut processed = 0;

        for d in due {
            let attempts = d.attempts + 1;
            mail::delivery_update(db, &d.id, delivery_status::SENDING, attempts, None, None, None).await?;

            let (subject, html, text) = if let Some(rid) = &d.report_id {
                match reports::report_get(db, rid).await? {
                    Some(rep) => (
                        format!("AI 鸡蛋雷达简报 · {} (v{})", rep.report_date, rep.version),
                        rep.html,
                        rep.text,
                    ),
                    None => {
                        mail::delivery_update(db, &d.id, delivery_status::FAILED, attempts, None, Some("report not found"), None).await?;
                        continue;
                    }
                }
            } else {
                (
                    "AI 鸡蛋雷达 · 测试邮件".to_string(),
                    "<p>这是一封来自 AI 鸡蛋雷达的 SMTP 测试邮件。</p>".to_string(),
                    "这是一封来自 AI 鸡蛋雷达的 SMTP 测试邮件。".to_string(),
                )
            };

            match transport.send(&d.recipient_email, &subject, &html, &text).await {
                Ok(()) => {
                    let sent_at = clock::fmt_sql(&clock::now());
                    mail::delivery_update(db, &d.id, delivery_status::SENT, attempts, None, None, Some(&sent_at)).await?;
                }
                Err(e) => {
                    let msg = e.to_string();
                    let next = if attempts < MAX_ATTEMPTS {
                        Some(clock::fmt_sql(&(clock::now() + chrono::Duration::seconds(attempts * 30))))
                    } else {
                        None
                    };
                    mail::delivery_update(db, &d.id, delivery_status::FAILED, attempts, next.as_deref(), Some(&msg), None).await?;
                }
            }
            processed += 1;
        }
        Ok(processed)
    }

    pub async fn send_test(&self, to: &str) -> Result<()> {
        let transport = self.transport.as_ref().ok_or_else(|| anyhow!("SMTP is not configured"))?;
        transport
            .send(
                to,
                "AI 鸡蛋雷达 · 测试邮件",
                "<p>这是一封来自 AI 鸡蛋雷达的测试邮件，说明 SMTP 配置正常工作。</p>",
                "这是一封来自 AI 鸡蛋雷达的测试邮件，说明 SMTP 配置正常工作。",
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use radar_db::repo::reports::NewReport;

    struct MockTransport {
        fail: bool,
        sent: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl MailTransport for MockTransport {
        async fn send(&self, to: &str, _subject: &str, _html: &str, _text: &str) -> Result<()> {
            if self.fail {
                anyhow::bail!("mock smtp refused");
            }
            self.sent.lock().unwrap().push(to.to_string());
            Ok(())
        }
    }

    #[tokio::test]
    async fn enqueue_is_idempotent_and_retries_are_bounded() {
        let db = Db::open_memory().await.unwrap();
        mail::recipient_insert(&db, "rec-1", "a@example.com", true).await.unwrap();
        mail::recipient_insert(&db, "rec-2", "b@example.com", false).await.unwrap();

        reports::report_insert(
            &db,
            &NewReport {
                id: "rep-1",
                run_id: None,
                report_date: "2026-12-05",
                version: 1,
                generated_at: "2026-12-05T01:00:00.000Z",
                data_cutoff: "2026-12-05T01:00:00.000Z",
                published_at: "2026-12-05T01:00:00.000Z",
                is_partial: false,
                supersedes_id: None,
                snapshot: "{}",
                html: "<p>ok</p>",
                text: "ok",
                content_hash: "h1",
                offers: &[],
            },
        )
        .await
        .unwrap();
        let rep = reports::report_get(&db, "rep-1").await.unwrap().unwrap();

        let ok_t = Arc::new(MockTransport { fail: false, sent: Mutex::new(Vec::new()) });
        let svc = MailService::with_transport(ok_t.clone());
        assert_eq!(svc.enqueue_report(&db, &rep).await.unwrap(), 1);
        assert_eq!(svc.enqueue_report(&db, &rep).await.unwrap(), 0, "idempotent enqueue");
        assert_eq!(svc.process_due(&db).await.unwrap(), 1);
        assert_eq!(ok_t.sent.lock().unwrap().as_slice(), &["a@example.com"]);

        // Failure isolates to delivery row and stops after MAX_ATTEMPTS.
        let fail_t = Arc::new(MockTransport { fail: true, sent: Mutex::new(Vec::new()) });
        let fail_svc = MailService::with_transport(fail_t);
        mail::recipient_insert(&db, "rec-3", "c@example.com", true).await.unwrap();
        assert_eq!(fail_svc.enqueue_report(&db, &rep).await.unwrap(), 1);
        assert_eq!(fail_svc.process_due(&db).await.unwrap(), 1);
        let (rows, _) = mail::deliveries_for_report(&db, "rep-1", 1, 10).await.unwrap();
        let c_row = rows.into_iter().find(|r| r.recipient_email == "c@example.com").unwrap();
        assert_eq!(c_row.status, delivery_status::FAILED);
        assert_eq!(c_row.attempts, 1);
        assert!(c_row.next_attempt_at.is_some());
    }
}
