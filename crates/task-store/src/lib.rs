//! Transaction boundaries for worker queues. Each adapter is bound to one
//! authenticated worker. Task IDs and monotonically increasing generations
//! travel together across heartbeats, checkpoints and effect receipts.
use anyhow::Result;

pub trait LeaseStore {
    type Task;
    fn claim(&mut self) -> Result<Option<Self::Task>>;
    fn renew(&mut self, task: &str, generation: i64) -> Result<bool>;
    /// Persist the checkpoint and release the execution lease atomically.
    fn checkpoint(&mut self, task: &str, generation: i64, checkpoint: &str) -> Result<()>;
}

pub trait ReceiptStore {
    /// Issued only after acquiring the effect by fingerprint and recording
    /// the start of its attempt. The adapter must revalidate ownership.
    type Attempt;
    fn receipt(
        &mut self,
        attempt: &Self::Attempt,
        source: &str,
        projection: Option<&serde_json::Value>,
    ) -> Result<()>;
}

#[cfg(feature = "postgres")]
pub mod postgres;
