//! 量測 Unix socket 上的分頁與同一連線多次分段讀寫。
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::{Duration, Instant};
use thala_domain::projection::{MonitorProtocolVersion, MonitorQuery, MonitorRequest};
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    let db = args[1].clone();
    let root = args[2].clone();
    let socket = format!("{root}/monitor");
    let endpoint = socket.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let h = std::thread::spawn(move || {
        thala_daemon::monitor::server::serve(&endpoint, &db, &root, &root, None, server_stop)
            .unwrap()
    });
    let start = Instant::now();
    let stream = loop {
        if let Ok(s) = UnixStream::connect(&socket) {
            break s;
        }
        assert!(start.elapsed() < Duration::from_secs(5) && !h.is_finished());
        std::thread::sleep(Duration::from_millis(2));
    };
    let limit = args[3].parse().unwrap();
    let before = args.get(6).map(|arg| serde_json::from_str(arg).unwrap());
    let loops = args[4].parse::<u32>().unwrap();
    let parts = args[5].parse::<usize>().unwrap();
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::RecentClosures { before, limit },
    };
    let mut data = serde_json::to_vec(&request).unwrap();
    data.push(b'\n');
    stream
        .set_read_timeout(Some(Duration::from_secs(240)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut received = Vec::new();
    let mut response = None;
    let now = Instant::now();
    for _ in 0..loops {
        for (idx, chunk) in data.chunks(data.len().div_ceil(parts)).enumerate() {
            // 分段傳送須保留原本的間隔。
            if idx > 0 {
                std::thread::sleep(Duration::from_micros(250));
            }
            reader.get_mut().write_all(chunk).unwrap();
        }
        received.clear();
        reader.read_until(b'\n', &mut received).unwrap();
        assert!(received.ends_with(b"\n") && received.len() <= 4 * 1024 * 1024);
        if let Some(previous) = &response {
            assert_eq!(previous, &received)
        } else {
            response = Some(received.clone())
        }
    }
    drop(reader);
    eprintln!("{} {}", now.elapsed().as_nanos(), received.len());

    std::io::stdout().write_all(&received).unwrap();
    stop.store(true, std::sync::atomic::Ordering::Release);
    h.join().unwrap();
}
