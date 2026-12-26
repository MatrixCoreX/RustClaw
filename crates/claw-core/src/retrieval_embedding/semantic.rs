//! Bounded term-context embeddings. Each context is an aligned set of texts.
//! A token contributes positive pointwise mutual information to its contexts.
//! The model is immutable for a request. Neither queries nor indexed documents
//! are training data. The only input is the operator's pinned offline corpus.
use super::*;
use std::{collections::HashMap, fs, io::Read, path::Path, sync::Arc};

pub const SEMANTIC_MODEL_ID: &str = "local-context-v1";
const MAX_BYTES: usize = 512 * 1024;
const MAX_TERMS: usize = 65_536;
const INVALID: EmbeddingBrokerError = EmbeddingBrokerError::new("embedding_local_model_invalid");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Corpus {
    schema_version: u32,
    contexts: Vec<Vec<String>>,
}
#[derive(Debug)]
struct Index {
    profile: EmbeddingProfile,
    postings: HashMap<String, Vec<u16>>,
}
#[derive(Clone, Debug, Default)]
pub struct LocalModel(Option<Arc<Index>>);

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, EmbeddingBrokerError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| INVALID)?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(INVALID);
    }
    let file = fs::File::open(path).map_err(|_| INVALID)?;
    if !file.metadata().map_err(|_| INVALID)?.is_file() {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() > limit {
        return Err(INVALID);
    }
    Ok(bytes)
}

impl LocalModel {
    pub fn selected(directory: &Path) -> Result<Self, EmbeddingBrokerError> {
        let pin = directory.join("semantic.sha256");
        if matches!(fs::symlink_metadata(&pin),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            return Ok(Self::default());
        }
        let key = String::from_utf8(read_bounded(&pin, 66)?).map_err(|_| INVALID)?;
        Self::pinned(directory, key.trim())
    }

    pub fn pinned(directory: &Path, key: &str) -> Result<Self, EmbeddingBrokerError> {
        if key.len() != 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(INVALID);
        }
        let bytes = read_bounded(&directory.join(format!("semantic-{key}.json")), MAX_BYTES)?;
        if format!("{:x}", Sha256::digest(&bytes)) != key {
            return Err(INVALID);
        }
        let data: Corpus = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let dimensions = data.contexts.len();
        if data.schema_version != 1 || !(2..=384).contains(&dimensions) {
            return Err(INVALID);
        }
        let mut postings: HashMap<String, Vec<u16>> = HashMap::new();
        let mut count = 0;
        for (idx, group) in data.contexts.into_iter().enumerate() {
            if !(2..=32).contains(&group.len()) {
                return Err(INVALID);
            }
            for text in group {
                if text.len() > 8192 || text.contains('\0') {
                    return Err(INVALID);
                }
                let projection = project_retrieval_tokens(&text, DEFAULT_RETRIEVAL_TOKEN_BUDGET);
                count += projection.tokens.len();
                if projection.metadata.truncated
                    || count > MAX_TERMS
                    || projection.tokens.is_empty()
                {
                    return Err(INVALID);
                }
                for token in projection.tokens {
                    let list = postings.entry(token).or_default();
                    if list.last() != Some(&(idx as u16)) {
                        list.push(idx as u16);
                    }
                }
            }
        }
        postings.retain(|_, v| v.len() < dimensions);
        if postings.is_empty() {
            return Err(INVALID);
        }
        let profile = EmbeddingProfile {
            profile_id: format!("retrieval/{SEMANTIC_MODEL_ID}/{key}"),
            provider_kind: "local_semantic".into(),
            model_id: SEMANTIC_MODEL_ID.into(),
            dimensions,
            normalization: LOCAL_HASH_NORMALIZATION.into(),
            version: key.into(),
            cross_language_semantic: true,
        };
        Ok(Self(Some(Arc::new(Index { profile, postings }))))
    }
    pub fn profile(&self) -> EmbeddingProfile {
        self.0
            .as_ref()
            .map(|m| m.profile.clone())
            .unwrap_or_else(local_hash_profile)
    }
    pub fn encode(
        &self,
        text: &str,
        purpose: EmbeddingPurpose,
        principal_id: &str,
    ) -> Result<EmbeddingOutput, EmbeddingBrokerError> {
        self.embed(EmbeddingRequest {
            text,
            purpose,
            principal_id,
            outbound_policy: EmbeddingOutboundPolicy::LocalOnly,
        })
    }
}
impl EmbeddingBroker for LocalModel {
    fn profile(&self) -> EmbeddingProfile {
        self.profile()
    }
    fn embed(
        &self,
        request: EmbeddingRequest<'_>,
    ) -> Result<EmbeddingOutput, EmbeddingBrokerError> {
        let Some(model) = self.0.as_ref() else {
            return LocalHashEmbeddingBroker.embed(request);
        };
        validate_local_request(&request)?;
        let mut vector = vec![0.0; model.profile.dimensions];
        for token in tokenize_retrieval_text(request.text) {
            if let Some(indices) = model.postings.get(&token) {
                let weight = (model.profile.dimensions as f32 / indices.len() as f32).ln();
                for &idx in indices {
                    vector[idx as usize] += weight;
                }
            }
        }
        normalize_unit_length(&mut vector);
        Ok(EmbeddingOutput {
            profile: self.profile(),
            vector,
            content_digest: format!("sha256:{:x}", Sha256::digest(request.text.as_bytes())),
        })
    }
}

#[cfg(test)]
#[path = "semantic_tests.rs"]
mod tests;
