use std::collections::BTreeMap;

use thala_domain::authorization::AgentModel;
use thala_domain::ids::JobId;
use thala_domain::job::{
    InspectOutcome, JobIsolation, JobRef, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord,
};

fn main() {
    let arguments = std::env::args().collect::<Vec<_>>();
    if !(3..=5).contains(&arguments.len()) {
        eprintln!("usage: wp4a2-process-probe PID START_TIME [foreign|alive [RUNTIME_JSON]]");
        std::process::exit(2);
    }
    let pid = arguments[1]
        .parse::<u64>()
        .expect("PID must be an unsigned integer");
    let start_time = arguments[2]
        .parse::<u64>()
        .expect("old process start time must be an unsigned integer");
    let expected = match arguments.get(3).map(String::as_str) {
        None | Some("foreign") => InspectOutcome::ForeignProcess,
        Some("alive") => InspectOutcome::Alive,
        Some(other) => {
            eprintln!("unknown probe expectation {other}");
            std::process::exit(2);
        }
    };
    // C8C3 deliberately uses a synthetic old identity. C8B3/IMG10 must instead
    // inspect the launched wrapper's real identity, including its session and
    // nonce; a leased harness descendant is not a RuntimeRecord leader.
    let runtime = if let Some(path) = arguments.get(4) {
        let record: RuntimeRecord = thala_daemon::envelope_io::read_json(path)
            .expect("read the launched wrapper's runtime.json");
        if record.envelope.pid != pid || record.envelope.process_start_time != start_time {
            eprintln!("runtime.json does not match the launched wrapper PID and start time");
            std::process::exit(2);
        }
        record
    } else if expected == InspectOutcome::Alive {
        eprintln!("alive requires runtime.json with the launched wrapper identity");
        std::process::exit(2);
    } else {
        RuntimeRecord {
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
        }
    };
    let process_tree = thala_daemon::platform::unix::process_tree_port(BTreeMap::new());
    let outcome = thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime);
    if outcome != expected {
        eprintln!("expected {expected:?} from production process probe, got {outcome:?}");
        std::process::exit(1);
    }
    println!("product process probe: {outcome:?}");
}
