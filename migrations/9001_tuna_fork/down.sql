DROP TABLE orx_run_metrics_v1;
DROP TABLE chat_session_accounts;
DROP TABLE harness_account_quota;
DROP TABLE harness_account_limits;
DROP TABLE harness_account_usage;
DROP TABLE chat_permission_grants;
ALTER TABLE ui_state DROP COLUMN delegate_full_access;
ALTER TABLE ui_state DROP COLUMN harness_failover_json;
