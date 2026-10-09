use crate::ids::{CommitId, DecisionId, NonEmptyString, OperationId, ShipCandidateId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Closure {
    Done(DoneRecord),
    Reject {
        reason: NonEmptyString,
        decided_by: DecisionId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoneRecord {
    pub ship_candidate: ShipCandidateId,
    pub merge_operation: OperationId,
    pub merge_commit: CommitId,
    pub closing_operations: Vec<OperationId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s7_4_closure_two_variants() {
        let done = Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId("ship".to_owned()),
            merge_operation: OperationId("merge".to_owned()),
            merge_commit: CommitId::from("commit"),
            closing_operations: Vec::new(),
        });
        let reject = Closure::Reject {
            reason: NonEmptyString::new("reason").unwrap(),
            decided_by: DecisionId("decision".to_owned()),
        };

        assert!(matches!(&done, Closure::Done(_)));
        assert!(matches!(&reject, Closure::Reject { .. }));

        for closure in [done, reject] {
            let encoded = serde_json::to_string(&closure).unwrap();
            let decoded: Closure = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, closure);
        }
    }
}
