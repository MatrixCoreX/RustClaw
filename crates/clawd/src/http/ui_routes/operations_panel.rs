use super::{ApiResponse, AppState, HeaderMap, Json, State, StatusCode};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub(super) async fn report(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err(response) = super::require_ui_admin(&state, &headers) {
        return response;
    }
    let job = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let tasks = {
            let db = state.core.db.get()?;
            daily(&db)?
        };
        Ok(
            json!({"tasks":tasks,"retrieval":crate::memory::retrieval::metrics::snapshot(),
            "storage":crate::runtime::storage_pressure::trend::snapshot(),
            "work_poll":work_history(&super::nni_log_path(&state)).ok()}),
        )
    })
    .await;
    match job {
        Ok(Ok(data)) => crate::api_ok(data),
        _ => crate::api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "operations_report_unavailable",
        ),
    }
}

// The dashboard receives aggregates only. Limit the primary scan before
// joining the ledger and cap journal parsing for unusually large results.
fn daily(db: &Connection) -> rusqlite::Result<Value> {
    let mut statement=db.prepare(
        "WITH recent AS MATERIALIZED (
           SELECT task_id, CAST(created_at AS INTEGER) AS created
           FROM tasks WHERE CAST(created_at AS INTEGER)>=CAST(strftime('%s','now','localtime','start of day','utc') AS INTEGER)
           AND CAST(created_at AS INTEGER)<=CAST(strftime('%s','now') AS INTEGER)
           ORDER BY CAST(created_at AS INTEGER) DESC,task_id DESC LIMIT 501
         ), sample AS MATERIALIZED (SELECT * FROM recent ORDER BY created DESC,task_id DESC LIMIT 500),
         ledger AS (
           SELECT l.task_id,COUNT(*) calls,
           SUM(CASE WHEN json_valid(l.record_json) THEN CAST(json_extract(l.record_json,'$.usage.prompt_tokens') AS INTEGER) END) input,
           SUM(CASE WHEN json_valid(l.record_json) THEN CAST(json_extract(l.record_json,'$.usage.completion_tokens') AS INTEGER) END) output,
           SUM(CASE WHEN json_valid(l.record_json) THEN json_type(l.record_json,'$.usage.prompt_tokens') IN ('integer','real') END) measured,
           SUM(l.prompt_label='plan_repair') repairs
           FROM sample s CROSS JOIN llm_cost_ledger l ON l.task_id=s.task_id GROUP BY l.task_id
         )
         SELECT t.status,MAX(0,CAST(t.updated_at AS INTEGER)-s.created),
           COALESCE(l.calls,0),COALESCE(l.input,0),COALESCE(l.output,0),COALESCE(l.measured,0),COALESCE(l.repairs,0),
           EXISTS(SELECT 1 FROM child_task_graph_nodes c WHERE c.parent_task_id=s.task_id),
           CASE WHEN length(CAST(t.result_json AS BLOB))<=262144 THEN
             CASE WHEN json_valid(t.result_json) THEN
             CASE WHEN json_type(t.result_json,'$.task_journal.trace.step_results')='array' THEN
               EXISTS(SELECT 1 FROM json_each(t.result_json,'$.task_journal.trace.step_results') e
                 WHERE CASE WHEN e.type='object' THEN json_extract(e.value,'$.requested_action_type') IN ('call_tool','call_capability','call_skill') END)
             END END END, (SELECT count(*) FROM recent)>500
         FROM sample s CROSS JOIN tasks t ON t.task_id=s.task_id LEFT JOIN ledger l ON l.task_id=s.task_id")?;
    let mut rows = statement.query([])?;
    let mut times = Vec::<i64>::new();
    let (mut total, mut succeeded, mut failed, mut canceled, mut children, mut tools, mut journals) =
        (0, 0, 0, 0, 0, 0, 0);
    let mut sums = [0i64; 5];
    let mut limited = false;
    while let Some(row) = rows.next()? {
        total += 1;
        match row.get::<_, String>(0)?.as_str() {
            "succeeded" => succeeded += 1,
            "failed" => failed += 1,
            "canceled" => canceled += 1,
            _ => {}
        }
        if matches!(
            row.get_ref(0)?.as_str().ok(),
            Some("succeeded" | "failed" | "canceled")
        ) {
            if let Some(seconds) = row.get::<_, Option<i64>>(1)? {
                times.push(seconds);
            }
        }
        for (i, n) in sums.iter_mut().enumerate() {
            *n = n.saturating_add(row.get(i + 2)?);
        }
        children += i32::from(row.get::<_, bool>(7)?);
        if let Some(called) = row.get::<_, Option<bool>>(8)? {
            journals += 1;
            tools += i32::from(called);
        }
        limited = row.get(9)?;
    }
    times.sort_unstable();
    let percentile = |p: usize| {
        times
            .get((times.len() * p).div_ceil(100).saturating_sub(1))
            .copied()
    };
    Ok(
        json!({"total":total,"limited":limited,"succeeded":succeeded,"failed":failed,"canceled":canceled,
        "median_seconds":percentile(50),"p95_seconds":percentile(95),"calls":sums[0],"input":sums[1],
        "output":sums[2],"measured":sums[3],"repairs":sums[4],"parents":children,"tools":tools,"journals":journals}),
    )
}

fn work_history(path: &Path) -> std::io::Result<Value> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(524288)))?;
    let mut bytes = Vec::new();
    file.take(524288).read_to_end(&mut bytes)?;
    Ok(transitions(&bytes))
}

fn transitions(bytes: &[u8]) -> Value {
    let mut events = Vec::new();
    let (mut network, mut exchange, mut recovered) = (0, 0, 0);
    for line in bytes.rsplit(|c| *c == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(ts) = v["ts"].as_u64() else { continue };
        let kind = match v["event_kind"].as_str() {
            Some("distributed_work_transport_error") if v["payload"]["network"] == true => {
                network += 1;
                "network"
            }
            Some("distributed_work_transport_error") => {
                exchange += 1;
                "exchange"
            }
            Some("distributed_work_transport_recovered") => {
                recovered += 1;
                "recovered"
            }
            _ => continue,
        };
        if events.len() < 5 {
            events.push(
                json!({"kind":kind,"ts":ts,"duration":v["payload"]["elapsed_seconds"].as_u64()}),
            );
        }
    }
    json!({"network":network,"exchange":exchange,"recovered":recovered,"events":events})
}
#[cfg(test)]
#[path = "operations_panel_tests.rs"]
mod tests;
