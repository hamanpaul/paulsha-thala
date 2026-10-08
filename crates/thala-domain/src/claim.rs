use crate::authorization::Authorization;
use crate::closure::Closure;
use crate::digest::Digest;
use crate::ids::{BranchName, ClaimId, RepoId, SpecVersionRef};
use crate::workflow::WorkflowIdentity;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub id: ClaimId,
    pub issue: Option<String>,
    pub root: ClaimId,
    pub parent: Option<ClaimId>,
    pub repo: RepoId,
    pub target_branch: BranchName,
    pub spec: SpecVersionRef,
    pub authorization_version: u32,
    pub workflow: WorkflowIdentity,
    pub closure: Option<Closure>,
}

impl Claim {
    /// Computes authority from only the current spec and authorization content.
    pub fn authority_digest(spec: &crate::spec::Spec, auth: &Authorization) -> Digest {
        Digest::of(&(spec.content_digest(), auth.content_digest()))
    }
}
