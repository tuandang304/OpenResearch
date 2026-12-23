use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel::sql_types::{Bool, Text};
use system::error::Result;

const LEGACY_COPIES: &[(&str, &str)] = &[(
    "orx_run_metrics_v1",
    "INSERT INTO orx_run_metrics_v1 SELECT m.run_id, m.payload
         FROM legacy.orx_run_metrics_v1 m JOIN runs r ON r.id = m.run_id",
)];

#[derive(QueryableByName)]
struct Found {
    #[diesel(sql_type = Bool)]
    found: bool,
}

fn legacy_has(conn: &mut SqliteConnection, kind: &str, table: &str, column: &str) -> Result<bool> {
    let query = match kind {
        "table" => {
            "SELECT EXISTS (SELECT 1 FROM legacy.sqlite_master WHERE type = 'table' AND name = ?)
             AS found"
        }
        _ => {
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('ui_state', 'legacy') WHERE name = ?)
             AS found"
        }
    };
    let name = if kind == "table" { table } else { column };
    Ok(diesel::sql_query(query)
        .bind::<Text, _>(name)
        .get_result::<Found>(conn)?
        .found)
}

pub fn import_legacy(conn: &mut SqliteConnection) -> Result<()> {
    for (table, copy) in LEGACY_COPIES {
        if legacy_has(conn, "table", table, "")? {
            conn.batch_execute(copy)?;
        }
    }
    if legacy_has(conn, "column", "ui_state", "harness_failover_json")? {
        conn.batch_execute(
            "UPDATE ui_state SET harness_failover_json =
                 (SELECT harness_failover_json FROM legacy.ui_state WHERE id = 1)
             WHERE id = 1",
        )?;
    }
    if legacy_has(conn, "column", "ui_state", "delegate_full_access")? {
        conn.batch_execute(
            "UPDATE ui_state SET delegate_full_access =
                 COALESCE((SELECT delegate_full_access FROM legacy.ui_state WHERE id = 1), 1)
             WHERE id = 1",
        )?;
    }
    Ok(())
}
