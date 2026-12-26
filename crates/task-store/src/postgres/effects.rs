use super::*;

#[derive(Debug)]
pub struct Attempt {
    job: String,
    generation: i64,
    fingerprint: String,
    number: i64,
}

pub enum Start {
    Acquired(Attempt),
    Recorded(Value),
    Reconcile,
}

pub enum Resolution<'a> {
    StillUnknown,
    NotApplied,
    Applied {
        source: &'a str,
        projection: &'a Value,
    },
}

impl Store {
    pub fn begin(&mut self, claim: &Claim, fingerprint: &str) -> Result<Start> {
        ensure!(!fingerprint.trim().is_empty(), "missing_effect_fingerprint");
        let key = digest(fingerprint.as_bytes());
        let mut tx = self.fenced(&claim.id, claim.generation)?;
        let row=tx.query_opt("INSERT INTO agent_queue.effects(job,fingerprint,phase,generation)
                VALUES($1,$2,'started',$3) ON CONFLICT(job,fingerprint) DO UPDATE
                SET generation=excluded.generation,attempt=agent_queue.effects.attempt+1,phase='started'
                WHERE agent_queue.effects.phase='not_applied' RETURNING attempt",
                &[&claim.id,&key,&claim.generation])?;
        let result = match row {
            Some(r) => Start::Acquired(Attempt {
                job: claim.id.clone(),
                generation: claim.generation,
                fingerprint: key,
                number: r.get(0),
            }),
            None => {
                let record=tx.query_one("SELECT phase,projection::text FROM agent_queue.effects WHERE job=$1 AND fingerprint=$2",&[&claim.id,&key])?;
                if record.get::<_, &str>(0) == "recorded" {
                    Start::Recorded(serde_json::from_str(
                        record.get::<_, Option<&str>>(1).unwrap_or("null"),
                    )?)
                } else {
                    Start::Reconcile
                }
            }
        };
        commit_live(tx, &claim.id)?;
        Ok(result)
    }
    /// Only call with the authoritative lookup for this exact effect.
    /// A timeout, including a lost reply, is always StillUnknown.
    pub fn reconcile(
        &mut self,
        claim: &Claim,
        fingerprint: &str,
        outcome: Resolution<'_>,
    ) -> Result<()> {
        let key = digest(fingerprint.as_bytes());
        let mut tx = self.fenced(&claim.id, claim.generation)?;
        let (phase, hash, projection) = match outcome {
            Resolution::StillUnknown => return Ok(()),
            Resolution::Applied { source, projection } => (
                "recorded",
                Some(digest(source.as_bytes())),
                Some(projection.to_string()),
            ),
            Resolution::NotApplied => ("not_applied", None, None),
        };
        ensure!(
            tx.execute(
                "UPDATE agent_queue.effects SET phase=$3,receipt_hash=$4,projection=$5::text::jsonb
            WHERE job=$1 AND fingerprint=$2 AND phase='started'",
                &[&claim.id, &key, &phase, &hash, &projection]
            )? == 1,
            "no_unresolved_attempt"
        );
        commit_live(tx, &claim.id)
    }
}

fn commit_live(mut tx: Transaction<'_>, job: &str) -> Result<()> {
    ensure!(
        tx.query_opt(
            "SELECT 1 FROM agent_queue.jobs WHERE id=$1 AND expires_at>clock_timestamp()",
            &[&job]
        )?
        .is_some(),
        "worker_lease_lost"
    );
    tx.commit()?;
    Ok(())
}

impl ReceiptStore for Store {
    type Attempt = Attempt;
    fn receipt(
        &mut self,
        attempt: &Attempt,
        source: &str,
        projection: Option<&Value>,
    ) -> Result<()> {
        let mut tx = self.fenced(&attempt.job, attempt.generation)?;
        let encoded = projection.map(Value::to_string);
        ensure!(tx.execute("UPDATE agent_queue.effects SET phase='recorded', receipt_hash=$5,projection=$6::text::jsonb
           WHERE job=$1 AND fingerprint=$2 AND attempt=$3 AND generation=$4 AND phase='started'",
           &[&attempt.job,&attempt.fingerprint,&attempt.number,&attempt.generation,&digest(source.as_bytes()),&encoded])?==1,"receipt_rejected");
        commit_live(tx, &attempt.job)
    }
}
