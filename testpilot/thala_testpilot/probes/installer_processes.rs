use std::os::unix::fs::MetadataExt;
use std::time::Instant;
use thala_daemon::installer::cortex_disable_exec::{HostOpsPort, SystemHostOpsPort};
use thala_daemon::platform::unix::process_start_time;

fn cpu() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let pid = std::process::id();
    let ticks = process_start_time(pid).unwrap();
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let command = std::env::args().collect::<Vec<_>>().join(" ");
    let mut host = SystemHostOpsPort::new("unused", ".", vec![]);
    let mut seen = 0;
    let cpu_start = cpu();
    let start = Instant::now();
    for _ in 0..n {
        let records = host.processes().unwrap();
        let mut own = records.iter().filter(|p| p.pid == pid);
        let record = own.next().unwrap();
        assert!(own.next().is_none());
        assert_eq!((record.uid, record.started_ticks), (uid, ticks));
        assert_eq!(record.command_line, command.trim());
        seen += records.len();
    }
    // 只保留總筆數和計時，不輸出主機上其他程序的命令列。
    println!(
        "{n} {seen} {} {}",
        start.elapsed().as_nanos(),
        cpu() - cpu_start
    );
}
