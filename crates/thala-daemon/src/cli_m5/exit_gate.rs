//! 純函式 ref 分類與 §11.4 C-10 對照。
//!
//! | §11.4 暫存 ref 類別 | 產生點與處理 |
//! | --- | --- |
//! | 已結案 claim 的 builder 工作分支 (`refs/heads/thala/*`) | 不傳入本函式；由 `cli.rs:1233-1246` 的 `residual_local_branches` 計數。 |
//! | ship candidate 工作 ref | 本函式分類；`worktree.rs:2100,2122,2141,2172` 產生 `TemporaryRefResidual`，`disk.rs:349-352,417-421` 說明並產生 `ThalaRefResidual`。 |
//! | conflict preview 暫存 ref | `thala-git/src/operation.rs:280-282` 使用 `merge-tree`，不建立 ref。 |
//! | `refs/thala/audit/*` | 本函式分類為暫存 ref 殘留；`disk.rs:349-352` 的未知前綴規則一致。 |
//!
//! 此分類器只接收 `refs/thala/*`，不做 Git 或 store I/O。
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "WP17-1 lands this classifier before CLI wiring")
)]

const CANDIDATE_REF_PREFIX: &str = "refs/thala/candidates/";
const SHIP_REF_PREFIX: &str = "refs/thala/ship/";
const AUDIT_REF_PREFIX: &str = "refs/thala/audit/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExitRefClass {
    TemporaryResidual,
    CandidateRetained,
    CandidateUnaccounted,
    OpenClaim,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CandidateRefRegistration {
    pub(super) recycled: bool,
}

pub(super) struct ExitRefInput<'a> {
    pub(super) reference: &'a str,
    pub(super) claim_open: Option<bool>,
    pub(super) candidate_ref: Option<CandidateRefRegistration>,
}

pub(super) fn classify_temporary_ref(input: ExitRefInput<'_>) -> ExitRefClass {
    if input.reference.starts_with(CANDIDATE_REF_PREFIX) {
        return match input.claim_open {
            Some(true) => ExitRefClass::OpenClaim,
            Some(false) => match input.candidate_ref {
                Some(CandidateRefRegistration { recycled: false }) => {
                    ExitRefClass::CandidateRetained
                }
                Some(CandidateRefRegistration { recycled: true }) | None => {
                    ExitRefClass::CandidateUnaccounted
                }
            },
            None => ExitRefClass::CandidateUnaccounted,
        };
    }

    if input.reference.starts_with(SHIP_REF_PREFIX) && input.claim_open == Some(true) {
        return ExitRefClass::OpenClaim;
    }

    if input.reference.starts_with(AUDIT_REF_PREFIX) {
        return ExitRefClass::TemporaryResidual;
    }

    // Ship refs on closed or missing claims and all other refs/thala prefixes are residual.
    ExitRefClass::TemporaryResidual
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s17f_6_temporary_ref_classification_matches_plan() {
        let cases = [
            (
                "refs/thala/candidates/claim-open/candidate",
                Some(true),
                None,
                ExitRefClass::OpenClaim,
            ),
            (
                "refs/thala/candidates/claim-closed/retained",
                Some(false),
                Some(false),
                ExitRefClass::CandidateRetained,
            ),
            (
                "refs/thala/candidates/claim-closed/unregistered",
                Some(false),
                None,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/candidates/claim-closed/recycled",
                Some(false),
                Some(true),
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/candidates/missing-claim/candidate",
                None,
                None,
                ExitRefClass::CandidateUnaccounted,
            ),
            (
                "refs/thala/ship/claim-open/candidate",
                Some(true),
                None,
                ExitRefClass::OpenClaim,
            ),
            (
                "refs/thala/ship/claim-closed/candidate",
                Some(false),
                None,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/ship/missing-claim/candidate",
                None,
                None,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/audit/session",
                None,
                None,
                ExitRefClass::TemporaryResidual,
            ),
            (
                "refs/thala/unknown/session",
                None,
                None,
                ExitRefClass::TemporaryResidual,
            ),
        ];

        for (reference, claim_open, candidate_ref_recycled, expected) in cases {
            let candidate_ref =
                candidate_ref_recycled.map(|recycled| CandidateRefRegistration { recycled });
            let actual = classify_temporary_ref(ExitRefInput {
                reference,
                claim_open,
                candidate_ref,
            });
            assert_eq!(actual, expected, "{reference}");
        }
    }
}
