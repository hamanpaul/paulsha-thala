use crate::candidate::Surface;
use crate::digest::Digest;
use crate::ids::{GateId, GateRevision};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GateIdentity(pub Digest);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub id: GateId,
    pub revision: GateRevision,
    pub how_to_execute: String,
    pub required_environment: String,
    pub evidence_surfaces: BTreeSet<Surface>,
}

impl Gate {
    pub fn identity(&self) -> GateIdentity {
        GateIdentity(Digest::of(&(&self.id, self.revision)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::GatePin;

    #[test]
    fn gate_and_pin_share_identity_for_same_revision() {
        let gate = Gate {
            id: GateId("format".to_owned()),
            revision: GateRevision(3),
            how_to_execute: "cargo fmt".to_owned(),
            required_environment: "Rust".to_owned(),
            evidence_surfaces: BTreeSet::new(),
        };
        let pin = GatePin {
            gate: gate.id.clone(),
            revision: gate.revision,
        };

        assert_eq!(gate.identity(), pin.identity());
    }
}
