CREATE SCHEMA IF NOT EXISTS agent_queue;
CREATE TABLE IF NOT EXISTS agent_queue.schema_version(
    singleton boolean PRIMARY KEY CHECK(singleton),
    version integer NOT NULL
);
INSERT INTO agent_queue.schema_version VALUES(true,1) ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS agent_queue.jobs(
    id text PRIMARY KEY,
    origin text NOT NULL CHECK(origin <> ''),
    portable boolean NOT NULL DEFAULT false,
    payload jsonb NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','running','waiting','complete')),
    generation bigint NOT NULL DEFAULT 0 CHECK(generation>=0),
    worker text,
    expires_at timestamptz,
    checkpoint jsonb,
    queued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='running')=(worker IS NOT NULL AND expires_at IS NOT NULL))
);
-- A v1 task defaults to host-only. Artifact locality is an additional
-- restriction, never a reason to make a nonportable job portable.
ALTER TABLE agent_queue.jobs ADD COLUMN IF NOT EXISTS required_artifact text;
CREATE INDEX IF NOT EXISTS ready_deadline ON agent_queue.jobs(state, expires_at, queued_at)
    WHERE state IN ('queued','running');
CREATE TABLE IF NOT EXISTS agent_queue.effects(
    job text NOT NULL REFERENCES agent_queue.jobs(id),
    fingerprint text NOT NULL,
    phase text NOT NULL CHECK(phase IN ('started','recorded','not_applied')),
    attempt bigint NOT NULL DEFAULT 1,
    generation bigint NOT NULL,
    receipt_hash text,
    projection jsonb,
    PRIMARY KEY(job,fingerprint)
);
UPDATE agent_queue.schema_version SET version=2 WHERE singleton AND version=1;
