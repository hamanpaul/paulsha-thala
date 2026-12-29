use crate::candidate::Surface;
use crate::digest::Digest;
use crate::ids::{CommitId, DomainError, GateId, GateRevision, Seq};
use crate::plan::{GatePin, PlanValidationError};
use crate::spec::{Spec, VerificationKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GateIdentity(pub Digest);

/// gate 變更核准的綁定字串（沿用 `DecisionKind::BlockedResolved.reason_resolved`，不新增 decision 種類、不改 schema）。
/// 綁定 claim、spec 版本、source candidate、受審 gate 的 id 與它在 plan 中的 pin identity；
/// 任一項不同字串就不同。第二部分（核准後推進 claim）重用此函式比對既有核准。
pub fn gate_change_resolution(
    claim: &crate::ids::ClaimId,
    spec_version: u32,
    candidate: &crate::ids::CandidateId,
    gate: &GateId,
    pin_identity: &GateIdentity,
) -> String {
    format!(
        "gate-change:{claim}/spec@{spec_version}/candidate:{candidate}/gate:{gate}@{}",
        pin_identity.0
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub id: GateId,
    pub revision: GateRevision,
    pub how_to_execute: String,
    pub required_environment: String,
    pub evidence_surfaces: BTreeSet<Surface>,
    #[serde(default)]
    pub ship_required: bool,
    #[serde(default)]
    pub implementation_paths: BTreeSet<String>,
}

impl Gate {
    pub fn identity(&self) -> GateIdentity {
        GateIdentity(Digest::of(&(&self.id, self.revision)))
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        let valid_path = |path: &str| {
            if path.is_empty()
                || path.starts_with('/')
                || path.contains('\\')
                || !unicode_normalization::is_nfc(path)
            {
                return false;
            }
            path.split_terminator('/')
                .all(|part| !matches!(part, "" | "." | ".."))
        };
        if self.how_to_execute.trim().is_empty()
            || self.evidence_surfaces.is_empty()
            || (self.ship_required && self.implementation_paths.is_empty())
            || self
                .implementation_paths
                .iter()
                .any(|path| !valid_path(path))
        {
            return Err(DomainError::EmptyString);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRecord {
    pub gate: Gate,
    pub source_commit: CommitId,
    pub content_digest: Digest,
    pub created_seq: Seq,
}

pub(crate) fn latest_gates(gates: &[Gate]) -> BTreeMap<&GateId, &Gate> {
    let mut latest = BTreeMap::<&GateId, &Gate>::new();
    for gate in gates {
        match latest.get(&gate.id) {
            Some(previous) if previous.revision >= gate.revision => {}
            _ => {
                latest.insert(&gate.id, gate);
            }
        }
    }
    latest
}

pub fn ship_required_gate_ids(gates: &[Gate]) -> BTreeSet<GateId> {
    latest_gates(gates)
        .into_iter()
        .filter(|(_, gate)| gate.ship_required)
        .map(|(id, _)| id.clone())
        .collect()
}

pub fn gate_self_modification(
    gate: &Gate,
    touched: Option<&BTreeSet<String>>,
) -> Result<(), String> {
    let implementations = &gate.implementation_paths;
    let Some(first) = implementations.first() else {
        return Ok(());
    };
    let Some(touched) = touched else {
        return Err("<unknown>".to_owned());
    };
    let Some(path) = touched.first() else {
        return Ok(());
    };
    let matches = |path: &str, implementation: &str| {
        path == implementation
            || (implementation.ends_with('/') && path.starts_with(implementation))
    };
    // 兩邊都是原順序的第一筆，命中時不必再查找任何前綴。
    if matches(path, first) {
        return Err(first.clone());
    }
    if implementations.len() == 1 && (touched.len() == 1 || path > first) {
        return Ok(());
    }
    // 兩組數量接近時，依序推進兩邊。已經小於當前實作路徑的變更不會匹配後續項目。
    if touched.len().max(implementations.len()) / 4 < touched.len().min(implementations.len()) {
        let mut changes = touched.iter().skip(1);
        let mut path = path;
        for implementation in implementations {
            while path < implementation {
                let Some(next) = changes.next() else {
                    return Ok(());
                };
                path = next;
            }
            if matches(path, implementation) {
                return Err(implementation.clone());
            }
        }
        return Ok(());
    }
    // 命中多層目錄時，最短的目錄前綴在排序後最先出現。
    if touched.len() < implementations.len() {
        for path in touched {
            for (slash, _) in path.match_indices('/') {
                if let Some(prefix) = implementations.get(&path[..=slash]) {
                    return Err(prefix.clone());
                }
            }
            if implementations.contains(path) {
                return Err(path.clone());
            }
        }
        return Ok(());
    }
    // 目錄前綴在排序後涵蓋一段連續路徑。若有重疊，較短的前綴也會先命中，
    // 因此依實作路徑順序找第一個符合者，結果與先走訪變更路徑相同。
    for implementation in implementations {
        if touched
            .range::<String, _>(implementation..)
            .next()
            .is_some_and(|path| matches(path, implementation))
        {
            return Err(implementation.clone());
        }
    }
    Ok(())
}

pub fn bootstrap_gate_pins(
    gates: &[Gate],
    spec: &Spec,
) -> Result<Vec<GatePin>, Vec<PlanValidationError>> {
    let required: BTreeSet<_> = spec
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| match &criterion.verification {
            VerificationKind::MachineGate { gate } => Some(gate.clone()),
            _ => None,
        })
        .collect();
    let latest = latest_gates(gates);
    let mut errors = Vec::new();
    let mut pins = Vec::with_capacity(required.len());
    for id in &required {
        if let Some(gate) = latest.get(id) {
            pins.push(GatePin {
                gate: id.clone(),
                revision: gate.revision,
            });
        } else {
            errors.push(PlanValidationError::GatePinUnresolved(GatePin {
                gate: id.clone(),
                revision: GateRevision(0),
            }));
        }
    }
    for (id, gate) in latest {
        if gate.ship_required && !required.contains(id) {
            errors.push(PlanValidationError::ShipGateWithoutCriterion(id.clone()));
        }
    }
    if errors.is_empty() {
        Ok(pins)
    } else {
        Err(errors)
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

            ship_required: false,
            implementation_paths: BTreeSet::new(),
        };
        let pin = GatePin {
            gate: gate.id.clone(),
            revision: gate.revision,
        };

        assert_eq!(gate.identity(), pin.identity());
    }

    #[test]
    fn first_gate_path_preserves_earliest_match_and_unknown_changes() {
        let mut gate = Gate {
            id: "checks".into(),
            revision: GateRevision(1),
            how_to_execute: "true".into(),
            required_environment: String::new(),
            evidence_surfaces: BTreeSet::from([Surface::WorkDiff]),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        };
        let paths = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        assert_eq!(gate_self_modification(&gate, None), Ok(()));
        gate.implementation_paths = paths(&["checks/"]);
        assert_eq!(gate_self_modification(&gate, None), Err("<unknown>".into()));
        for (changed, expected) in [
            (vec![], Ok(())),
            (vec!["before"], Ok(())),
            (vec!["checks/a"], Err("checks/".into())),
            (vec!["before", "checks/a"], Err("checks/".into())),
            (vec!["checks0", "later"], Ok(())),
        ] {
            assert_eq!(
                gate_self_modification(&gate, Some(&paths(&changed))),
                expected
            );
        }
        gate.implementation_paths = paths(&["checks/", "checks/a", "later"]);
        assert_eq!(
            gate_self_modification(&gate, Some(&paths(&["checks/a", "later"]))),
            Err("checks/".into())
        );
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/gate.rs"]
mod m2_gate_wp1_tests;
