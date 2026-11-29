use std::sync::LazyLock;

use claw_core::capability_result::{
    ArtifactVisibility, CapabilityDeliveryIntent, CapabilityResultStatus,
};
use regex::Regex;

use crate::task_journal::TaskJournal;

#[derive(serde::Deserialize)]
struct SizeNotation {
    byte_units: Vec<String>,
    approximation_words: Vec<String>,
}

static SIZE_NOTATION: LazyLock<SizeNotation> = LazyLock::new(|| {
    toml::from_str(include_str!(
        "../../../../configs/i18n/artifact-size-notation.toml"
    ))
    .expect("valid artifact size notation data")
});

/// Resolve only explicit numeric spans tied to a named, host-verified file in
/// this task's delivery. Other text still belongs to the semantic verifier.
pub(super) fn all_claims_grounded(
    task_id: &str,
    journal: &TaskJournal,
    candidate: &str,
    spans: &[String],
) -> bool {
    if spans.is_empty() || spans.len() > 8 {
        return false;
    }
    let references = candidate
        .lines()
        .filter_map(|line| crate::finalize::parse_delivery_file_token(line.trim()))
        .map(|(_, reference)| reference)
        .collect::<std::collections::HashSet<_>>();
    if references.is_empty() {
        return false;
    }
    let files = journal
        .capability_results
        .iter()
        .filter(|result| {
            result.status == CapabilityResultStatus::Ok
                && result.delivery.intent == CapabilityDeliveryIntent::Artifact
        })
        .flat_map(|result| &result.artifacts)
        .filter_map(|artifact| {
            let integrity = artifact.metadata.get("host_file_integrity")?;
            (artifact.owner_task_id.as_deref() == Some(task_id)
                && artifact.visibility == Some(ArtifactVisibility::UserDelivery)
                && integrity.get("schema_version")?.as_u64() == Some(1)
                && integrity.get("scope")?.as_str() == Some("source_file_integrity")
                && integrity.get("status")?.as_str() == Some("verified")
                && references.contains(artifact.artifact_ref.as_deref()?))
            .then_some((artifact.filename.as_deref()?, artifact.size_bytes?))
        })
        .collect::<std::collections::HashSet<_>>();

    spans.iter().all(|span| {
        let span = span.trim();
        if span.is_empty() || span.len() > 80 || span.contains(['\n', '\r']) {
            return false;
        }
        let mut occurrences = candidate.match_indices(span);
        let Some((offset, _)) = occurrences.next() else {
            return false;
        };
        if occurrences.next().is_some() {
            return false;
        }
        let left = candidate[..offset].rsplit('\n').next().unwrap_or_default();
        let right = candidate[offset + span.len()..]
            .split('\n')
            .next()
            .unwrap_or_default();
        let Some((before_group, prefix)) = left.rsplit_once(['(', '（']) else {
            return false;
        };
        let closing = if left.as_bytes()[before_group.len()] == b'(' {
            ')'
        } else {
            '）'
        };
        if !right
            .trim_start()
            .strip_prefix(closing)
            .is_some_and(|suffix| matches!(suffix.trim(), "" | "." | "。"))
        {
            return false;
        }
        let line = &candidate[offset - left.len()..offset + span.len() + right.len()];
        let mut named_files = files
            .iter()
            .filter(|(filename, _)| mentions_filename(line, filename));
        let Some((_, bytes)) = named_files.next() else {
            return false;
        };
        named_files.next().is_none()
            && displayed_byte_count(before_group) == Some(*bytes)
            && rounded_size_matches(format!("{prefix}{span}").trim(), *bytes)
            && rounded_size_matches(span, *bytes)
    })
}

fn displayed_byte_count(before_group: &str) -> Option<u64> {
    static BYTES: LazyLock<Regex> = LazyLock::new(|| {
        let units = escaped_alternatives(&SIZE_NOTATION.byte_units);
        Regex::new(&format!(
            r"(?:^|[\s:：，—])([0-9]{{1,20}}|[0-9]{{1,3}}(?:,[0-9]{{3}}){{1,6}})\s*(?:{units})$"
        ))
        .expect("artifact byte count syntax")
    });
    BYTES.captures(before_group.trim_end())?[1]
        .replace(',', "")
        .parse()
        .ok()
}

fn mentions_filename(line: &str, filename: &str) -> bool {
    let filename_char =
        |ch: char| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/' | '\\');
    !filename.is_empty()
        && line.match_indices(filename).any(|(offset, _)| {
            !line[..offset].ends_with(filename_char)
                && !line[offset + filename.len()..].starts_with(filename_char)
        })
}

fn rounded_size_matches(span: &str, bytes: u64) -> bool {
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        let words = escaped_alternatives(&SIZE_NOTATION.approximation_words);
        Regex::new(&format!(
            r"^(?:(?:~|≈|(?i:{words}))\s*)?([0-9]{{1,20}})(?:\.([0-9]{{1,6}}))?\s+(kB|MB|GB|TB|KiB|MiB|GiB|TiB)$"
        ))
        .expect("artifact size syntax")
    });
    let Some(parts) = SIZE.captures(span) else {
        return false;
    };
    let factor: u128 = match &parts[3] {
        "kB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return false,
    };
    let fraction = parts.get(2).map_or("", |part| part.as_str());
    let scale = 10u128.pow(fraction.len() as u32);
    let displayed = parts[1].parse::<u128>().expect("bounded digits") * scale
        + fraction.parse::<u128>().unwrap_or(0);
    let rounded = (u128::from(bytes) * scale + factor / 2) / factor;
    displayed == rounded
}

fn escaped_alternatives(notations: &[String]) -> String {
    notations
        .iter()
        .map(|word| regex::escape(word))
        .collect::<Vec<_>>()
        .join("|")
}

#[cfg(test)]
#[path = "artifact_size_claims_tests.rs"]
mod tests;
