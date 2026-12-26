//! Only trusted service configuration can pin a memory model. A queued row
//! cannot provide a filesystem location or override the active model.
use super::*;
use claw_core::retrieval_embedding::{LocalModel, SEMANTIC_MODEL_ID};
use std::{path::Path, sync::Mutex};

pub(crate) fn requested(cfg: &MemoryConfig) -> bool {
    cfg.embedding_provider_kind
        .trim()
        .eq_ignore_ascii_case("local")
        && cfg.embedding_model.trim() == SEMANTIC_MODEL_ID
}
pub(crate) fn model(cfg: &MemoryConfig) -> anyhow::Result<LocalModel> {
    anyhow::ensure!(
        requested(cfg)
            && cfg.embedding_credential_ref.trim().is_empty()
            && cfg.embedding_normalization.trim() == "unit_length",
        "memory_embedding_local_config_invalid"
    );
    let directory = Path::new(cfg.embedding_endpoint_ref.trim());
    anyhow::ensure!(
        directory.is_absolute(),
        "memory_embedding_model_directory_invalid"
    );
    let digest = cfg.embedding_version.trim();
    // At most one immutable index. No database, I/O or tokenization under the lock.
    static LAST: Mutex<Option<(std::path::PathBuf, LocalModel)>> = Mutex::new(None);
    let cached = LAST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(p, m)| p == directory && m.profile().version == digest)
        .map(|(_, m)| m.clone());
    let model = if let Some(model) = cached {
        model
    } else {
        let fresh = LocalModel::pinned(directory, digest)?;
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((directory.to_owned(), fresh.clone()));
        fresh
    };
    anyhow::ensure!(
        model.profile().dimensions == cfg.embedding_dims,
        "memory_embedding_dims_mismatch"
    );
    Ok(model)
}

pub(super) struct Provider(pub(super) LocalModel);

impl MemoryEmbeddingProvider for Provider {
    fn spec(&self) -> MemoryEmbeddingSpec {
        let p = self.0.profile();
        MemoryEmbeddingSpec {
            model_id: p.model_id,
            dims: p.dimensions,
            version: p.version,
            normalization: p.normalization,
            provider_kind: "local".into(),
        }
    }
    fn embed_batch<'a>(
        &'a self,
        items: &'a [EmbeddingRequestItem],
    ) -> Pin<
        Box<
            dyn Future<Output = Result<Vec<EmbeddingResponseItem>, EmbeddingProviderError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let mut results = Vec::with_capacity(items.len());
            for item in items {
                let output = self
                    .0
                    .encode(&item.text, item.purpose, &item.principal_id)
                    .map_err(|e| provider_error(e.error_code, e.retryable, None, None))?;
                results.push(EmbeddingResponseItem {
                    request_item_id: item.request_item_id.clone(),
                    vector: output.vector,
                });
                tokio::task::yield_now().await;
            }
            Ok(results)
        })
    }
}
