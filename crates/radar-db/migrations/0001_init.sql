-- AI Egg Radar — initial schema.
-- Conventions: timestamps are UTC RFC 3339 text with millisecond precision;
-- booleans are INTEGER 0/1; JSON columns are TEXT; identifiers are TEXT.
-- Dynamic, protected data (recipients, settings) lives in its own tables and
-- is never joined into public queries. No secrets are stored here.

CREATE TABLE sources (
    id                    TEXT PRIMARY KEY,
    name                  TEXT NOT NULL,
    category              TEXT NOT NULL,
    region                TEXT,
    adapter               TEXT NOT NULL,
    target_url            TEXT,
    account_handle        TEXT,
    product               TEXT,
    official_domains      TEXT NOT NULL DEFAULT '[]',
    priority              TEXT NOT NULL DEFAULT 'P1',
    monitor_scope         TEXT,
    check_interval_hours  INTEGER NOT NULL DEFAULT 24,
    strategies            TEXT NOT NULL DEFAULT '[]',
    lifecycle             TEXT NOT NULL DEFAULT 'candidate',
    health                TEXT NOT NULL DEFAULT 'unknown',
    verification_status   TEXT NOT NULL DEFAULT 'unverified',
    verification_note     TEXT,
    enabled               INTEGER NOT NULL DEFAULT 0,
    user_modified         INTEGER NOT NULL DEFAULT 0,
    seed_version          INTEGER NOT NULL DEFAULT 0,
    config_version        INTEGER NOT NULL DEFAULT 1,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0,
    last_success_at       TEXT,
    last_failure_at       TEXT,
    last_error_category   TEXT,
    next_due_at           TEXT,
    origin                TEXT NOT NULL DEFAULT 'seed',
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL,
    retired_at            TEXT
);
CREATE INDEX sources_due ON sources(enabled, lifecycle, next_due_at);
CREATE INDEX sources_category ON sources(category, lifecycle);

CREATE TABLE source_versions (
    id               TEXT PRIMARY KEY,
    source_id        TEXT NOT NULL REFERENCES sources(id),
    version          INTEGER NOT NULL,
    config           TEXT NOT NULL,
    changed_by       TEXT NOT NULL,
    reason           TEXT,
    config_change_id TEXT,
    created_at       TEXT NOT NULL,
    UNIQUE (source_id, version)
);

