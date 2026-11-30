use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{validate_aipp_copy, validate_locale_token, validate_safe_name};
use crate::{SkillSdkError, SkillSdkResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AippWorkbenchFormat {
    Report,
    Gallery,
    Table,
    Sections,
}

/// A release-reviewed, data-only form. The host submits an ordinary owned
/// Agent task after the user submits the form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AippWorkbench {
    pub schema_version: u32,
    pub labels: BTreeMap<String, String>,
    pub instructions: BTreeMap<String, String>,
    pub format: AippWorkbenchFormat,
    pub fields: Vec<AippWorkbenchField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_extensions: Vec<String>,
    #[serde(default)]
    pub attachment_required: bool,
    #[serde(default)]
    pub use_text_artifacts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AippWorkbenchField {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub multiline: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub remember: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

impl AippWorkbenchField {
    pub fn max_chars(&self) -> usize {
        if self.multiline {
            24_000
        } else {
            400
        }
    }
}

impl AippWorkbench {
    pub(super) fn validate(&self) -> SkillSdkResult<()> {
        let invalid =
            || SkillSdkError::new("manifest_aipp_workbench_invalid", "invalid workbench form");
        if self.schema_version != 1
            || self.fields.is_empty()
            || self.fields.len() > 8
            || (self.attachment_required && self.attachment_extensions.is_empty())
            || self.attachment_extensions.len() > 12
            || self.attachment_extensions.iter().any(|ext| {
                ext.is_empty()
                    || ext.len() > 10
                    || !ext
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
            || (self.use_text_artifacts && !self.fields.iter().any(|field| field.multiline))
        {
            return Err(invalid());
        }
        validate_copy(&self.labels, 80)?;
        validate_copy(&self.instructions, 2500)?;
        let mut names = BTreeSet::new();
        for field in &self.fields {
            validate_safe_name(&field.name, "aipp.workbench.field")?;
            if !names.insert(field.name.as_str())
                || field.options.len() > 20
                || (field.multiline && (!field.options.is_empty() || field.remember))
                || field.default.as_ref().is_some_and(|value| {
                    value.chars().count() > field.max_chars()
                        || (!field.options.is_empty() && !field.options.contains_key(value))
                })
            {
                return Err(invalid());
            }
            validate_copy(&field.labels, 120)?;
            for (value, labels) in &field.options {
                validate_safe_name(value, "aipp.workbench.option")?;
                validate_copy(labels, 80)?;
            }
        }
        Ok(())
    }
}

fn validate_copy(copy: &BTreeMap<String, String>, max_chars: usize) -> SkillSdkResult<()> {
    if copy.is_empty() || copy.len() > 12 || !copy.contains_key("en") {
        return Err(SkillSdkError::new(
            "manifest_aipp_workbench_copy_invalid",
            "English copy is required",
        ));
    }
    for (language, text) in copy {
        validate_locale_token(language, "aipp.workbench.locale")?;
        validate_aipp_copy(text, max_chars, "aipp.workbench.copy")?;
    }
    Ok(())
}
