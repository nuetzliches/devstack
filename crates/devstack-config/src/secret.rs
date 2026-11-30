//! Secret references in a service's `env` (ADR-0121): `NAME = { secret =
//! "<path>", provider = "<name>" }`. The stack file names where a value
//! is, never the value; the daemon resolves it when it starts the service.
//!
//! In the model a reference is kept as a marker string in the `env` map, so
//! a profile's layer over a service's merges as for any value. The marker
//! holds NUL bytes, which no environment variable can carry: a path that
//! takes it for a value fails instead of passing a secret's address on as
//! if it were one.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

/// Where a secret is: its path and, when not the stack's default, its
/// provider (`keychain`, `env`, `exec:<name>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRef {
    pub path: String,
    pub provider: Option<String>,
}

const MARK: &str = "\0secret\0";

impl SecretRef {
    /// The marker the `env` map holds for it.
    pub fn marker(&self) -> String {
        format!(
            "{MARK}{}\0{}",
            self.provider.as_deref().unwrap_or(""),
            self.path
        )
    }

    /// The reference a value of the `env` map stands for, if it is one.
    pub fn of(value: &str) -> Option<SecretRef> {
        let rest = value.strip_prefix(MARK)?;
        let (provider, path) = rest.split_once('\0')?;
        Some(SecretRef {
            path: path.to_string(),
            provider: (!provider.is_empty()).then(|| provider.to_string()),
        })
    }
}

/// A value of `env` as the file has it: text, or a secret reference.
/// Read by hand, so a wrong value names both forms instead of serde's
/// "did not match any variant".
#[derive(JsonSchema)]
#[serde(untagged)]
pub enum EnvValue {
    Text(String),
    Secret(SecretTable),
}

impl<'de> Deserialize<'de> for EnvValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = EnvValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string or { secret = \"<path>\", provider = \"<name>\" }")
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<EnvValue, E> {
                Ok(EnvValue::Text(s.to_string()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, m: A) -> Result<EnvValue, A::Error> {
                SecretTable::deserialize(serde::de::value::MapAccessDeserializer::new(m))
                    .map(EnvValue::Secret)
            }
        }
        d.deserialize_any(V)
    }
}

/// `{ secret = "<path>", provider = "<name>" }`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretTable {
    /// Where the secret is, e.g. `partner/sandbox/api-key`.
    pub secret: String,
    /// `keychain`, `env` or `exec:<name>`; the stack's `[stack] secrets`
    /// (else `keychain`) when left out.
    pub provider: Option<String>,
}

/// An `env` map that may hold secret references, each kept as its marker.
pub fn env_with_secrets<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    let raw = BTreeMap::<String, EnvValue>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            let v = match v {
                EnvValue::Text(t) => t,
                EnvValue::Secret(s) => SecretRef {
                    path: s.secret,
                    provider: s.provider,
                }
                .marker(),
            };
            (k, v)
        })
        .collect())
}

/// The services of `stack` whose `env` holds a secret reference, a
/// profile's included: what keeps its lanes on this machine (ADR-0121).
pub fn services_with_secrets(stack: &crate::model::Stack) -> Vec<String> {
    let has = |env: &BTreeMap<String, String>| env.values().any(|v| SecretRef::of(v).is_some());
    let mut out: Vec<String> = stack
        .services
        .iter()
        .filter(|(_, s)| has(&s.env))
        .map(|(n, _)| n.clone())
        .collect();
    for p in stack.profiles.values() {
        out.extend(
            p.services
                .iter()
                .filter(|(_, s)| has(&s.env))
                .map(|(n, _)| n.clone()),
        );
    }
    out.sort();
    out.dedup();
    out
}

/// Whether `provider` is one devstack knows how to ask.
pub fn known_provider(provider: &str) -> bool {
    match provider.strip_prefix("exec:") {
        Some(name) => {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
        None => provider == "keychain" || provider == "env",
    }
}

/// Whether `path` may name a secret: letters, digits, `/ _ . -`, not empty.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_survives_its_marker() {
        for r in [
            SecretRef {
                path: "partner/api-key".into(),
                provider: None,
            },
            SecretRef {
                path: "dev/mail".into(),
                provider: Some("exec:ciphr".into()),
            },
        ] {
            assert_eq!(SecretRef::of(&r.marker()), Some(r.clone()));
        }
        assert_eq!(SecretRef::of("plain value"), None);
    }

    #[test]
    fn providers_and_paths() {
        assert!(
            known_provider("keychain") && known_provider("env") && known_provider("exec:ciphr")
        );
        assert!(
            !known_provider("exec:")
                && !known_provider("vault")
                && !known_provider("exec:Bad Name")
        );
        assert!(valid_path("partner/sandbox/api-key") && !valid_path("") && !valid_path("a b"));
    }
}
