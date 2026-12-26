CREATE TABLE IF NOT EXISTS saved_workflows (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    revision INTEGER NOT NULL,
    definition_json TEXT NOT NULL,
    next_run_at INTEGER,
    schedule_actor_digest TEXT,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS saved_workflows_owner ON saved_workflows(owner, updated_at DESC);
CREATE INDEX IF NOT EXISTS saved_workflows_due ON saved_workflows(next_run_at) WHERE next_run_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS saved_workflow_runs (
    id TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES saved_workflows(id),
    owner TEXT NOT NULL,
    request_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    definition_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('running','failed','succeeded')),
    step_index INTEGER NOT NULL,
    active_task_id TEXT,
    error_code TEXT,
    retry_safe INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (workflow_id, request_id)
);
CREATE INDEX IF NOT EXISTS saved_workflow_runs_history ON saved_workflow_runs(workflow_id, created_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS saved_workflow_runs_single_active
    ON saved_workflow_runs(workflow_id) WHERE status='running';
CREATE INDEX IF NOT EXISTS saved_workflow_runs_active
    ON saved_workflow_runs(updated_at) WHERE status='running';

CREATE TABLE IF NOT EXISTS saved_workflow_attempts (
    run_id TEXT NOT NULL REFERENCES saved_workflow_runs(id),
    step_index INTEGER NOT NULL,
    task_id TEXT NOT NULL UNIQUE,
    retry_request_id TEXT,
    PRIMARY KEY(run_id, task_id),
    UNIQUE(run_id, retry_request_id)
);
CREATE INDEX IF NOT EXISTS saved_workflow_attempts_step ON saved_workflow_attempts(run_id,step_index);

-- v2 only. Node changes and the normal task/attempt inserts commit together.
CREATE TABLE IF NOT EXISTS saved_workflow_nodes (
    run_id TEXT NOT NULL REFERENCES saved_workflow_runs(id) ON DELETE CASCADE,
    step_index INTEGER NOT NULL,
    task_id TEXT UNIQUE,
    retry_safe INTEGER NOT NULL,
    PRIMARY KEY(run_id,step_index)
);
