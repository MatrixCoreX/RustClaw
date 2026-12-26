//! Optional PostgreSQL scheduler for workers using the same database.
//! Connection construction (including verified TLS) belongs to the host.
//! Credentials and local paths do not belong in portable job payloads.
use super::{LeaseStore, ReceiptStore};
use ::postgres::{Client, Transaction};
use anyhow::{ensure, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
mod effects;
pub use effects::{Attempt, Resolution, Start};

pub struct Store {
    db: Client,
    worker: String,
    host: String,
    ttl: i32,
    artifacts: Vec<String>,
}

#[derive(Debug)]
pub enum Placement<'a> {
    Host,
    /// Only for self-contained work without local files, processes or handles.
    Portable,
    Artifact(&'a str),
}
#[derive(Debug)]
pub struct Claim {
    pub id: String,
    pub generation: i64,
    pub payload: Value,
    pub checkpoint: Option<Value>,
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Store {
    pub fn migrate(db: &mut Client) -> Result<()> {
        let mut tx = db.transaction()?;
        tx.batch_execute("SELECT pg_advisory_xact_lock(hashtext('agent_queue.schema_version'))")?;
        tx.batch_execute(include_str!("postgres/schema.sql"))?;
        let version: i32 = tx
            .query_one(
                "SELECT version FROM agent_queue.schema_version WHERE singleton",
                &[],
            )?
            .get(0);
        ensure!(version == 2, "unsupported_task_schema");
        tx.commit()?;
        Ok(())
    }
    pub fn new(mut db: Client, worker: &str, host: &str, ttl_seconds: i32) -> Result<Self> {
        ensure!(
            !worker.trim().is_empty() && !host.trim().is_empty() && ttl_seconds > 0,
            "invalid_worker"
        );
        let version: i32 = db
            .query_one(
                "SELECT version FROM agent_queue.schema_version WHERE singleton",
                &[],
            )?
            .get(0);
        ensure!(version == 2, "unsupported_task_schema");
        Ok(Self {
            db,
            worker: format!("{}:{}:{}", host.len(), host, worker),
            host: host.into(),
            ttl: ttl_seconds,
            artifacts: Vec::new(),
        })
    }
    /// The caller retains the verified, immutable bytes for this claim window.
    pub fn verify_artifact(&mut self, expected: &str, bytes: &[u8]) -> Result<()> {
        ensure!(expected == digest(bytes), "artifact_mismatch");
        if !self.artifacts.iter().any(|v| v == expected) {
            self.artifacts.push(expected.into());
        }
        Ok(())
    }
    pub fn enqueue(&mut self, id: &str, placement: Placement<'_>, payload: &str) -> Result<()> {
        ensure!(!id.trim().is_empty(), "missing_task_id");
        let portable = !matches!(placement, Placement::Host);
        let required = match placement {
            Placement::Artifact(key) => {
                ensure!(
                    key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()),
                    "invalid_artifact_digest"
                );
                Some(key.to_ascii_lowercase())
            }
            _ => None,
        };
        let n = self.db.execute(
            "INSERT INTO agent_queue.jobs(id,origin,portable,payload,required_artifact)
           VALUES($1,$2,$3,$4::text::jsonb,$5) ON CONFLICT DO NOTHING",
            &[&id, &self.host, &portable, &payload, &required],
        )?;
        if n == 0 {
            ensure!(
                self.db
                    .query_opt(
                        "SELECT 1 FROM agent_queue.jobs WHERE id=$1 AND origin=$2 AND portable=$3
             AND payload=$4::text::jsonb AND required_artifact IS NOT DISTINCT FROM $5",
                        &[&id, &self.host, &portable, &payload, &required]
                    )?
                    .is_some(),
                "task_id_conflict"
            );
        }
        Ok(())
    }
    /// A scheduler may resume an explicitly waiting generation once.
    pub fn resume(&mut self, id: &str, generation: i64) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE agent_queue.jobs SET state='queued',queued_at=clock_timestamp()
          WHERE id=$1 AND generation=$2 AND state='waiting' AND origin=$3",
            &[&id, &generation, &self.host],
        )? == 1)
    }
    fn fenced(&mut self, id: &str, generation: i64) -> Result<Transaction<'_>> {
        let mut tx = self.db.transaction()?;
        ensure!(
            tx.query_opt(
                "SELECT id FROM agent_queue.jobs WHERE id=$1 AND generation=$2
             AND worker=$3 AND state='running' AND expires_at>clock_timestamp() FOR UPDATE",
                &[&id, &generation, &self.worker]
            )?
            .is_some(),
            "worker_lease_lost"
        );
        Ok(tx)
    }
    pub fn complete(&mut self, claim: &Claim) -> Result<()> {
        let mut tx = self.fenced(&claim.id, claim.generation)?;
        ensure!(
            tx.execute(
                "UPDATE agent_queue.jobs SET state='complete',worker=NULL,expires_at=NULL
            WHERE id=$1 AND expires_at>clock_timestamp()
            AND NOT EXISTS(SELECT 1 FROM agent_queue.effects WHERE job=$1 AND phase='started')",
                &[&claim.id]
            )? == 1,
            "unsettled_task"
        );
        tx.commit()?;
        Ok(())
    }
}

impl LeaseStore for Store {
    type Task = Claim;
    fn claim(&mut self) -> Result<Option<Claim>> {
        let mut tx = self.db.transaction()?;
        let row=tx.query_opt("WITH candidate AS (
            SELECT id FROM agent_queue.jobs WHERE (state='queued' OR
              (state='running' AND expires_at<=clock_timestamp()))
              AND (origin=$1 OR portable)
              AND (required_artifact IS NULL OR required_artifact=ANY($2::text[]))
            ORDER BY queued_at,id FOR UPDATE SKIP LOCKED LIMIT 1
          ) UPDATE agent_queue.jobs j SET worker=$3,generation=generation+1,state='running',
              expires_at=clock_timestamp()+make_interval(secs=>$4::int)
            FROM candidate WHERE j.id=candidate.id RETURNING j.id,j.generation,j.payload::text,j.checkpoint::text",
            &[&self.host,&self.artifacts,&self.worker,&self.ttl])?;
        let result = if let Some(r) = row {
            Some(Claim {
                id: r.get(0),
                generation: r.get(1),
                payload: serde_json::from_str(r.get(2))?,
                checkpoint: r
                    .get::<_, Option<&str>>(3)
                    .map(serde_json::from_str)
                    .transpose()?,
            })
        } else {
            None
        };
        tx.commit()?;
        Ok(result)
    }
    fn renew(&mut self, id: &str, generation: i64) -> Result<bool> {
        Ok(self.db.execute("UPDATE agent_queue.jobs SET expires_at=clock_timestamp()+make_interval(secs=>$4::int)
            WHERE id=$1 AND worker=$2 AND state='running' AND generation=$3 AND expires_at>clock_timestamp()",
            &[&id,&self.worker,&generation,&self.ttl])?==1)
    }
    fn checkpoint(&mut self, id: &str, generation: i64, checkpoint: &str) -> Result<()> {
        ensure!(self.db.execute("UPDATE agent_queue.jobs SET checkpoint=$4::text::jsonb, state='waiting', worker=NULL,expires_at=NULL
            WHERE id=$1 AND worker=$2 AND generation=$3 AND state='running' AND expires_at>clock_timestamp()",
            &[&id,&self.worker,&generation,&checkpoint])?==1,"worker_lease_lost");
        Ok(())
    }
}
