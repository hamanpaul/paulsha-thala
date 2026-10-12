use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thala_daemon::config::RuntimePaths;
use thala_domain::projection::{
    MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};

pub struct RunningMonitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
    endpoint: String,
}

impl RunningMonitor {
    pub fn start(paths: &RuntimePaths) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let endpoint = paths.monitor_endpoint.clone();
        let state_db = paths.state_db.clone();
        let state_dir = paths.state_dir.clone();
        let runtime_root = paths.runtime_root.clone();
        let thread = thread::spawn(move || {
            thala_daemon::monitor::server::serve_with_limits(
                &endpoint,
                &state_db,
                &state_dir,
                &runtime_root,
                None,
                server_stop,
                (
                    32,
                    Duration::from_secs(30),
                    Duration::from_secs(10),
                    4 * 1024 * 1024,
                    Duration::from_millis(200),
                ),
            )
        });
        let server = Self {
            stop,
            thread: Some(thread),
            endpoint: paths.monitor_endpoint.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match request(
                &server.endpoint,
                MonitorQuery::Events {
                    after: MonitorCursor(0),
                    limit: 0,
                },
            ) {
                Ok(_) => return server,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "monitor server startup failed: {error}"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

impl Drop for RunningMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = request(
            &self.endpoint,
            MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 0,
            },
        );
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn request(endpoint: &str, query: MonitorQuery) -> io::Result<MonitorReply> {
    thala_daemon::monitor::client::request(
        endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(1),
            query,
        },
    )
}
