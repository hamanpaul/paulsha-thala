// 讀取執行緒本身的 CPU 時間，排除被其他工作搶占的時間。
fn cpu() -> u64 {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}
