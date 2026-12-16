//! 部署專屬 UID 範圍判定（設計 wp-a0-direct-deploy §3.1 第 4 步、§3.6、§12 A3-2）。
//!
//! 本模組只做純判定：輸入候選 UID 範圍與五類盤點結果，輸出「專屬」「碰撞」「專屬性未證明」之一。
//! 沒有任何 I/O；資源是否屬於本部署，由呼叫端以事實傳入（`ResourceRecord::ours`），
//! 本模組不定義安裝紀錄格式，也不定義資源如何對回本部署。
//!
//! 切片：41506009 純判定；b1a 收集 NSS 與安裝紀錄；b1b 收集容器與程序；
//! b2、b2fix 第 5 類全掃（安裝時使用，接線屬 A4）；b3a 每次啟動的入口；b3 接線。
//! 設計 A3-2 的兩條驗收在 b3 接線後對受管 Local UID 成立。

#[cfg(target_os = "linux")]
pub mod inventory;

use std::fmt;

/// 候選範圍（含兩端）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateRangeFacts {
    start: u32,
    end: u32,
}

/// 範圍不合法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    /// 起點大於終點（含空範圍）。
    Empty { start: u32, end: u32 },
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Empty { start, end } = self;
        write!(f, "UID 範圍為空：起點 {start} 大於終點 {end}")
    }
}

impl std::error::Error for RangeError {}

impl CandidateRangeFacts {
    /// 建立範圍；起點大於終點回錯誤。
    pub fn new(start: u32, end: u32) -> Result<Self, RangeError> {
        if start > end {
            return Err(RangeError::Empty { start, end });
        }
        Ok(Self { start, end })
    }

    pub fn start(&self) -> u32 {
        self.start
    }

    pub fn end(&self) -> u32 {
        self.end
    }

    fn contains(&self, id: u32) -> bool {
        self.start <= id && id <= self.end
    }

    fn overlaps(&self, lo: u32, hi: u32) -> bool {
        lo <= self.end && self.start <= hi
    }
}

/// 盤點來源種類，對應 §3.6 第 1 到第 5 類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventorySourceKind {
    /// 1 NSS 帳號與群組。
    Nss,
    /// 2 其他 Thala 部署的安裝紀錄。
    InstallRecords,
    /// 3 執行中與保留容器的有效 UID 範圍（含 user namespace 對映）。
    Containers,
    /// 4 /proc 的 UID 與程序 identity。
    Processes,
    /// 5 可見檔案系統與保留 volume 的擁有者 metadata。
    FileOwners,
}

/// 資源種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Uid(u32),
    Gid(u32),
    /// 對映區間（含兩端），與範圍部分重疊即視為範圍內。
    Mapping {
        start: u32,
        end: u32,
    },
}

/// 來源看到的單一資源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRecord {
    pub kind: ResourceKind,
    /// 供人閱讀的標示（不得含敏感值）。
    pub label: String,
    /// 呼叫端確認此資源屬於本部署。
    pub ours: bool,
}

impl ResourceRecord {
    pub fn new(kind: ResourceKind, label: impl Into<String>, ours: bool) -> Self {
        Self {
            kind,
            label: label.into(),
            ours,
        }
    }
}

/// 盤點不完整的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncompleteReason {
    PermissionDenied,
    Timeout,
    OfflineStorage,
    UnrecognizedContainerMapping,
    Other(String),
}

/// 單一來源的盤點結果：完整（附資源）或不完整（附原因）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventorySourceOutcome {
    Complete(Vec<ResourceRecord>),
    Incomplete(IncompleteReason),
}

/// 五類盤點；五個欄位皆必填，無預設值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryFacts {
    pub nss: InventorySourceOutcome,
    pub install_records: InventorySourceOutcome,
    pub containers: InventorySourceOutcome,
    pub processes: InventorySourceOutcome,
    pub file_owners: InventorySourceOutcome,
}

/// 碰撞項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionRecord {
    pub source: InventorySourceKind,
    pub resource: ResourceRecord,
}

/// 未證明項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnprovenRecord {
    pub source: InventorySourceKind,
    pub reason: IncompleteReason,
}

