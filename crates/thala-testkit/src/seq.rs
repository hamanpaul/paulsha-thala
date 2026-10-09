//! 測試用單調序號來源：取代時鐘，供 fixture 依序給出 `Seq`。

use thala_domain::ids::Seq;

/// 每次呼叫 [`CounterSeq::next_seq`] 遞增一次；第一個值為 `Seq(1)`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CounterSeq {
    last: u64,
}

impl CounterSeq {
    /// 建立從 `Seq(1)` 開始的序號來源。
    pub fn new() -> Self {
        Self::default()
    }

    /// 取得下一個序號（嚴格遞增）。
    pub fn next_seq(&mut self) -> Seq {
        self.last += 1;
        Seq(self.last)
    }

    /// 目前已發出的最後一個序號；尚未發出時為 `Seq(0)`。
    pub fn last(&self) -> Seq {
        Seq(self.last)
    }
}

#[cfg(test)]
mod tests {
    use super::CounterSeq;
    use thala_domain::ids::Seq;

    #[test]
    fn counter_seq_starts_at_one_and_is_strictly_increasing() {
        let mut seq = CounterSeq::new();
        assert_eq!(seq.last(), Seq(0));
        assert_eq!(seq.next_seq(), Seq(1));
        assert_eq!(seq.next_seq(), Seq(2));
        assert_eq!(seq.last(), Seq(2));
    }

    #[test]
    fn default_and_new_are_equivalent() {
        assert_eq!(CounterSeq::default(), CounterSeq::new());
    }
}