CREATE TABLE products (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE,
    aliases          TEXT NOT NULL DEFAULT '[]',
    official_domains TEXT NOT NULL DEFAULT '[]',
    region           TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE runs (
    id               TEXT PRIMARY KEY,
    run_type         TEXT NOT NULL,
    report_date      TEXT NOT NULL,
    phase            TEXT NOT NULL,
    status           TEXT NOT NULL,
    started_at       TEXT NOT NULL,
    finished_at      TEXT,
    collect_deadline TEXT,
    base_total       INTEGER NOT NULL DEFAULT 0,
    counts           TEXT NOT NULL DEFAULT '{}',
    budget           TEXT NOT NULL DEFAULT '{}',
    config_snapshot  TEXT NOT NULL DEFAULT '{}',
    report_id        TEXT,
    is_partial       INTEGER,
    send_mail        INTEGER NOT NULL DEFAULT 0,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    cancel_reason    TEXT,
    error            TEXT,
    stages           TEXT NOT NULL DEFAULT '{}',
    created_at       TEXT NOT NULL
);
-- At most one active run at a time (daily collection, validation, manual).
CREATE UNIQUE INDEX runs_one_active ON runs(status) WHERE status = 'active';
CREATE INDEX runs_date ON runs(report_date, created_at);

CREATE TABLE tasks (
    id                     TEXT PRIMARY KEY,
    run_id                 TEXT NOT NULL REFERENCES runs(id),
    kind                   TEXT NOT NULL,
    status                 TEXT NOT NULL,
    root_task_id           TEXT NOT NULL,
    parent_task_id         TEXT,
    depth                  INTEGER NOT NULL DEFAULT 0,
    source_id              TEXT,
    source_config_version  INTEGER,
    clue_key               TEXT,
    offer_key              TEXT,
    target_key             TEXT NOT NULL DEFAULT '',
    label                  TEXT NOT NULL DEFAULT '',
    priority               INTEGER NOT NULL DEFAULT 100,
    pool                   TEXT NOT NULL DEFAULT 'base',
    lease_owner            TEXT,
    lease_generation       INTEGER NOT NULL DEFAULT 0,
    lease_expires_at       TEXT,
    heartbeat_at           TEXT,
    started_at             TEXT,
    ended_at               TEXT,
    deadline_at            TEXT,
    not_before             TEXT,
    counters               TEXT NOT NULL DEFAULT '{}',
    root_counters          TEXT NOT NULL DEFAULT '{}',
    blocked_fingerprints   TEXT NOT NULL DEFAULT '[]',
    result                 TEXT NOT NULL DEFAULT 'null',
    acceptance             TEXT NOT NULL DEFAULT 'null',
    terminal_reason        TEXT,
    created_at             TEXT NOT NULL,
    updated_at             TEXT NOT NULL
);
-- One live task per (run, kind, target): no duplicate base tasks, no duplicate
-- verification of the same offer, no duplicate exploration of the same clue.
CREATE UNIQUE INDEX tasks_live_target ON tasks(run_id, kind, target_key)
    WHERE status IN ('queued', 'running', 'waiting', 'recovering', 'reviewing', 'verifying');
CREATE INDEX tasks_queue ON tasks(run_id, status, priority, not_before);
CREATE INDEX tasks_source ON tasks(run_id, source_id);
CREATE INDEX tasks_root ON tasks(run_id, root_task_id);

CREATE TABLE tool_calls (
    id              TEXT PRIMARY KEY,
    run_id          TEXT NOT NULL,
    task_id         TEXT NOT NULL,
    generation      INTEGER NOT NULL,
    seq             INTEGER NOT NULL,
    tool            TEXT NOT NULL,
    args            TEXT NOT NULL,
    target          TEXT,
    fingerprint     TEXT NOT NULL,
    status          TEXT NOT NULL,
    error_category  TEXT,
    error_message   TEXT,
    result_summary  TEXT,
    bytes           INTEGER,
    duration_ms     INTEGER,
    progress        INTEGER NOT NULL DEFAULT 0,
    progress_note   TEXT,
    content_hash    TEXT,
    resource_class  TEXT NOT NULL DEFAULT 'none',
    created_at      TEXT NOT NULL
);
CREATE INDEX tool_calls_task ON tool_calls(task_id, seq);
CREATE INDEX tool_calls_run ON tool_calls(run_id, created_at);

CREATE TABLE llm_calls (
    id                TEXT PRIMARY KEY,
    run_id            TEXT,
    task_id           TEXT,
    attempt           INTEGER NOT NULL DEFAULT 1,
    purpose           TEXT NOT NULL,
    provider          TEXT NOT NULL,
    model             TEXT NOT NULL,
    request_id        TEXT,
    status            TEXT NOT NULL,
    prompt_tokens     INTEGER,
    completion_tokens INTEGER,
    total_tokens      INTEGER,
    reasoning_tokens  INTEGER,
    cached_tokens     INTEGER,
    usage_known       INTEGER NOT NULL DEFAULT 0,
    cost_usd          REAL,
    cost_is_estimate  INTEGER NOT NULL DEFAULT 1,
    cost_note         TEXT,
    duration_ms       INTEGER,
    error             TEXT,
    created_at        TEXT NOT NULL,
    finished_at       TEXT
);
CREATE INDEX llm_calls_task ON llm_calls(task_id, created_at);
CREATE INDEX llm_calls_run ON llm_calls(run_id, created_at);

CREATE TABLE evidence (
    id              TEXT PRIMARY KEY,
    run_id          TEXT,
    task_id         TEXT,
    source_id       TEXT,
    url             TEXT NOT NULL,
    final_url       TEXT,
    discovered_from TEXT,
    link_grounded   INTEGER NOT NULL DEFAULT 0,
    fetch_method    TEXT NOT NULL,
    fetched_at      TEXT NOT NULL,
    http_status     INTEGER,
    title           TEXT,
    author          TEXT,
    published_at    TEXT,
    language        TEXT,
    kind            TEXT NOT NULL,
    is_fulltext     INTEGER NOT NULL DEFAULT 0,
    restricted      INTEGER NOT NULL DEFAULT 0,
    restriction     TEXT,
    readable_items  INTEGER NOT NULL DEFAULT 0,
    content_hash    TEXT NOT NULL,
    excerpt         TEXT,
    content         BLOB,
    has_images      INTEGER NOT NULL DEFAULT 0,
    images          TEXT NOT NULL DEFAULT '[]',
    links           TEXT NOT NULL DEFAULT '[]',
    search_snippet  INTEGER NOT NULL DEFAULT 0,
    ai_inferred     INTEGER NOT NULL DEFAULT 0,
    body_dropped    INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);
CREATE INDEX evidence_task ON evidence(task_id);
CREATE INDEX evidence_run_source ON evidence(run_id, source_id);
CREATE INDEX evidence_hash ON evidence(content_hash);
CREATE INDEX evidence_run ON evidence(run_id);

CREATE TABLE clues (
    id                  TEXT PRIMARY KEY,
    clue_key            TEXT NOT NULL,
    run_id              TEXT NOT NULL,
    root_task_id        TEXT NOT NULL,
    product             TEXT NOT NULL,
    suspected_benefit   TEXT NOT NULL,
    origin_evidence_id  TEXT NOT NULL,
    trigger_excerpt     TEXT NOT NULL,
    proposed_next_step  TEXT,
    reason              TEXT,
    known_time          TEXT,
    known_region        TEXT,
    priority            INTEGER NOT NULL DEFAULT 100,
    status              TEXT NOT NULL,
    depth               INTEGER NOT NULL DEFAULT 0,
    task_id             TEXT NOT NULL,
    task_created        INTEGER NOT NULL DEFAULT 0,
    note                TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX clues_key_run ON clues(clue_key, run_id);
CREATE INDEX clues_status ON clues(status, priority);

CREATE TABLE offers (
    id                 TEXT PRIMARY KEY,
    offer_key          TEXT NOT NULL,
    identity_confidence TEXT NOT NULL DEFAULT 'high',
    version            INTEGER NOT NULL DEFAULT 1,
    status             TEXT NOT NULL DEFAULT 'candidate',
    product            TEXT NOT NULL,
    benefit_type       TEXT NOT NULL,
    category           TEXT,
    data               TEXT NOT NULL,
    grade              TEXT NOT NULL DEFAULT 'C',
    grade_reason       TEXT,
    verification_status TEXT NOT NULL DEFAULT 'unverified',
    activity_status    TEXT NOT NULL DEFAULT 'unknown',
    first_seen_run_id  TEXT NOT NULL,
    first_seen_at      TEXT NOT NULL,
    last_verified_at   TEXT,
    last_verified_run_id TEXT,
    published_at       TEXT,
    starts_at          TEXT,
    ends_at            TEXT,
    verify_task_id     TEXT,
    verify_count       INTEGER NOT NULL DEFAULT 0,
    is_new             INTEGER NOT NULL DEFAULT 1,
    is_changed         INTEGER NOT NULL DEFAULT 0,
    changed_fields     TEXT NOT NULL DEFAULT '[]',
    newly_confirmed    INTEGER NOT NULL DEFAULT 0,
    last_seen_run_id   TEXT,
    last_seen_at       TEXT,
    times_seen         INTEGER NOT NULL DEFAULT 1,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE UNIQUE INDEX offers_key ON offers(offer_key);
CREATE INDEX offers_status ON offers(status, activity_status, grade);
CREATE INDEX offers_product ON offers(product);
CREATE INDEX offers_seen ON offers(last_seen_run_id, is_new, is_changed);

CREATE TABLE offer_versions (
    id         TEXT PRIMARY KEY,
    offer_id   TEXT NOT NULL REFERENCES offers(id),
    version    INTEGER NOT NULL,
    changed_at TEXT NOT NULL,
    reason     TEXT,
    run_id     TEXT,
    task_id    TEXT,
    changes    TEXT NOT NULL,
    data       TEXT NOT NULL,
    UNIQUE (offer_id, version)
);

CREATE TABLE offer_evidence (
    offer_id        TEXT NOT NULL REFERENCES offers(id),
    evidence_id     TEXT NOT NULL REFERENCES evidence(id),
    role            TEXT NOT NULL DEFAULT 'source',
    is_official     INTEGER NOT NULL DEFAULT 0,
    official_basis  TEXT,
    independence_group TEXT,
    is_independent  INTEGER NOT NULL DEFAULT 0,
    consistency    TEXT NOT NULL DEFAULT 'unverified',
    participates   INTEGER NOT NULL DEFAULT 0,
    supports       TEXT NOT NULL DEFAULT '[]',
    conflicts      TEXT NOT NULL DEFAULT '[]',
    cites          TEXT NOT NULL DEFAULT '[]',
    field_claims   TEXT NOT NULL DEFAULT '[]',
    verified_at    TEXT,
    verified_by_task TEXT,
    note           TEXT,
    added_run_id   TEXT NOT NULL,
    added_at       TEXT NOT NULL,
    PRIMARY KEY (offer_id, evidence_id)
);

CREATE TABLE field_conflicts (
    id             TEXT PRIMARY KEY,
    offer_id       TEXT NOT NULL REFERENCES offers(id),
    field          TEXT NOT NULL,
    official_value TEXT,
    other_values   TEXT NOT NULL,
    resolution     TEXT NOT NULL,
    note           TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL,
    UNIQUE (offer_id, field)
);

CREATE TABLE reports (
    id              TEXT PRIMARY KEY,
    run_id          TEXT REFERENCES runs(id),
    report_date     TEXT NOT NULL,
    version         INTEGER NOT NULL,
    generated_at    TEXT NOT NULL,
    data_cutoff     TEXT NOT NULL,
    published_at    TEXT NOT NULL,
    is_partial      INTEGER NOT NULL DEFAULT 0,
    supersedes_id   TEXT,
    snapshot        TEXT NOT NULL,
    html            TEXT NOT NULL,
    text            TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    mail_status     TEXT NOT NULL DEFAULT 'none',
    mail_scheduled_at TEXT,
    mail_note       TEXT,
    UNIQUE (report_date, version)
);

CREATE TABLE report_offers (
    report_id     TEXT NOT NULL REFERENCES reports(id),
    offer_id      TEXT NOT NULL REFERENCES offers(id),
    offer_version INTEGER NOT NULL,
    section       TEXT NOT NULL,
    position      INTEGER NOT NULL,
    PRIMARY KEY (report_id, offer_id)
);

CREATE TABLE events (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    run_id          TEXT NOT NULL,
    sender_task_id  TEXT,
    target_task_id  TEXT,
    topic           TEXT,
    ref_type        TEXT,
    ref_id          TEXT,
    root_task_id    TEXT,
    idempotency_key TEXT NOT NULL,
    payload         TEXT NOT NULL,
    delivered       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);
CREATE UNIQUE INDEX events_idem ON events(idempotency_key);
CREATE INDEX events_inbox ON events(target_task_id, delivered);
CREATE INDEX events_ref ON events(ref_type, ref_id);

CREATE TABLE interventions (
    id         TEXT PRIMARY KEY,
    run_id     TEXT NOT NULL,
    task_id    TEXT NOT NULL,
    level      INTEGER NOT NULL,
    reason     TEXT NOT NULL,
    evidence   TEXT NOT NULL,
    counter    INTEGER NOT NULL,
    outcome    TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE recovery_attempts (
    id           TEXT PRIMARY KEY,
    run_id       TEXT NOT NULL,
    task_id      TEXT NOT NULL,
    source_id    TEXT,
    category     TEXT NOT NULL,
    url          TEXT,
    strategy     TEXT NOT NULL,
    tool         TEXT,
    target       TEXT,
    recovered    INTEGER NOT NULL DEFAULT 0,
    new_evidence INTEGER,
    note         TEXT,
    duration_ms  INTEGER,
    created_at   TEXT NOT NULL
);
CREATE INDEX recovery_task ON recovery_attempts(task_id, created_at);
CREATE INDEX recovery_run_source ON recovery_attempts(run_id, source_id);

CREATE TABLE strategy_memory (
    id            TEXT PRIMARY KEY,
    scope         TEXT NOT NULL,
    scope_id      TEXT,
    kind          TEXT NOT NULL,
    content       TEXT NOT NULL,
    state         TEXT NOT NULL DEFAULT 'verified_effective',
    evidence      TEXT,
    run_id        TEXT,
    success_count INTEGER NOT NULL DEFAULT 0,
    fail_count    INTEGER NOT NULL DEFAULT 0,
    expires_at    TEXT,
    rollback_of   TEXT,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);
CREATE INDEX strategy_scope ON strategy_memory(scope, scope_id, state);

CREATE TABLE config_changes (
    id             TEXT PRIMARY KEY,
    target_type    TEXT NOT NULL,
    target_id      TEXT NOT NULL,
    field          TEXT NOT NULL,
    old_value      TEXT,
    new_value      TEXT NOT NULL,
    reason         TEXT NOT NULL,
    status         TEXT NOT NULL,
    test_result    TEXT,
    evidence       TEXT,
    proposed_by    TEXT NOT NULL,
    run_id         TEXT,
    version        INTEGER,
    created_at     TEXT NOT NULL,
    applied_at     TEXT,
    rolled_back_at TEXT,
    decided_by     TEXT
);

CREATE TABLE recipients (
    id         TEXT PRIMARY KEY,
    email      TEXT NOT NULL UNIQUE,
    enabled    INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE deliveries (
    id               TEXT PRIMARY KEY,
    kind             TEXT NOT NULL DEFAULT 'report',
    report_id        TEXT REFERENCES reports(id),
    recipient_id     TEXT,
    recipient_email  TEXT NOT NULL,
    status           TEXT NOT NULL,
    skip_reason      TEXT,
    attempts         INTEGER NOT NULL DEFAULT 0,
    next_attempt_at  TEXT,
    last_error       TEXT,
    sent_at          TEXT NOT NULL DEFAULT '',
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    UNIQUE (kind, report_id, recipient_email)
);

CREATE TABLE admin_sessions (
    id           TEXT PRIMARY KEY,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    expires_at   TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    revoked      INTEGER NOT NULL DEFAULT 0,
    ip           TEXT,
    user_agent   TEXT
);

CREATE TABLE login_attempts (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    ip         TEXT NOT NULL,
    ok         INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX login_attempts_ip ON login_attempts(ip, created_at);

CREATE TABLE audit_log (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    actor      TEXT NOT NULL,
    action     TEXT NOT NULL,
    target     TEXT,
    detail     TEXT,
    ip         TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX audit_time ON audit_log(created_at);

CREATE TABLE adapter_health (
    name                TEXT PRIMARY KEY,
    state               TEXT NOT NULL,
    failures            INTEGER NOT NULL DEFAULT 0,
    successes           INTEGER NOT NULL DEFAULT 0,
    cooldown_until      TEXT,
    last_error_category TEXT,
    last_failure_at     TEXT,
    opened_at           TEXT,
    updated_at          TEXT NOT NULL
);

CREATE TABLE schedule_fires (
    job      TEXT NOT NULL,
    fire_key TEXT NOT NULL,
    run_id   TEXT,
    fired_at TEXT NOT NULL,
    PRIMARY KEY (job, fire_key)
);

CREATE TABLE daily_usage (
    day        TEXT NOT NULL,
    kind       TEXT NOT NULL,
    used       REAL NOT NULL DEFAULT 0,
  -- 'http_requests' | 'search_requests' | 'media_requests' | 'llm_tokens' | 'llm_cost_usd'
    updated_at TEXT NOT NULL,
    PRIMARY KEY (day, kind)
);
