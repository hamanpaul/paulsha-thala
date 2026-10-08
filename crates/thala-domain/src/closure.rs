#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{CommitId, DecisionId, OperationId, ShipCandidateId};

    #[test]
    fn s7_4_closure_two_variants() {
        let done = Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId("ship".to_owned()),
            merge_operation: OperationId("merge".to_owned()),
            merge_commit: CommitId("commit".to_owned()),
            closing_operations: Vec::new(),
        });
        let reject = Closure::Reject {
            reason: crate::ids::NonEmptyString::new("reason").unwrap(),
            decided_by: DecisionId("decision".to_owned()),
        };

        assert!(matches!(done, Closure::Done(_)));
        assert!(matches!(reject, Closure::Reject { .. }));
    }
}
