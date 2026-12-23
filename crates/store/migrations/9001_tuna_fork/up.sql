ALTER TABLE ui_state ADD COLUMN harness_failover_json TEXT;
ALTER TABLE ui_state ADD COLUMN delegate_full_access BOOLEAN NOT NULL DEFAULT 1;

CREATE TABLE chat_permission_grants (
    session_id    TEXT NOT NULL,
    tool_name     TEXT NOT NULL,
    call_key      TEXT NOT NULL,
    created_at_ms BIGINT NOT NULL
);

CREATE TABLE orx_run_metrics_v1 (
    run_id  TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    payload TEXT NOT NULL
);
