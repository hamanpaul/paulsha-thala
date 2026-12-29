//! 只鎖測試暫存檔。其他檔案輪流上鎖及解鎖時，關注的檔案始終由本程序持有。
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Barrier,
};
use std::time::{Duration, Instant};
use thala_daemon::installer::{
    cortex_effects::ControlRef,
    cortex_writers::{detect_lock_writers, SystemProbePort, WriterProbePort},
};

// 只記讀取次數，鎖清單內容不離開被測函式。
#[derive(Default)]
struct Probe(Cell<usize>);

impl WriterProbePort for Probe {
    fn inode_of(&self, path: &Path) -> Result<Option<u64>, String> {
        SystemProbePort.inode_of(path)
    }
    fn proc_locks(&self) -> Result<String, String> {
        self.0.set(self.0.get() + 1);
        SystemProbePort.proc_locks()
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        SystemProbePort.list_pids()
    }
    fn cmdline(&self, pid: u32) -> Result<Option<Vec<u8>>, String> {
        SystemProbePort.cmdline(pid)
    }
    fn list_units(&self, user: bool) -> Result<String, String> {
        SystemProbePort.list_units(user)
    }
}

fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let path = root.join("jobs.json.transaction.lock");
    let held = File::create(&path).unwrap();
    let port = Probe::default();
    let probe = || {
        port.0.set(0);
        detect_lock_writers(&port, &root, &ControlRef::None).unwrap()
    };
    let expected = [format!(
        "lock:{} pid={}",
        path.display(),
        std::process::id()
    )];
    assert!(probe().is_empty());
    // 先有足夠的其他鎖讓清單跨頁。不要輸出主機的鎖或程序資訊。
    let mut unrelated = Vec::new();
    for n in 0..192 {
        let file = File::create(root.join(format!("other-{n}"))).unwrap();
        file.lock().unwrap();
        unrelated.push(file);
    }
    held.lock().unwrap();
    let fdinfo = format!("/proc/self/fdinfo/{}", held.as_raw_fd());
    let has_lock = || {
        fs::read_to_string(&fdinfo)
            .unwrap()
            .lines()
            .any(|line| line.starts_with("lock:") && line.contains("FLOCK"))
    };
    assert!(has_lock());
    let start = Arc::new(Barrier::new(2));
    let stop = Arc::new(AtomicBool::new(false));
    let worker = std::thread::spawn({
        let start = start.clone();
        let stop = stop.clone();
        move || {
            let mut cycles = 0;
            start.wait();
            let end = Instant::now() + Duration::from_secs(60);
            while !stop.load(Ordering::Relaxed) {
                assert!(Instant::now() < end, "鎖清單壓力期間未完成探測");
                for file in &unrelated[..96] {
                    file.unlock().unwrap();
                }
                for file in &unrelated[..96] {
                    file.lock().unwrap();
                }
                cycles += 1;
            }
            cycles
        }
    });
    let mut reads = BTreeMap::<usize, usize>::new();
    let mut missed_reads = BTreeMap::<usize, usize>::new();
    let mut missed = 0;
    let mut again = 0;
    let mut wrong = 0;
    start.wait();
    for _ in 0..512 {
        let result = probe();
        *reads.entry(port.0.get()).or_default() += 1;
        if result.is_empty() {
            *missed_reads.entry(port.0.get()).or_default() += 1;
            assert!(has_lock());
            missed += 1;
            if probe().is_empty() {
                again += 1;
            }
        } else if result != expected {
            wrong += 1;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let cycles = worker.join().unwrap();
    assert!(has_lock());
    held.unlock().unwrap();
    assert!(probe().is_empty());
    println!(
        "{}",
        serde_json::json!({"cycles":cycles,"checks":512,"missed":missed,"missed_again":again,"wrong":wrong,"reads":reads,"missed_reads":missed_reads})
    );
}
