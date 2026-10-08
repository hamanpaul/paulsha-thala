use crate::ids::{ClaimId, OperationId};
use crate::job::JobRef;
use crate::snapshot::SnapshotKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum WaitingCondition {
    RateLimitRetryAfter {
        subscription: String,
        retry_after_secs: Option<u64>,
    },
    WindowReset {
        subscription: String,
    },
    WeeklyReset {
        subscription: String,
    },
    MergeQueueTurn {
        ahead: Vec<ClaimId>,
    },
    ChildClaims(Vec<ClaimId>),
    GitOperationPending(OperationId),
    RunningJob(JobRef),
    ExternalSnapshot(SnapshotKind),
    AgentCapacity,
    WorkspaceCapacity,
}
