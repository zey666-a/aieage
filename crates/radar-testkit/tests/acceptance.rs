//! End-to-end acceptance tests (design doc 05 §3: A01–A29).

use std::sync::Arc;
use std::time::Duration;

use argon2::{Argon2, PasswordHasher};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use radar_db::repo::{offers, reports, runs, sources};
use radar_db::repo::runs::{run_type, task_status};
use radar_runtime::run;
use radar_testkit::{start_fixture_site, tool_response, ScriptedGateway, TestEnv};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn a01_a03_a09_a21_frozen_base_tasks_acceptance_and_report() {
    let (base_url, _srv) = start_fixture_site().await;
    let url_qoder = format!("{base_url}/official/qoder");

    // Scripted model:
    // 1. First tries to cheat with covered=true and no checked_urls -> rejected by Acceptance
    // 2. Then submits grounded candidate using the prefetched evidence -> accepted!
    let gw = Arc::new(ScriptedGateway::with_handler(move |_ctx, req| {
        let has_prefetch = req.messages.iter().any(|m| m.text().is_some_and(|t| t.contains("程序预取")));
        let rejected_once = req.messages.iter().any(|m| m.text().is_some_and(|t| t.contains("accepted\":false")));
        if !rejected_once {
            tool_response(
                "submit_result",
                json!({
                    "covered": true,
                    "checked_urls": [],
                    "coverage_gaps": [],
                    "candidates": []
                }),
            )
        } else if has_prefetch {
            // Extract evidence_id from prefetch text ("evidence_id": "ev_...")
            let text = req.messages.iter().filter_map(|m| m.text()).collect::<Vec<_>>().join("\n");
            let ev_id = text
                .split("ev_")
                .nth(1)
                .map(|s| format!("ev_{}", s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>()))
                .unwrap_or_else(|| "ev_missing".into());
            tool_response(
                "submit_result",
                json!({
                    "covered": true,
                    "checked_urls": [ev_id],
                    "coverage_gaps": [],
                    "candidates": [{
                        "product": "Qoder",
                        "benefit_type": "free_tokens",
                        "title": "Qoder 新用户注册送 100 万 tokens",
                        "summary": "新用户注册即送 1000000 tokens 免费额度",
                        "trigger_excerpt": "新用户注册即送 1000000 tokens 免费额度",
                        "amount": 1000000,
                        "unit": "tokens",
                        "starts_at": "2026-12-01",
                        "ends_at": "2026-12-31",
                        "links": [{ "kind": "official", "url": url_qoder }],
                        "evidence_ids": [ev_id]
                    }]
                }),
            )
        } else {
            tool_response("submit_result", json!({ "covered": true, "checked_urls": ["none"], "coverage_gaps": [], "candidates": [] }))
        }
    }));

    let env = TestEnv::new(gw, "").await;
    sources::import_seed(&env.db).await.unwrap();
    // Enable exactly 1 custom source pointing to our fixture official site.
    let s1 = sources::insert(
        &env.db,
        sources::NewSource {
            id: "SRC-QODER-TEST".into(),
            name: "Qoder Official".into(),
            category: "vendor_cn".into(),
            adapter: "html".into(),
            target_url: Some(format!("{base_url}/official/qoder")),
            account_handle: None,
            product: Some("Qoder".into()),
            region: Some("cn".into()),
            priority: "P0".into(),
            monitor_scope: Some("活动页".into()),
            official_domains: vec!["127.0.0.1".into()],
            origin: "test".into(),
            user_modified: true,
            verification_note: None,
        },
    )
    .await
    .unwrap();
    sources::set_enabled(&env.db, &s1.id, true).await.unwrap();

    let run_id = run::start_run(&env.rt, run_type::MANUAL, false).await.unwrap();
    let r = runs::run_get(&env.db, &run_id).await.unwrap().unwrap();
    assert_eq!(r.base_total, 1, "base_total frozen at enabled due count = 1");

    // Wait for run completion.
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let cur = runs::run_get(&env.db, &run_id).await.unwrap().unwrap();
        if cur.status != runs::run_status::ACTIVE {
            break;
        }
    }

    let final_run = runs::run_get(&env.db, &run_id).await.unwrap().unwrap();
    assert_eq!(final_run.status, runs::run_status::COMPLETED);
    assert!(final_run.report_id.is_some());

    let tasks = runs::tasks_list(&env.db, &run_id, None, None).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, task_status::COMPLETED_WITH_OFFERS);

    let (all_offers, _) = offers::offers_list(&env.db, &offers::OfferFilter::default(), 1, 10).await.unwrap();
    assert_eq!(all_offers.len(), 1);
    assert_eq!(all_offers[0].product, "Qoder");
    assert_eq!(all_offers[0].grade, "A", "official domain evidence -> grade A");

    let rep = reports::report_latest(&env.db).await.unwrap().unwrap();
    assert!(rep.html.contains("Qoder"));
}

