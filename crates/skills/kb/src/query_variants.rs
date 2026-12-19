//! Alternate formulations are proposed by the caller in the same search. They
//! add bounded lexical candidates, never vector lookups or a new permission scope.
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn parse(args: &Value, primary: &str) -> Result<Vec<String>> {
    let Some(raw) = args.get("query_variants") else {
        return Ok(Vec::new());
    };
    let values = raw
        .as_array()
        .filter(|v| v.len() <= 2)
        .ok_or_else(|| anyhow!("query_variants must be an array with at most two entries"))?;
    let mut variants: Vec<String> = Vec::new();
    for entry in values {
        let value = entry
            .as_str()
            .filter(|text| {
                !text.trim().is_empty()
                    && text.chars().count() <= 128
                    && !text.chars().any(char::is_control)
            })
            .ok_or_else(|| anyhow!("invalid query variant"))?
            .trim();
        if value != primary && !variants.iter().any(|existing| existing == value) {
            variants.push(value.to_owned());
        }
    }
    Ok(variants)
}

pub(super) fn project(variants: &[String], primary: &[String]) -> Vec<Vec<String>> {
    let mut groups = Vec::new();
    for variant in variants {
        let terms = claw_core::retrieval_embedding::project_retrieval_tokens(variant, 64).tokens;
        if !terms.is_empty() && terms != primary && !groups.contains(&terms) {
            groups.push(terms);
        }
    }
    groups
}

/// Take the best single formulation. Combining partial matches from different
/// translations would reward inconsistent results and inflate repeated terms.
pub(super) fn lexical_match(
    tf: &HashMap<String, usize>,
    groups: &[&[String]],
) -> (f64, Vec<String>) {
    let mut best = (0.0, Vec::new());
    for (i, group) in groups.iter().enumerate() {
        let mut matched = Vec::new();
        let mut occurrences = 0usize;
        for term in *group {
            if let Some(count) = tf.get(term) {
                occurrences = occurrences.saturating_add(*count);
                matched.push(term.clone());
            }
        }
        if matched.is_empty() {
            continue;
        }
        let coverage = matched.len() as f64 / group.len() as f64;
        let saturation = 1.0 - (-(occurrences as f64)).exp();
        let weight = if i == 0 { 1.0 } else { 0.90 };
        let score = (coverage * 0.85 + saturation * 0.15) * weight;
        if score > best.0 {
            matched.sort();
            best = (score, matched);
        }
    }
    best
}