/// 判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExclusivityVerdict {
    /// 專屬：五類完整且範圍內資源皆屬本部署。
    Exclusive,
    /// 碰撞（可能同時有未證明項目）。
    Collision {
        collisions: Vec<CollisionRecord>,
        unproven: Vec<UnprovenRecord>,
    },
    /// 專屬性未證明：沒有碰撞，但有來源不完整。
    Unproven { unproven: Vec<UnprovenRecord> },
}

/// 判定候選範圍是否為本部署專屬。
pub fn judge_exclusivity(
    range: CandidateRangeFacts,
    inventory: &InventoryFacts,
) -> ExclusivityVerdict {
    let sources = [
        (InventorySourceKind::Nss, &inventory.nss),
        (
            InventorySourceKind::InstallRecords,
            &inventory.install_records,
        ),
        (InventorySourceKind::Containers, &inventory.containers),
        (InventorySourceKind::Processes, &inventory.processes),
        (InventorySourceKind::FileOwners, &inventory.file_owners),
    ];
    let mut collisions = Vec::new();
    let mut unproven = Vec::new();
    for (source, outcome) in sources {
        match outcome {
            InventorySourceOutcome::Incomplete(reason) => unproven.push(UnprovenRecord {
                source,
                reason: reason.clone(),
            }),
            InventorySourceOutcome::Complete(resources) => {
                for resource in resources {
                    let inside = match resource.kind {
                        ResourceKind::Uid(id) | ResourceKind::Gid(id) => range.contains(id),
                        ResourceKind::Mapping { start, end } => {
                            range.overlaps(start.min(end), start.max(end))
                        }
                    };
                    if inside && !resource.ours {
                        collisions.push(CollisionRecord {
                            source,
                            resource: resource.clone(),
                        });
                    }
                }
            }
        }
    }
    if !collisions.is_empty() {
        ExclusivityVerdict::Collision {
            collisions,
            unproven,
        }
    } else if !unproven.is_empty() {
        ExclusivityVerdict::Unproven { unproven }
    } else {
        ExclusivityVerdict::Exclusive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCES: [InventorySourceKind; 5] = [
        InventorySourceKind::Nss,
        InventorySourceKind::InstallRecords,
        InventorySourceKind::Containers,
        InventorySourceKind::Processes,
        InventorySourceKind::FileOwners,
    ];

    fn range() -> CandidateRangeFacts {
        CandidateRangeFacts::new(1000, 1999).unwrap()
    }

    fn empty() -> InventorySourceOutcome {
        InventorySourceOutcome::Complete(vec![])
    }

    /// 只有第 `idx` 類來源換成 `outcome`，其餘為完整且無資源。
    fn with(idx: usize, outcome: InventorySourceOutcome) -> InventoryFacts {
        let mut slots = [empty(), empty(), empty(), empty(), empty()];
        slots[idx] = outcome;
        let [nss, install_records, containers, processes, file_owners] = slots;
        InventoryFacts {
            nss,
            install_records,
            containers,
            processes,
            file_owners,
        }
    }

    fn res(kind: ResourceKind, ours: bool) -> ResourceRecord {
        ResourceRecord::new(kind, "synthetic", ours)
    }

    fn one(kind: ResourceKind, ours: bool) -> InventorySourceOutcome {
        InventorySourceOutcome::Complete(vec![res(kind, ours)])
    }

    #[test]
    fn range_validation() {
        assert!(CandidateRangeFacts::new(5, 5).is_ok());
        assert!(CandidateRangeFacts::new(6, 5).is_err());
        assert!(CandidateRangeFacts::new(1, 0).is_err());
    }

    #[test]
    fn per_source_complete_empty_ours_collision_incomplete() {
        for (idx, source) in SOURCES.into_iter().enumerate() {
            let v = judge_exclusivity(range(), &with(idx, empty()));
            assert_eq!(v, ExclusivityVerdict::Exclusive, "{source:?} empty");

            let v = judge_exclusivity(range(), &with(idx, one(ResourceKind::Uid(1500), true)));
            assert_eq!(v, ExclusivityVerdict::Exclusive, "{source:?} ours");

            let v = judge_exclusivity(range(), &with(idx, one(ResourceKind::Uid(1500), false)));
            match v {
                ExclusivityVerdict::Collision {
                    collisions,
                    unproven,
                } => {
                    assert_eq!(collisions.len(), 1);
                    assert_eq!(collisions[0].source, source);
                    assert!(unproven.is_empty());
                }
                other => panic!("{source:?}: {other:?}"),
            }

            let v = judge_exclusivity(
                range(),
                &with(
                    idx,
                    InventorySourceOutcome::Incomplete(IncompleteReason::Timeout),
                ),
            );
            assert_eq!(
                v,
                ExclusivityVerdict::Unproven {
                    unproven: vec![UnprovenRecord {
                        source,
                        reason: IncompleteReason::Timeout
                    }]
                },
                "{source:?} incomplete"
            );
        }
    }

    #[test]
    fn range_bounds_inclusive_and_outside_ignored() {
        let cases = [
            (999, false),
            (1000, true),
            (1999, true),
            (2000, false),
            (0, false),
        ];
        for (id, collides) in cases {
            for kind in [ResourceKind::Uid(id), ResourceKind::Gid(id)] {
                let v = judge_exclusivity(range(), &with(0, one(kind, false)));
                assert_eq!(
                    matches!(v, ExclusivityVerdict::Collision { .. }),
                    collides,
                    "{kind:?}"
                );
            }
        }
    }

    #[test]
    fn mapping_partial_overlap() {
        let cases = [
            (0, 999, false),
            (0, 1000, true),
            (500, 1200, true),
            (1500, 1600, true),
            (1900, 3000, true),
            (1999, 4000, true),
            (2000, 4000, false),
            (0, 5000, true),
        ];
        for (start, end, collides) in cases {
            let v = judge_exclusivity(
                range(),
                &with(2, one(ResourceKind::Mapping { start, end }, false)),
            );
            assert_eq!(
                matches!(v, ExclusivityVerdict::Collision { .. }),
                collides,
                "{start}-{end}"
            );
            let v = judge_exclusivity(
                range(),
                &with(2, one(ResourceKind::Mapping { start, end }, true)),
            );
            assert_eq!(v, ExclusivityVerdict::Exclusive, "ours {start}-{end}");
        }
    }

    #[test]
    fn gid_collision_listed() {
        let v = judge_exclusivity(range(), &with(0, one(ResourceKind::Gid(1234), false)));
        let ExclusivityVerdict::Collision { collisions, .. } = v else {
            panic!("應為碰撞");
        };
        assert_eq!(collisions[0].resource.kind, ResourceKind::Gid(1234));
    }

    #[test]
    fn lists_all_collisions_and_all_reasons() {
        let inv = InventoryFacts {
            nss: InventorySourceOutcome::Complete(vec![
                res(ResourceKind::Uid(1001), false),
                res(ResourceKind::Gid(1002), false),
                res(ResourceKind::Uid(1003), true),
            ]),
            install_records: InventorySourceOutcome::Incomplete(IncompleteReason::PermissionDenied),
            containers: InventorySourceOutcome::Incomplete(
                IncompleteReason::UnrecognizedContainerMapping,
            ),
            processes: one(ResourceKind::Uid(1500), false),
            file_owners: InventorySourceOutcome::Incomplete(IncompleteReason::OfflineStorage),
        };
        let ExclusivityVerdict::Collision {
            collisions,
            unproven,
        } = judge_exclusivity(range(), &inv)
        else {
            panic!("碰撞與不完整並存時應為碰撞");
        };
        assert_eq!(collisions.len(), 3);
        assert_eq!(unproven.len(), 3);
    }

    #[test]
    fn incomplete_lists_all_reasons_without_collision() {
        let inv = InventoryFacts {
            nss: InventorySourceOutcome::Incomplete(IncompleteReason::Other("x".into())),
            install_records: empty(),
            containers: InventorySourceOutcome::Incomplete(IncompleteReason::OfflineStorage),
            processes: one(ResourceKind::Uid(5000), false),
            file_owners: empty(),
        };
        let ExclusivityVerdict::Unproven { unproven } = judge_exclusivity(range(), &inv) else {
            panic!("應為未證明");
        };
        assert_eq!(unproven.len(), 2);
    }
}