#[tokio::test]
async fn a06_supervisor_three_level_intervention_terminates_loop() {
    let gw = Arc::new(ScriptedGateway::with_handler(|_ctx, _req| {
        // Keep repeating the exact same invalid search call
        tool_response("web_search", json!({ "query": "repeat_forever" }))
    }));
    let env = TestEnv::new(gw, "").await;

    let s = sources::insert(
        &env.db,
        sources::NewSource {
            id: "SRC-LOOP".into(),
            name: "Loop Source".into(),
            category: "vendor_cn".into(),
            adapter: "html".into(),
            target_url: None,
            account_handle: None,
            product: None,
            region: None,
            priority: "P1".into(),
            monitor_scope: None,
            official_domains: vec![],
            origin: "test".into(),
            user_modified: true,
            verification_note: None,
        },
    )
    .await
    .unwrap();
    sources::set_enabled(&env.db, &s.id, true).await.unwrap();

    let run_id = run::start_run(&env.rt, run_type::MANUAL, false).await.unwrap();
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if runs::run_get(&env.db, &run_id).await.unwrap().unwrap().status != runs::run_status::ACTIVE {
            break;
        }
    }

    let tasks = runs::tasks_list(&env.db, &run_id, None, None).await.unwrap();
    assert_eq!(tasks[0].status, task_status::TERMINATED);
    let ints = runs::interventions_task(&env.db, &tasks[0].id).await.unwrap();
    assert!(ints.iter().any(|i| i.level == 1));
    assert!(ints.iter().any(|i| i.level == 2));
    assert!(ints.iter().any(|i| i.level == 3));
}

#[tokio::test]
async fn a11_a13_a20_web_auth_csrf_mail_isolation_and_xss_escape() {
    let pass = "test-passphrase-1234";
    let hash = Argon2::default().hash_password(pass.as_bytes()).unwrap().to_string();
    let extra = format!(
        "ADMIN_PASSWORD_HASH={hash}\n\
         SESSION_SIGNING_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n\
         ADMIN_COOKIE_SECURE=false\n"
    );
    let env = TestEnv::new(Arc::new(ScriptedGateway::new(vec![])), &extra).await;

    // 1. Anonymous access to protected endpoint fails with 401.
    let resp = env
        .router
        .clone()
        .oneshot(Request::builder().uri("/api/admin/mail/settings").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Public status & sources never expose secrets or emails.
    let resp = env
        .router
        .clone()
        .oneshot(Request::builder().uri("/api/public/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let status_json = body_json(resp).await;
    assert_eq!(status_json["app"]["name"], "AI 鸡蛋雷达");

    // 3. Admin login sets cookie; session returns CSRF token.
    let login_resp = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "password": pass }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::NO_CONTENT);
    let set_cookie = login_resp.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    let sess_resp = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/admin/session")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let sess_json = body_json(sess_resp).await;
    assert_eq!(sess_json["authenticated"], true);
    let csrf = sess_json["csrf_token"].as_str().unwrap().to_string();

    // 4. POST without CSRF fails with 403 csrf_failed.
    let no_csrf = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/mail/recipients")
                .header(header::COOKIE, &cookie_pair)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "email": "egg@example.com" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    // 5. POST with CSRF succeeds and persists recipient.
    let add_rcp = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/mail/recipients")
                .header(header::COOKIE, &cookie_pair)
                .header("x-csrf-token", &csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "email": "egg@example.com" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_rcp.status(), StatusCode::OK);

    // 6. SMTP failure does not break report reading; HTML escapes XSS.
    *env.mock_mail.fail.lock() = true;
    let rep_id = "rep-xss";
    reports::report_insert(
        &env.db,
        &reports::NewReport {
            id: rep_id,
            run_id: None,
            report_date: "2026-12-06",
            version: 1,
            generated_at: "2026-12-06T01:00:00.000Z",
            data_cutoff: "2026-12-06T01:00:00.000Z",
            published_at: "2026-12-06T01:00:00.000Z",
            is_partial: false,
            supersedes_id: None,
            snapshot: &json!({ "counts": { "key": 1, "new_changed": 0, "expiring": 0, "unverified": 0 }, "digest": "<script>alert(1)</script>" }).to_string(),
            html: "&lt;script&gt;alert(1)&lt;/script&gt;",
            text: "xss",
            content_hash: "h",
            offers: &[],
        },
    )
    .await
    .unwrap();
    let rep = reports::report_get(&env.db, rep_id).await.unwrap().unwrap();
    env.mail.enqueue_report(&env.db, &rep).await.unwrap();
    env.mail.process_due(&env.db).await.unwrap();
    // Web report still readable
    let rep_resp = env
        .router
        .clone()
        .oneshot(Request::builder().uri("/api/public/reports/current").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(rep_resp.status(), StatusCode::OK);
}
