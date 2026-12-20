diesel::table! {
    ui_state (id) {
        id -> BigInt,
        harness_failover_json -> Nullable<Text>,
        delegate_full_access -> Bool,
    }
}

diesel::table! {
    chat_sessions (id) {
        id -> Text,
        harness -> Text,
        model -> Nullable<Text>,
        service_tier -> Nullable<Text>,
        permission_mode -> Nullable<Text>,
        plan_mode -> Bool,
        reasoning_level -> Nullable<Text>,
        updated_at -> BigInt,
    }
}

diesel::table! {
    turn_sessions (session_id) {
        session_id -> Text,
        native_session_id -> Nullable<Text>,
        native_fork_at -> Nullable<Text>,
        plan_reset_pending -> Bool,
        context_usage_json -> Nullable<Jsonb>,
        native_state -> Nullable<Jsonb>,
        updated_at -> BigInt,
    }
}

diesel::table! {
    chat_turns (id) {
        id -> Text,
        session_id -> Text,
        assistant_message_id -> Text,
        prepared_input -> Text,
    }
}

diesel::table! {
    chat_usage_samples (execution_id, sample_id) {
        execution_id -> Text,
        sample_id -> Text,
        usage_json -> Jsonb,
    }
}

diesel::table! {
    runs (id) {
        id -> Text,
        project_id -> Text,
    }
}
