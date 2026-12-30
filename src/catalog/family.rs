use serde::Deserialize;

use super::{FamilySpeed, ModelEntry};

/// A family of models one loader runs (whisper, kokoro, ...), with its models. It has no display name: the app
/// translates what it shows from the id.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Family {
    /// Its stable id: "whisper", "kokoro", ... A bundled family's file is named after it.
    pub id: String,
    /// The loader a backend runs its models with: "whisper", "kokoro", ...
    pub architecture: String,
    /// Who made its models, by the name their own card or repository gives (for credits: shown as it is, never
    /// translated). Every family's file says it: `null` where no source does, never a guess. A model somebody else made
    /// says its own ([`ModelEntry::author`]).
    #[serde(deserialize_with = "Option::deserialize")]
    pub author: Option<String>,
    /// Where the family comes from: its original publisher's page. A model with a page of its own says it
    /// ([`ModelEntry::source`]).
    pub source: String,
    /// For a text-to-speech family, the speeds its models take, with the provenance of that range; absent, they take no
    /// speed.
    #[serde(default)]
    pub speed: Option<FamilySpeed>,
    /// Its models.
    pub models: Vec<ModelEntry>,
}
