//! 透過實際 health 命令確認各 repo 的刷新週期。只用合成的時間、monitor 與 forge。
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::time::Duration;
use thala_domain::release::RefreshKind;

fn setup() -> Site {
    let mut site = Site::new();
    let root = site._root.path();
    site.config.paths.monitor_endpoint = root.join("health.sock").to_string_lossy().into_owned();
    for (repo, period) in site.config.repos.iter_mut().zip([100, 200]) {
        let access = repo.forge.as_mut().unwrap();
        access.periodic_secs = period;
        access.hourly_request_limit = 100;
    }
    fs::write(
        Path::new(&site.config.paths.state_dir).join("daemon-ready.json"),
        b"{}",
    )
    .unwrap();
    let instance = fs::File::create(root.join("instance-id")).unwrap();
    instance
        .set_modified(SystemTime::now() - Duration::from_secs(1200))
        .unwrap();
    let db = site.connect();
    for kind in [
        RefreshKind::AgentDiscovery,
        RefreshKind::CredentialPoll,
        RefreshKind::DiskSample,
    ] {
        write::record_refresh_freshness(&db, kind, unix_now(), None).unwrap();
    }
    site
}

fn health(site: &Site, expected: u8) {
    let root = site._root.path();
    let file = root.join("health.json");
    fs::write(&file, serde_json::to_vec(&site.config).unwrap()).unwrap();
    let endpoint = &site.config.paths.monitor_endpoint;
    let listener = UnixListener::bind(endpoint).unwrap();
    let monitor = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        let reply = serde_json::json!({"status":{
            "claims": [], "degraded": false,
            "runtime": {"runtime_instance_id":null,"isolation":null,"agents":[],"skills":null,"tick":null}
        }});
        writeln!(stream, "{reply}").unwrap();
    });
    let mut stderr = Vec::new();
    let result = crate::cli::run_with_output(
        ["health".into()],
        Some(file.into_os_string()),
        BTreeMap::from([("THALA_RUN_DIR".into(), root.to_string_lossy().into_owned())]),
        &mut Vec::new(),
        &mut stderr,
    );
    assert_eq!(result, expected, "{}", String::from_utf8_lossy(&stderr));
    if expected == 2 {
        assert!(String::from_utf8_lossy(&stderr).contains("刷新逾期"));
    }
    monitor.join().unwrap();
    fs::remove_file(endpoint).unwrap();
}

#[test]
fn m7_repo_forge_health_survives_credential_failure_and_recovers_per_repo() {
    let site = setup();
    let db = site.connect();
    let calls = RefCell::new(Vec::new());
    let now = unix_now();
    // 尚未產生任何 forge 請求時沿用既有規則。
    health(&site, 0);
    for t in [now - 650, now - 400, now - 100, now] {
        serve(&db, &site.config, t, Some("example/beta"), &calls);
    }
    let pending = facts::load_forge_refresh_requests(&db, true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].key,
        ForgeObjectKey("provider:github".into()).for_repo("beta")
    );
    assert_eq!(calls.borrow().len(), 4);
    drop(db);
    health(&site, 2);
    serve(&site.connect(), &site.config, now, None, &calls);
    health(&site, 0);
}

#[test]
fn m7_repo_forge_health_uses_each_period_and_last_success_after_failed_fetch() {
    let mut site = setup();
    let db = site.connect();
    let calls = RefCell::new(Vec::new());
    let now = unix_now();
    serve(&db, &site.config, now - 450, None, &calls);
    serve(&db, &site.config, now - 200, Some("example/beta"), &calls);
    // beta 的 3 個週期共 600 秒，不能以 alpha 的 300 秒判為逾期。
    health(&site, 0);
    struct Port(bool);
    impl ForgePort for Port {
        fn fetch(
            &self,
            _: &ForgeObjectKey,
            _: Option<&str>,
        ) -> Result<ForgeFetchRecord, ForgeError> {
            if self.0 {
                return Err(ForgeError::Timeout);
            }
            Ok(ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: None,
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
                issue: None,
                rate_limited: false,
            })
        }
    }
    repos::service(
        &db,
        &site.config,
        || now - 100,
        |access| Ok(Port(access.repo_slug == "example/beta")),
    )
    .unwrap();
    health(&site, 0);
    // 縮短 beta 的週期，最近一次失敗不得讓 450 秒前的成功紀錄變新。
    site.config.repos[1].forge.as_mut().unwrap().periodic_secs = 100;
    health(&site, 2);
    serve(&db, &site.config, now, None, &calls);
    health(&site, 0);
}
