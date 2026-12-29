use std::{collections::BTreeSet, hint::black_box, time::Instant};
use thala_domain::{persona::Persona, workflow::*};

fn workflow(count: usize, mut next: impl FnMut(usize) -> Option<usize>) -> Workflow {
    let name = |i| format!("p{i:04}");
    Workflow {
        kind: WorkflowKind::SatisfyUntilDone,
        version: 1,
        producers: (0..count)
            .map(|i| ProducerRole {
                name: name(i),
                persona: Persona::Builder,
                input: next(i).map_or(ProducerInput::Spec, |j| ProducerInput::CandidateOf(name(j))),
                output: ProducerOutput::Candidate,
            })
            .collect(),
        children: vec![],
        fan_in: FanIn::AllOf {
            of: BTreeSet::from([FanInSet::Producers]),
        },
        params: KindParams::SatisfyUntilDone {},
        bindings: vec![],
    }
}

fn main() {
    if std::env::args().nth(1).is_none() {
        // 每個位置可沒有下一個、指向這五個位置之一，或指向不存在的名稱。
        for mut code in 0..7usize.pow(5) {
            let value = workflow(5, |_| {
                let digit = code % 7;
                code /= 7;
                digit.checked_sub(1)
            });
            println!("[{:?}]", value.validate());
        }
        return;
    }
    for (mode, count, repeats) in [
        ("chain", 2, 20000),
        ("chain", 16, 4000),
        ("chain", 256, 16),
        ("chain", 1024, 1),
        ("join", 1024, 10),
        ("cycle", 1024, 10),
    ] {
        let value = workflow(count, |i| match mode {
            "join" => (i > 0).then_some(0),
            "cycle" if i + 1 == count => Some(count / 2),
            _ => (i + 1 < count).then_some(i + 1),
        });
        let start = Instant::now();
        for _ in 0..repeats {
            let _ = black_box(black_box(&value).validate());
        }
        let ns = start.elapsed().as_nanos();
        println!("{mode}-{count} {repeats} {ns} [{:?}]", value.validate());
    }
}
