use super::super::{
    graph::{self, Join},
    resolve_step,
};
use super::*;

#[derive(PartialEq, Clone, Copy)]
enum Node {
    Pending,
    Succeeded,
    Skipped,
    Active,
    Failed(&'static str, bool),
}

fn nodes(tx: &Transaction<'_>, id: &str, owner: &str, def: &Definition) -> Result<Vec<Node>> {
    let mut nodes = vec![Node::Pending; def.steps.len()];
    let mut stmt = tx.prepare(
        "SELECT n.step_index,n.task_id,n.retry_safe,t.status,
        CASE WHEN t.status='canceled' THEN t.result_json END FROM saved_workflow_nodes n
        LEFT JOIN tasks t ON n.task_id=t.task_id AND t.principal_id=?2 WHERE n.run_id=?1",
    )?;
    let mut rows = stmt.query(params![id, owner])?;
    while let Some(row) = rows.next()? {
        let index = row.get::<_, usize>(0)?;
        let status = row.get::<_, Option<String>>(3)?;
        let node = match status.as_deref() {
            None if row.get::<_, Option<String>>(1)?.is_none() => Node::Skipped,
            None => Node::Failed("workflow_task_unavailable", false),
            Some("succeeded") => Node::Succeeded,
            Some("failed" | "timeout") => Node::Failed("workflow_step_failed", row.get(2)?),
            Some("canceled") => {
                let raw = row.get::<_, Option<String>>(4)?;
                let result = raw.as_deref().and_then(|v| serde_json::from_str(v).ok());
                if crate::task_lifecycle::cancellation_settlement_pending(
                    "canceled",
                    result.as_ref(),
                ) {
                    Node::Active
                } else {
                    Node::Failed("workflow_step_canceled", false)
                }
            }
            _ => Node::Active,
        };
        *nodes
            .get_mut(index)
            .ok_or_else(|| anyhow!("workflow_step_missing"))? = node;
    }
    Ok(nodes)
}

// The outer IMMEDIATE transaction owns the entire scheduling decision. Wait
// for this wave to settle before retrying or admitting another wave.
pub(super) fn advance_graph(
    state: &AppState,
    tx: &Transaction<'_>,
    id: &str,
    owner: &str,
    run: &Run,
) -> Result<()> {
    let statuses = nodes(tx, id, owner, &run.definition)?;
    if statuses.contains(&Node::Active) {
        return Ok(());
    }
    if let Some((idx, code, safe)) = statuses
        .iter()
        .enumerate()
        .filter_map(|(idx, n)| match n {
            Node::Failed(code, safe) => Some((idx, *code, *safe)),
            _ => None,
        })
        .min_by_key(|(_, _, safe)| *safe)
    {
        return set_failed(tx, id, idx, code, safe);
    }
    if !statuses.contains(&Node::Pending) {
        return finish(tx, id);
    }
    let actor = tx
        .query_row(
            "SELECT user_key FROM tasks WHERE task_id=?1 AND principal_id=?2",
            params![run.actor_task, owner],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let actor = match actor {
        Some(key) => crate::repo::auth::resolve_auth_identity_on_connection(tx, &key)?,
        None => None,
    };
    let Some(actor) = actor.filter(|a| a.principal_id == owner) else {
        let index = statuses
            .iter()
            .position(|n| *n == Node::Pending)
            .ok_or_else(|| anyhow!("workflow_step_missing"))?;
        return set_failed(tx, id, index, "workflow_actor_unavailable", true);
    };
    dispatch(state, tx, id, &run.definition, &actor, statuses, None)
}

pub(super) fn start_graph(
    state: &AppState,
    tx: &Transaction<'_>,
    id: &str,
    def: &Definition,
    actor: &AuthIdentity,
) -> Result<()> {
    dispatch(
        state,
        tx,
        id,
        def,
        actor,
        vec![Node::Pending; def.steps.len()],
        None,
    )
}

pub(super) fn retry_graph(
    state: &AppState,
    tx: &Transaction<'_>,
    id: &str,
    run: &Run,
    actor: &AuthIdentity,
    request: &str,
) -> Result<()> {
    let mut statuses = nodes(tx, id, &actor.principal_id, &run.definition)?;
    let mut previous = false;
    for node in &mut statuses {
        match node {
            Node::Failed(_, true) => {
                previous = true;
                *node = Node::Pending;
            }
            Node::Failed(_, false) | Node::Active => {
                return Err(anyhow!("workflow_retry_unavailable"))
            }
            _ => {}
        }
    }
    dispatch(
        state,
        tx,
        id,
        &run.definition,
        actor,
        statuses,
        Some((request, previous)),
    )
}

fn finish(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("UPDATE saved_workflow_runs SET status='succeeded',retry_safe=0,error_code=NULL,updated_at=?2 WHERE id=?1",
      params![id,crate::now_ts_u64()])?;
    Ok(())
}

fn dispatch(
    state: &AppState,
    tx: &Transaction<'_>,
    id: &str,
    def: &Definition,
    actor: &AuthIdentity,
    mut nodes: Vec<Node>,
    retry: Option<(&str, bool)>,
) -> Result<()> {
    validate_shape(def).map_err(contract_error)?;
    let mut scheduled = 0;
    let mut retry_request = retry.map(|r| r.0);
    for (index, deps) in graph::order(def).map_err(contract_error)? {
        if nodes[index] != Node::Pending
            || !deps
                .iter()
                .all(|&d| matches!(nodes[d], Node::Succeeded | Node::Skipped))
        {
            continue;
        }
        let step = &def.steps[index];
        let skipped = deps.iter().any(|&d| nodes[d] == Node::Skipped);
        let output = |name: &str| {
            let idx = deps
                .iter()
                .copied()
                .find(|&d| def.steps[d].id == name && nodes[d] == Node::Succeeded)
                .ok_or(WorkflowError("workflow_step_input_missing"))?;
            previous_output(tx, id, &actor.principal_id, idx)
                .map_err(|_| WorkflowError("workflow_step_input_unavailable"))
        };
        let result = (|| {
            if skipped && step.join != Some(Join::AllSettled) {
                return Ok(None);
            }
            if let Some(c) = &step.when {
                let data = output(&c.from_step)?;
                let value = data
                    .pointer(&c.pointer)
                    .ok_or(WorkflowError("workflow_step_input_missing"))?;
                if value != &c.equals {
                    return Ok(None);
                }
            }
            resolve_step(state, step, step_arguments(step, output)?).map(Some)
        })();
        let resolved = match result {
            Ok(None) => {
                tx.execute("INSERT INTO saved_workflow_nodes(run_id,step_index,task_id,retry_safe) VALUES(?1,?2,NULL,0)",params![id,index])?;
                nodes[index] = Node::Skipped;
                continue;
            }
            Ok(Some(resolved)) => resolved,
            Err(_) if scheduled > 0 => break,
            Err(e) => return set_failed(tx, id, index, e.0, true),
        };
        let parallel = resolved.parallel_safe;
        if scheduled > 0 && !parallel {
            break;
        }
        let safe = resolved.retry_safe;
        if retry.is_some_and(|r| r.1) && !safe {
            let prior:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM saved_workflow_nodes WHERE run_id=?1 AND step_index=?2 AND task_id IS NOT NULL)",
                params![id,index],|r|r.get(0))?;
            if prior {
                return Err(anyhow!("workflow_retry_unavailable"));
            }
        }
        if let Err(e) = require_slot(state, tx) {
            if scheduled > 0 && e.to_string() == "workflow_queue_full" {
                break;
            }
            return Err(e);
        }
        let task = queue_resolved_step(tx, id, index, actor, retry_request.take(), resolved)?;
        let changed=tx.execute("INSERT INTO saved_workflow_nodes VALUES(?1,?2,?3,?4)
          ON CONFLICT(run_id,step_index) DO UPDATE SET task_id=excluded.task_id,retry_safe=excluded.retry_safe
          WHERE ?5 AND saved_workflow_nodes.retry_safe=1",params![id,index,task,safe,retry.is_some()])?;
        anyhow::ensure!(changed == 1, "workflow_retry_unavailable");
        scheduled += 1;
        nodes[index] = Node::Active;
        if scheduled == graph::MAX_WIDTH || !parallel {
            break;
        }
    }
    if scheduled == 0 {
        anyhow::ensure!(!nodes.contains(&Node::Pending), "workflow_step_invalid");
        return finish(tx, id);
    }
    Ok(())
}
