//! Bindings: which provider serves a capability, with which settings. Stored as data, made by an
//! admin, never hardcoded.
//!
//! A binding names a provider (`pack-id/integration-id`) for one capability, with the settings
//! that provider declares. One binding per capability can be the default. A card on a capability
//! uses the binding its settings name (`binding = "<id>"`), or else the default.

use super::{Capability, Data};
use crate::pack::{IntegrationSource, Registry};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Binding {
    pub id: String,
    pub capability: Capability,
    /// `pack-id/integration-id`
    pub provider: String,
    pub label: String,
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub is_default: bool,
    /// The setting keys that were saved as secrets. They stay hidden even if a later version of
    /// the provider's manifest stops declaring them secret.
    pub secret_keys: Vec<String>,
}

/// A binding id: 1 to 64 of a-z, 0-9 and -.
pub fn is_binding_id(s: &str) -> bool {
    crate::pack::is_id(s)
}

/// Read a capability's data through a binding. The data is always in the capability's checked
/// shape.
pub fn read(reg: &Registry, b: &Binding) -> Result<Data, String> {
    let i = reg
        .integration(&b.provider)
        .ok_or_else(|| format!("provider {} is not installed", b.provider))?;
    if !i.entry.provides.contains(&b.capability) {
        return Err(format!("{} does not provide {}", b.provider, b.capability));
    }
    match i.entry.source {
        IntegrationSource::Static => i
            .static_data
            .get(&b.capability)
            .cloned()
            .ok_or_else(|| format!("{} has no {} data", b.provider, b.capability)),
        // An assistant's card shows who it is, from its binding's settings.
        IntegrationSource::OpenaiChat => {
            let s = |k: &str| {
                b.settings
                    .get(k)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
            };
            Data::parse(
                crate::capability::Capability::Assistant,
                serde_json::json!({
                    "name": s("name").unwrap_or_else(|| b.label.clone()),
                    "greeting": s("greeting"),
                }),
            )
        }
        IntegrationSource::Component | IntegrationSource::Connector => Err(format!(
            "{} is not running yet: integrations that run code arrive in later steps",
            b.provider
        )),
    }
}

/// What a card's template sees under `source`. Display pages are public, so a failure shows as a
/// fixed message; its detail goes to the log only.
pub fn source_json(b: Option<&Binding>, error: Option<&str>) -> serde_json::Value {
    match (b, error) {
        (None, _) => serde_json::json!({ "connected": false }),
        (Some(b), err) => serde_json::json!({
            "connected": err.is_none(),
            "binding": b.id,
            "label": b.label,
            "provider": b.provider,
            "error": err.map(|_| "unavailable"),
        }),
    }
}

// The names this module exports for the rest of the crate.
pub use crate::pack::Integration as Provider;
/// The registry of providers is the pack registry.
pub type Providers = Registry;

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(cap: Capability, provider: &str) -> Binding {
        Binding {
            id: "b".into(),
            capability: cap,
            provider: provider.into(),
            label: "B".into(),
            settings: Default::default(),
            is_default: true,
            secret_keys: vec![],
        }
    }

    #[test]
    fn the_sample_provider_serves_every_capability_in_its_shape() {
        let reg = Registry::builtin_only();
        for cap in Capability::ALL {
            // The household provides everything but status lists, which come from the lab.
            let provider = match cap {
                Capability::Status => "sample-data/lab",
                _ => "sample-data/household",
            };
            let providers = reg.providers(cap);
            assert!(
                providers.iter().any(|(id, _)| id == provider),
                "sample data provides {cap}"
            );
            let data = read(&reg, &binding(cap, provider)).unwrap();
            assert_ne!(
                serde_json::to_value(&data).unwrap(),
                serde_json::Value::Null
            );
        }
    }

    #[test]
    fn a_binding_to_a_missing_or_wrong_provider_reads_nothing() {
        let reg = Registry::builtin_only();
        assert!(
            read(&reg, &binding(Capability::Calendar, "nope/x"))
                .unwrap_err()
                .contains("not installed")
        );
        assert!(read(&reg, &binding(Capability::Calendar, "basic-cards/x")).is_err());
    }
}
