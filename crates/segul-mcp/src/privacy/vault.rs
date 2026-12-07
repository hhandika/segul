//! Deterministic, session-local reversible pseudonymization vault.
//!
//! Replaces real biological and filesystem identifiers (`taxon`, `sample`,
//! `group`, `species`, `locus`, `file`) with opaque tokens (`taxon_001`, ...)
//! so an AI agent can analyze outliers and pass tokens back to downstream tools
//! without ever learning real names.

use std::collections::HashMap;

use serde_json::Value;

/// Category of identifier stored in the [`PseudonymVault`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityKind {
    Taxon,
    Sample,
    Group,
    Species,
    Locus,
    File,
}

impl EntityKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Taxon => "taxon",
            Self::Sample => "sample",
            Self::Group => "group",
            Self::Species => "species",
            Self::Locus => "locus",
            Self::File => "file",
        }
    }
}

/// In-memory session vault mapping real identifiers <-> opaque tokens.
#[derive(Debug, Default)]
pub struct PseudonymVault {
    counters: HashMap<EntityKind, usize>,
    real_to_token: HashMap<(EntityKind, String), String>,
    token_to_real: HashMap<String, String>,
    known_reals: Vec<(String, String)>,
}

impl PseudonymVault {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the deterministic token for `(kind, real)`, creating one if unseen.
    pub fn tokenize(&mut self, kind: EntityKind, real: &str) -> String {
        if real.is_empty() {
            return String::new();
        }
        let key = (kind, real.to_string());
        if let Some(existing) = self.real_to_token.get(&key) {
            return existing.clone();
        }
        let counter = self.counters.entry(kind).or_insert(0);
        *counter += 1;
        let token = format!("{}_{:03}", kind.prefix(), *counter);
        self.real_to_token.insert(key, token.clone());
        self.token_to_real.insert(token.clone(), real.to_string());
        self.known_reals.push((real.to_string(), token.clone()));
        token
    }

    /// Resolve a token (e.g. `"taxon_014"`) back to its real identifier.
    /// Returns `None` if `token` is not a known vault token.
    pub fn resolve(&self, token: &str) -> Option<&str> {
        self.token_to_real.get(token).map(String::as_str)
    }

    /// Resolve `value` if it is a known pseudonym token; otherwise keep it unchanged.
    pub fn resolve_or_keep(&self, value: &str) -> String {
        self.resolve(value)
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string())
    }

    /// Redact any known real identifiers that appear inside free-form text
    /// (such as error strings or Methods prose).
    pub fn redact_text(&self, input: &str) -> String {
        if self.known_reals.is_empty() {
            return input.to_string();
        }
        let mut pairs = self.known_reals.clone();
        pairs.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        let mut out = input.to_string();
        for (real, token) in pairs {
            if real.len() >= 2 {
                out = out.replace(&real, &token);
            }
        }
        out
    }

    /// Resolve any pseudonym tokens embedded inside known identifier fields of a
    /// `TaskParameters` JSON object before passing it to the local worker.
    pub fn resolve_params_json(&self, params: &Value) -> Value {
        if self.token_to_real.is_empty() {
            return params.clone();
        }
        resolve_json_value(params, None, self)
    }
}

fn is_identifier_key(key: &str) -> bool {
    matches!(
        key,
        "ids" | "taxa" | "outgroup" | "species" | "ref_species" | "resolved_ref_species" | "from"
    )
}

fn resolve_json_value(val: &Value, parent_key: Option<&str>, vault: &PseudonymVault) -> Value {
    match val {
        Value::String(s) => {
            if parent_key.is_some_and(is_identifier_key) {
                Value::String(vault.resolve_or_keep(s))
            } else {
                val.clone()
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve_json_value(item, parent_key, vault))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(k.clone(), resolve_json_value(v, Some(k.as_str()), vault));
            }
            Value::Object(next)
        }
        _ => val.clone(),
    }
}

#[cfg(test)]
mod test {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_vault_roundtrip_and_param_resolution() {
        let mut vault = PseudonymVault::new();
        let t1 = vault.tokenize(EntityKind::Taxon, "PATIENT_0091_SECRET");
        let t2 = vault.tokenize(EntityKind::Taxon, "PATIENT_0091_SECRET");
        assert_eq!(t1, "taxon_001");
        assert_eq!(t1, t2);
        assert_eq!(vault.resolve(&t1), Some("PATIENT_0091_SECRET"));

        let params = json!({
            "input_format": "fasta",
            "datatype": "dna",
            "output_format": "fasta",
            "mode": "id",
            "ids": ["taxon_001", "unchanged_name"],
            "regex": null
        });
        let resolved = vault.resolve_params_json(&params);
        assert_eq!(
            resolved["ids"],
            json!(["PATIENT_0091_SECRET", "unchanged_name"])
        );
    }
}
