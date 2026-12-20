ALTER TABLE ui_state ADD COLUMN harness_failover_json TEXT;
ALTER TABLE ui_state ADD COLUMN delegate_full_access BOOLEAN NOT NULL DEFAULT 1;

CREATE TABLE chat_permission_grants (
    session_id    TEXT NOT NULL,
    tool_name     TEXT NOT NULL,
    call_key      TEXT NOT NULL,
    created_at_ms BIGINT NOT NULL
);

CREATE TABLE harness_account_usage (
    id      INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    harness TEXT NOT NULL,
    account TEXT NOT NULL,
    pool    TEXT NOT NULL,
    model   TEXT,
    at_ms   BIGINT NOT NULL,
    tokens  BIGINT NOT NULL DEFAULT 0,
    outcome TEXT NOT NULL
);
CREATE INDEX harness_account_usage_by_pool
    ON harness_account_usage (harness, account, pool, at_ms);

CREATE TABLE harness_account_limits (
    harness  TEXT NOT NULL,
    account  TEXT NOT NULL,
    pool     TEXT NOT NULL,
    until_ms BIGINT NOT NULL,
    reason   TEXT,
    PRIMARY KEY (harness, account, pool)
);

CREATE TABLE harness_account_quota (
    harness      TEXT NOT NULL,
    account      TEXT NOT NULL,
    pool         TEXT NOT NULL,
    window       TEXT NOT NULL,
    used_percent DOUBLE NOT NULL,
    resets_at_ms BIGINT,
    read_at_ms   BIGINT NOT NULL,
    PRIMARY KEY (harness, account, pool, window)
);

CREATE TABLE chat_session_accounts (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    harness    TEXT NOT NULL,
    account    TEXT NOT NULL
);

CREATE TABLE orx_run_metrics_v1 (
    run_id  TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    payload TEXT NOT NULL
);
