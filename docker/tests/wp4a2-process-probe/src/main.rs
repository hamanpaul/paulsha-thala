use std::collections::BTreeMap;

use thala_domain::authorization::AgentModel;
use thala_domain::job::{
    InspectOutcome, JobIsolation, JobRef, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord,
};
use thala_domain::ids::JobId;

fn main() {
    let arguments = std::env::args().collect::<Vec<_>>();
    if arguments.len() != 3 {
        eprintln!("usage: wp4a2-process-probe PID OLD_START_TIME");
        std::process::exit(2);
    }
    let pid = arguments[1]
        .parse::<u64>()
        .expect("PID must be an unsigned integer");
    let start_time = arguments[2]
        .parse::<u64>()
        .expect("old process start time must be an unsigned integer");
    let runtime = RuntimeRecord {
        format_version: 1,
        job: JobRef {
            job: JobId("wp4a2-c8c3-probe".into()),
            attempt: 1,
        },
        envelope: RuntimeEnvelope {
            runtime_instance_id: "wp4a2-c8c3-old-instance".into(),
            pid,
            process_start_time: start_time,
            process_group_id: pid,
            nonce: "wp4a2-old-process-nonce".into(),
        },
        resolved_agent_model: AgentModel::local_gate(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: pid },
        isolation: JobIsolation::UidSeparated,
        launched_unix: 0,
    };
    let process_tree = thala_daemon::platform::unix::process_tree_port(BTreeMap::new());
    let outcome = thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime);
    if outcome != InspectOutcome::ForeignProcess {
        eprintln!("expected ForeignProcess from production process probe, got {outcome:?}");
        std::process::exit(1);
    }
    println!("F-C8C3 product process probe: {outcome:?}");
}
