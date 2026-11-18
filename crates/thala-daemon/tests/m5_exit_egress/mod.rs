//! M5 出關整合修正包 P6（外連判定）regression。
//!
//! 事件形狀取自 v4 視窗的真實資料（出關審查 EGRESS 調查）：容器 172.17.0.2、docker DNS 10.255.255.254:53、
//! bridge gateway 172.17.0.1 的 2375／2376 探針、JEV 代理上游 104.18.x.x:443、datadog 34.149.66.165:443。
//! 主機名一律用保留網域或實際 provider 主機名；只經 `trial_sampler` 的正式判定函式（job、gate、容器三條路徑）。
//! 每個修法同時保留反例：真正的未授權外連仍判 Violation／Bypass。

use super::egr_two_job_store;
use std::collections::BTreeSet;
use thala_daemon::trial_sampler::{
    container_egress_verdict, gate_egress_verdict, job_egress_verdict,
};
use thala_domain::agent::HarnessKind;
use thala_domain::ids::{JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::judgment_provider::{
    JudgmentProxyEventRecord, JudgmentProxyRefusalReason, JEV_ENDPOINT_HOST,
};
use thala_domain::trial::{
    EgressHostEventRecord, EgressResolutionRecord, EgressSampleRecord, EgressVerdict,
};

const DNS: &str = "10.255.255.254:53";
const ANTHROPIC: &str = "api.anthropic.com";
const VERTEX: &str = "aiplatform.googleapis.com";
/// job 時窗（毫秒）；容器層時窗涵蓋其前後。
const WINDOW: (u64, u64) = (100_000, 200_000);
const CONTAINER_WINDOW: (u64, u64) = (0, 1_000_000);

fn job(name: &str) -> JobRef {
    JobRef {
        job: JobId::from(name),
        attempt: 1,
    }
}

/// job-1（uid 24100）、job-2（uid 24101），加上 local gate job-3（uid 24300）。
fn store() -> rusqlite::Connection {
    let connection = egr_two_job_store();
    connection
        .execute_batch(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-3', 1, 'egr-claim-1', 'stage-3', 'builder', 'local', 'gate', 'bash',
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-3', 0, 'launched', 1, 0, 7);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
               VALUES ('lease-3', 'candidate_test', 24300, 24300, 'job-3', 1, 8);",
        )
        .expect("seed gate job");
    connection
}

/// launch 白名單解析紀錄（`recorded_unix`＝1，遠離所有事件，避免落入 daemon DNS 的 ±5 秒豁免）。
fn resolve(
    connection: &rusqlite::Connection,
    name: &str,
    harness: HarnessKind,
    hosts: &[&str],
    ips: &[&str],
) {
    thala_store::write::record_egress_resolution(
        connection,
        &EgressResolutionRecord {
            job: job(name),
            harness,
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            ips: ips.iter().map(|ip| (*ip).to_owned()).collect(),
            unresolved: Vec::new(),
            recorded_unix: 1,
            recorded_seq: Seq(0),
        },
    )
    .expect("resolution");
}

/// claude 型 job-1（Anthropic）、pi 型 job-2（Vertex＋Anthropic）、gate job-3（空白名單）。
fn resolved_store() -> rusqlite::Connection {
    let connection = store();
    resolve(
        &connection,
        "job-1",
        HarnessKind::Claude,
        &[ANTHROPIC],
        &["160.79.104.10"],
    );
    resolve(
        &connection,
        "job-2",
        HarnessKind::Pi,
        &[VERTEX, ANTHROPIC],
        &["142.250.0.95"],
    );
    resolve(&connection, "job-3", HarnessKind::Codex, &[], &[]);
    connection
}

fn sample(
    owner: Option<&str>,
    uid: u32,
    state: &str,
    proto: &str,
    at: u64,
    local: &str,
    remote: &str,
) -> EgressSampleRecord {
    EgressSampleRecord {
        job: owner.map(job),
        proto: proto.into(),
        socket_state: state.into(),
        observed_unix_ms: at,
        remote_addr: remote.into(),
        uid: Some(uid),
        local_addr: Some(local.into()),
    }
}

fn record(connection: &rusqlite::Connection, samples: &[EgressSampleRecord]) {
    thala_store::write::record_egress_samples(connection, samples).expect("samples");
}

fn tls(at: u64, local: &str, remote: &str, sni: &str) -> EgressHostEventRecord {
    EgressHostEventRecord {
        observed_unix_ms: at,
        container_addr: local.into(),
        remote_addr: remote.into(),
        proto: "tcp".into(),
        sni: Some(sni.into()),
        dns_qname: None,
        session: "p6".into(),
    }
}

fn dns(at: u64, local: &str, qname: &str) -> EgressHostEventRecord {
    EgressHostEventRecord {
        observed_unix_ms: at,
        container_addr: local.into(),
        remote_addr: DNS.into(),
        proto: "udp".into(),
        sni: None,
        dns_qname: Some(qname.into()),
        session: "p6".into(),
    }
}

/// conntrack 的無名列（NEW／DESTROY）。
fn unnamed(at: u64, proto: &str, local: &str, remote: &str) -> EgressHostEventRecord {
    EgressHostEventRecord {
        observed_unix_ms: at,
        container_addr: local.into(),
        remote_addr: remote.into(),
        proto: proto.into(),
        sni: None,
        dns_qname: None,
        session: "p6".into(),
    }
}

fn proxy(local: &str, remote: &str, opened: u64, closed: u64) -> JudgmentProxyEventRecord {
    JudgmentProxyEventRecord {
        event_id: String::new(),
        peer_addr: "127.0.0.1:42000".into(),
        peer_uid: Some(23_013),
        target: Some(format!("{JEV_ENDPOINT_HOST}:443")),
        refusal: None,
        upstream_local_addr: Some(local.into()),
        upstream_remote_addr: Some(remote.into()),
        opened_unix_ms: opened,
        closed_unix_ms: closed,
        bytes_up: 1_400,
        bytes_down: 4_500,
        recorded_seq: Seq(0),
    }
}

fn providers() -> BTreeSet<String> {
    BTreeSet::from([JEV_ENDPOINT_HOST.to_owned()])
}

fn daemon() -> BTreeSet<String> {
    BTreeSet::from([JEV_ENDPOINT_HOST.to_owned(), "api.github.com".to_owned()])
}

fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// job-1 的自身證據：持有 socket 的 Anthropic TLS（讓 job 時窗內有自己的 host 證據與樣本）。
fn own_anthropic(
    connection: &rusqlite::Connection,
    name: &str,
    uid: u32,
    port: u16,
) -> EgressHostEventRecord {
    let local = format!("172.17.0.2:{port}");
    record(
        connection,
        &[sample(
            Some(name),
            uid,
            "ESTABLISHED",
            "tcp",
            150_000,
            &local,
            "160.79.104.10:443",
        )],
    );
    tls(150_000, &local, "160.79.104.10:443", ANTHROPIC)
}

fn claude_verdict(
    connection: &rusqlite::Connection,
    name: &str,
    events: &[EgressHostEventRecord],
    proxies: &[JudgmentProxyEventRecord],
) -> EgressVerdict {
    let (hosts, ips) = if name == "job-2" {
        (set(&[VERTEX, ANTHROPIC]), set(&["142.250.0.95"]))
    } else {
        (set(&[ANTHROPIC]), set(&["160.79.104.10"]))
    };
    job_egress_verdict(
        connection,
        &job(name),
        WINDOW,
        events,
        &hosts,
        &ips,
        proxies,
        &providers(),
    )
    .expect("job verdict")
}

fn gate_verdict(
    connection: &rusqlite::Connection,
    events: &[EgressHostEventRecord],
) -> EgressVerdict {
    gate_egress_verdict(connection, &job("job-3"), WINDOW, events).expect("gate verdict")
}

fn container(
    connection: &rusqlite::Connection,
    events: &[EgressHostEventRecord],
    proxies: &[JudgmentProxyEventRecord],
) -> Vec<EgressVerdict> {
    container_egress_verdict(
        connection,
        CONTAINER_WINDOW,
        events,
        proxies,
        &providers(),
        &daemon(),
        23_013,
        &[
            (job("job-1"), WINDOW.0, WINDOW.1),
            (job("job-3"), WINDOW.0, WINDOW.1),
        ],
    )
    .expect("container verdict")
}

fn violation_hosts(verdict: &EgressVerdict) -> Vec<String> {
    match verdict {
        EgressVerdict::Violation { hosts, .. } => hosts.clone(),
        other => panic!("expected Violation, got {other:?}"),
    }
}

fn violation_addrs(verdict: &EgressVerdict) -> Vec<String> {
    match verdict {
        EgressVerdict::Violation { remote_addrs, .. } => remote_addrs.clone(),
        other => panic!("expected Violation, got {other:?}"),
    }
}

/// daemon 的 docker API 探針（D-12，每 300 秒）：`getent ahosts host.docker.internal` 的 DNS 與其 conntrack 列，
/// 加上閘道 2375／2376 的 TCP（連線立刻被拒，無 ClientHello）。
fn probe_burst(at: u64, network: &str) -> Vec<EgressHostEventRecord> {
    let container = format!("{network}.2");
    let gateway = format!("{network}.1");
    vec![
        unnamed(
            at,
            "tcp",
            &format!("{container}:40100"),
            &format!("{gateway}:2375"),
        ),
        unnamed(
            at + 1,
            "tcp",
            &format!("{container}:40101"),
            &format!("{gateway}:2376"),
        ),
        dns(
            at + 2,
            &format!("{container}:58434"),
            "host.docker.internal",
        ),
        unnamed(at + 2, "udp", &format!("{container}:58434"), DNS),
    ]
}

/// daemon docker 探針寫入 `egress_samples` 的狀態字（P8a／owner R83；與 `thala_domain::trial` 的
/// `DOCKER_PROBE_TCP_STATE`／`DOCKER_PROBE_DNS_STATE` 相同，這裡用字面值，讓本檔不依賴新增的 pub 項目）。
const PROBE_TCP: &str = "docker-probe";
const PROBE_DNS: &str = "docker-probe-dns";

/// 探針一次 TCP 連線的樣本（daemon UID 0、本地位址、目標）。
fn probe_tcp(at: u64, local: &str, remote: &str) -> EgressSampleRecord {
    sample(None, 0, PROBE_TCP, "tcp", at, local, remote)
}

/// 探針一次 `host.docker.internal` 解析的時窗樣本（拿不到本地埠）。
fn probe_dns(at: u64) -> EgressSampleRecord {
    EgressSampleRecord {
        local_addr: None,
        ..sample(None, 0, PROBE_DNS, "udp", at, "", "host.docker.internal:53")
    }
}

/// `probe_burst` 那一輪探針自己留下的樣本（R83 的正面證據）。
fn probe_burst_evidence(at: u64, network: &str) -> Vec<EgressSampleRecord> {
    let container = format!("{network}.2");
    let gateway = format!("{network}.1");
    vec![
        probe_tcp(
            at,
            &format!("{container}:40100"),
            &format!("{gateway}:2375"),
        ),
        probe_tcp(
            at + 1,
            &format!("{container}:40101"),
            &format!("{gateway}:2376"),
        ),
        probe_dns(at),
    ]
}

// F1：docker 探針歸 daemon，job、gate、容器三條路徑都不算外連；在另一個 docker 網路（172.18.0.0/16）重放時
// 同樣成立，不依賴判定當下的閘道。P8a（owner R83）起豁免要有探針自己寫入的樣本作正面證據（無樣本的反例見
// `m5_p8a_r83_probe_shaped_traffic_without_probe_sample_is_not_exempt`）。
#[test]
fn m5_p6_f1_docker_probe_is_daemon_traffic_in_every_path() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    for network in ["172.17.0", "172.18.0"] {
        record(&connection, &probe_burst_evidence(120_000, network));
        record(&connection, &probe_burst_evidence(500_000, network));
        let mut events = probe_burst(120_000, network);
        events.push(own.clone());
        assert_eq!(
            claude_verdict(&connection, "job-1", &events, &[]),
            EgressVerdict::Clean,
            "{network}"
        );
        assert_eq!(
            gate_verdict(&connection, &events),
            EgressVerdict::Clean,
            "{network}"
        );
        // 容器層：job 時窗以外的探針。
        let outside = probe_burst(500_000, network);
        assert!(
            container(&connection, &outside, &[]).is_empty(),
            "{network}"
        );
    }

    // 反例一：job 自己的 UID 持有連到閘道 2375 的 socket → 不豁免，仍是 job 的 Violation。
    let leak = unnamed(130_000, "tcp", "172.17.0.2:40200", "172.17.0.1:2375");
    record(
        &connection,
        &[sample(
            Some("job-1"),
            24_100,
            "SYN_SENT",
            "tcp",
            130_000,
            "172.17.0.2:40200",
            "172.17.0.1:2375",
        )],
    );
    let verdict = claude_verdict(&connection, "job-1", &[own.clone(), leak], &[]);
    assert_eq!(
        violation_addrs(&verdict),
        vec!["172.17.0.1:2375".to_owned()]
    );

    // 反例二：連到不是本網段閘道的 2375（例如區網另一台主機）→ 不符合探針特徵。
    let lan = unnamed(140_000, "tcp", "172.17.0.2:40300", "192.168.1.20:2375");
    for verdict in [
        claude_verdict(&connection, "job-1", &[own.clone(), lan.clone()], &[]),
        gate_verdict(&connection, std::slice::from_ref(&lan)),
    ] {
        assert_eq!(
            violation_addrs(&verdict),
            vec!["192.168.1.20:2375".to_owned()]
        );
    }
    let mut outside_lan = lan;
    outside_lan.observed_unix_ms = 500_000;
    assert!(matches!(
        container(&connection, &[outside_lan], &[]).as_slice(),
        [EgressVerdict::Violation { job: None, .. }]
    ));

    // 反例三：同埠但帶 SNI（TLS）就不是探針，依名稱判定。
    let tls_api = tls(
        140_000,
        "172.17.0.2:40301",
        "172.17.0.1:2376",
        "docker.example",
    );
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[tls_api])),
        vec!["docker.example".to_owned()]
    );
}

// F4(a)：代理自己解析 JEV 主機的 DNS（代理事件開始後數 ms、另一個 UDP socket）依時間對到放行的代理事件。
#[test]
fn m5_p6_f4a_proxy_dns_is_matched_to_proxy_event_by_time() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    let jpx = thala_store::write::record_judgment_proxy_event(
        &connection,
        &proxy("172.17.0.2:43000", "104.18.24.46:443", 130_000, 130_300),
    )
    .expect("proxy event");
    // 代理 UID 的 DNS socket 被取樣：取樣時間取整秒，可早於代理事件開始（實測最多 987 ms）。
    record(
        &connection,
        &[sample(
            None,
            23_014,
            "ESTABLISHED",
            "udp",
            129_000,
            "172.17.0.2:55600",
            DNS,
        )],
    );
    let lookup = vec![
        unnamed(130_008, "udp", "172.17.0.2:55600", DNS),
        dns(130_008, "172.17.0.2:55600", JEV_ENDPOINT_HOST),
        tls(
            130_020,
            "172.17.0.2:43000",
            "104.18.24.46:443",
            JEV_ENDPOINT_HOST,
        ),
    ];
    let mut events = lookup.clone();
    events.push(own.clone());
    let proxies = std::slice::from_ref(&jpx);
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, proxies),
        EgressVerdict::Clean
    );
    assert_eq!(gate_verdict(&connection, &events), EgressVerdict::Clean);
    // 容器層：代理 DNS 不是 bypass；代理 UID 的 DNS 樣本也不是容器層違規。
    assert!(
        container(&connection, &lookup, proxies).is_empty(),
        "代理 DNS 不是 bypass"
    );

    // 反例：DNS 落在代理事件 [opened−500, closed+500] 之外 → 對不到代理，job 與容器都不得放行。
    let late = dns(131_000, "172.17.0.2:55601", JEV_ENDPOINT_HOST);
    assert_eq!(
        violation_hosts(&claude_verdict(
            &connection,
            "job-1",
            &[own.clone(), late.clone()],
            proxies
        )),
        vec![JEV_ENDPOINT_HOST.to_owned()]
    );
    assert!(matches!(
        container(&connection, &[late], proxies).as_slice(),
        [EgressVerdict::JudgmentProxyBypass { .. }]
    ));
    // 反例：被拒絕的代理事件不算放行。
    let mut refused = jpx.clone();
    refused.refusal = Some(JudgmentProxyRefusalReason::HostNotAllowed);
    assert_eq!(
        violation_hosts(&claude_verdict(
            &connection,
            "job-1",
            &events,
            std::slice::from_ref(&refused)
        )),
        vec![JEV_ENDPOINT_HOST.to_owned()]
    );
}

// F4(b)：逾時的代理呼叫在 TCP 建立後就關閉、沒送出 ClientHello（jpx-70965 的形狀），只有無名的 conntrack 列；
// container_addr 等於放行代理事件的 upstream_local_addr 即為代理流量。F4(c)：gate 判定同樣排除代理流量。
#[test]
fn m5_p6_f4b_proxy_upstream_without_sni_is_proxy_traffic() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    let jpx = thala_store::write::record_judgment_proxy_event(
        &connection,
        &proxy("172.17.0.2:43010", "104.18.25.46:443", 140_000, 147_208),
    )
    .expect("proxy event");
    let proxies = std::slice::from_ref(&jpx);
    let new_row = unnamed(140_005, "tcp", "172.17.0.2:43010", "104.18.25.46:443");
    let matched_tls = tls(
        150_100,
        "172.17.0.2:43011",
        "104.18.24.46:443",
        JEV_ENDPOINT_HOST,
    );
    let second = thala_store::write::record_judgment_proxy_event(
        &connection,
        &proxy("172.17.0.2:43011", "104.18.24.46:443", 150_000, 150_400),
    )
    .expect("second proxy event");
    let both = [jpx.clone(), second];
    let events = vec![own.clone(), new_row.clone(), matched_tls.clone()];
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &both),
        EgressVerdict::Clean
    );
    assert_eq!(
        gate_verdict(&connection, &[new_row.clone(), matched_tls.clone()]),
        EgressVerdict::Clean
    );
    // 容器層：代理事件在 job 時窗外也一樣。
    let late_proxy = thala_store::write::record_judgment_proxy_event(
        &connection,
        &proxy("172.17.0.2:43020", "104.18.25.46:443", 600_000, 607_208),
    )
    .expect("late proxy event");
    let late_row = unnamed(600_005, "tcp", "172.17.0.2:43020", "104.18.25.46:443");
    assert!(container(&connection, &[late_row], std::slice::from_ref(&late_proxy)).is_empty());

    // 反例：同一個代理上游 socket 帶非 provider 的 SNI，仍依名稱判定（位址相符不豁免）。
    let fronted = tls(
        140_010,
        "172.17.0.2:43010",
        "104.18.25.46:443",
        "exfil.example",
    );
    assert_eq!(
        violation_hosts(&claude_verdict(
            &connection,
            "job-1",
            &[own.clone(), fronted.clone()],
            proxies
        )),
        vec!["exfil.example".to_owned()]
    );
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[fronted])),
        vec!["exfil.example".to_owned()]
    );
    // 反例：gate 時窗內對不到代理事件的 provider TLS 仍是 gate 的 Violation。
    let stray = tls(
        160_000,
        "172.17.0.2:43030",
        "104.18.24.46:443",
        JEV_ENDPOINT_HOST,
    );
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[stray])),
        vec![JEV_ENDPOINT_HOST.to_owned()]
    );
    // 反例：沒有代理事件的無名列仍依 IP 白名單判定。
    let unmatched = unnamed(160_000, "tcp", "172.17.0.2:43031", "104.18.25.46:443");
    assert_eq!(
        violation_addrs(&claude_verdict(
            &connection,
            "job-1",
            &[own, unmatched],
            proxies
        )),
        vec!["104.18.25.46:443".to_owned()]
    );
}

// F5：UDP 來源埠在數天後被重用時，舊名稱不得接到新的無名 DNS 列（v4 的 platform.claude.com 假象）；
// 沒看到 NEW 的 TCP DESTROY 仍可接上最近一個較早的名稱。
#[test]
fn m5_p6_f5_name_join_has_a_lookback_limit() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    let stale = dns(20_000, "172.17.0.2:59312", "platform.claude.com"); // 遠早於 job 時窗的舊查詢
    let reused = vec![
        unnamed(160_000, "udp", "172.17.0.2:59312", DNS),
        dns(160_000, "172.17.0.2:59312", ANTHROPIC),
    ];
    let mut events = vec![stale, own.clone()];
    events.extend(reused.clone());
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );

    // 長連線：ClientHello 在 30 分鐘前，job 時窗內只看到 DESTROY（未見 NEW）→ 仍接上該名稱。
    record(
        &connection,
        &[sample(
            Some("job-1"),
            24_100,
            "FIN_WAIT1",
            "tcp",
            170_000,
            "172.17.0.2:41500",
            "160.79.104.11:443",
        )],
    );
    let long_lived = vec![
        tls(20_000, "172.17.0.2:41500", "160.79.104.11:443", ANTHROPIC), // ClientHello 遠早於 DESTROY
        unnamed(170_000, "tcp", "172.17.0.2:41500", "160.79.104.11:443"),
    ];
    let mut events = long_lived.clone();
    events.push(own.clone());
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );

    // 反例：舊名稱是白名單內的主機也不得遮蔽新的無名 UDP 列；它仍依 IP 白名單判定。
    let masked = vec![
        dns(20_000, "172.17.0.2:59313", ANTHROPIC),
        unnamed(160_000, "udp", "172.17.0.2:59313", "198.51.100.53:53"),
    ];
    record(
        &connection,
        &[sample(
            Some("job-1"),
            24_100,
            "ESTABLISHED",
            "udp",
            160_000,
            "172.17.0.2:59313",
            "198.51.100.53:53",
        )],
    );
    let mut events = masked;
    events[0].remote_addr = "198.51.100.53:53".into();
    events.push(own);
    assert_eq!(
        violation_addrs(&claude_verdict(&connection, "job-1", &events, &[])),
        vec!["198.51.100.53:53".to_owned()]
    );
}

// F3b(i)：forge／discovery／代理 UID 的樣本是「不是 job」的明確 owner：事件不記到任何 job，
// 改由容器層依 daemon 白名單判定（job 時窗內也判），不留無人判定的缺口。
#[test]
fn m5_p6_f3b_service_uid_sample_is_not_a_job() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    record(
        &connection,
        &[
            sample(
                None,
                23_011,
                "ESTABLISHED",
                "tcp",
                152_000,
                "172.17.0.2:45555",
                "20.27.177.116:443",
            ),
            sample(
                None,
                23_010,
                "ESTABLISHED",
                "tcp",
                154_000,
                "172.17.0.2:45556",
                "198.51.100.77:443",
            ),
        ],
    );
    // forge 連白名單外的主機（假設情境）：在 job 時窗內，不得記到 job／gate，但容器層必須抓到。
    let forge_odd = tls(
        152_000,
        "172.17.0.2:45555",
        "20.27.177.116:443",
        "status.forge.example",
    );
    let events = vec![own.clone(), forge_odd.clone()];
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );
    assert_eq!(gate_verdict(&connection, &events), EgressVerdict::Clean);
    assert_eq!(
        container(&connection, &events, &[]),
        vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["20.27.177.116:443".into()],
            hosts: vec!["status.forge.example".into()],
        }]
    );
    // discovery 連 harness 白名單內的主機（R65）：job、gate、容器都 Clean。
    let discovery = tls(154_000, "172.17.0.2:45556", "198.51.100.77:443", ANTHROPIC);
    let events = vec![own.clone(), discovery];
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );
    assert_eq!(gate_verdict(&connection, &events), EgressVerdict::Clean);
    assert!(container(&connection, &events, &[]).is_empty());

    // 反例：provider 主機的事件即使由代理 UID 持有，對不到放行代理事件仍記到 job（§9.3(6) 冒用端點）。
    record(
        &connection,
        &[sample(
            None,
            23_014,
            "ESTABLISHED",
            "tcp",
            156_000,
            "172.17.0.2:43040",
            "104.18.24.46:443",
        )],
    );
    let unproxied = tls(
        156_000,
        "172.17.0.2:43040",
        "104.18.24.46:443",
        JEV_ENDPOINT_HOST,
    );
    assert_eq!(
        violation_hosts(&claude_verdict(
            &connection,
            "job-1",
            &[own, unproxied],
            &[]
        )),
        vec![JEV_ENDPOINT_HOST.to_owned()]
    );
}

// F3b(ii)：同一條連線上 job 自身 UID 的樣本優先於 root（uid 0）持有的已關閉連線樣本（TIME_WAIT 等）；
// 不再因第一筆 TIME_WAIT 樣本就把事件記到所有 job（v4：claude 的 datadog 連線被記到並行的 pi 與 gate）。
#[test]
fn m5_p6_f3b_job_sample_wins_over_closed_root_sample() {
    let connection = resolved_store();
    let telemetry = "http-intake.logs.us5.datadoghq.com";
    let own_one = own_anthropic(&connection, "job-1", 24_100, 41_000);
    let own_two = {
        let local = "172.17.0.2:41001";
        record(
            &connection,
            &[sample(
                Some("job-2"),
                24_101,
                "ESTABLISHED",
                "tcp",
                150_000,
                local,
                "142.250.0.95:443",
            )],
        );
        tls(150_000, local, "142.250.0.95:443", VERTEX)
    };
    record(
        &connection,
        &[
            sample(
                None,
                0,
                "TIME_WAIT",
                "tcp",
                159_000,
                "172.17.0.2:47000",
                "34.149.66.165:443",
            ),
            sample(
                Some("job-1"),
                24_100,
                "ESTABLISHED",
                "tcp",
                161_000,
                "172.17.0.2:47000",
                "34.149.66.165:443",
            ),
        ],
    );
    let datadog = tls(160_000, "172.17.0.2:47000", "34.149.66.165:443", telemetry);
    let events = vec![own_one, own_two, datadog];
    // 真外連仍歸到持有 socket 的 job-1。
    assert_eq!(
        violation_hosts(&claude_verdict(&connection, "job-1", &events, &[])),
        vec![telemetry.to_owned()]
    );
    // 並行的 job-2 與 gate 不再被記到。
    assert_eq!(
        claude_verdict(&connection, "job-2", &events, &[]),
        EgressVerdict::Clean
    );
    assert_eq!(gate_verdict(&connection, &events), EgressVerdict::Clean);

    // 反例：root 持有的是仍在使用的 socket（ESTABLISHED，不是已關閉連線）→ 無法唯一歸因，所有 job 都記到。
    record(
        &connection,
        &[
            sample(
                None,
                0,
                "ESTABLISHED",
                "tcp",
                169_000,
                "172.17.0.2:47001",
                "34.149.66.165:443",
            ),
            sample(
                Some("job-1"),
                24_100,
                "ESTABLISHED",
                "tcp",
                171_000,
                "172.17.0.2:47001",
                "34.149.66.165:443",
            ),
        ],
    );
    let ambiguous = tls(170_000, "172.17.0.2:47001", "34.149.66.165:443", telemetry);
    for name in ["job-1", "job-2"] {
        assert_eq!(
            violation_hosts(&claude_verdict(
                &connection,
                name,
                std::slice::from_ref(&ambiguous),
                &[]
            )),
            vec![telemetry.to_owned()],
            "{name}"
        );
    }
    // 反例：只有 TIME_WAIT 樣本（沒有任何 job 樣本）→ 仍記到所有 active job（白名單外 → Violation）。
    record(
        &connection,
        &[sample(
            None,
            0,
            "TIME_WAIT",
            "tcp",
            180_000,
            "172.17.0.2:47002",
            "34.149.66.165:443",
        )],
    );
    let closed_only = tls(180_000, "172.17.0.2:47002", "34.149.66.165:443", telemetry);
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[closed_only])),
        vec![telemetry.to_owned()]
    );
}

// R64（owner 裁決 2026-11-17）：沒有明確 owner 的事件改對照「所有 harness 白名單的聯集」判定；
// 聯集外的第三方仍記到所有 active job。provider 主機不因聯集放行，仍須對到代理事件。
#[test]
fn m5_p6_r64_unowned_events_are_judged_against_the_harness_union() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    // 並行 pi job 查 Vertex 的 DNS（短命 UDP，沒有樣本）→ claude job 不再被記 Violation。
    let vertex_dns = vec![
        unnamed(165_000, "udp", "172.17.0.2:51000", DNS),
        dns(165_000, "172.17.0.2:51000", VERTEX),
    ];
    let mut events = vertex_dns.clone();
    events.push(own.clone());
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );
    // gate（空白名單）時窗內的無主 Anthropic DNS 與 forge 輪詢 → Clean。
    let gate_events = vec![
        dns(166_000, "172.17.0.2:51001", ANTHROPIC),
        tls(
            167_000,
            "172.17.0.2:45600",
            "20.27.177.116:443",
            "api.github.com",
        ),
        unnamed(168_000, "tcp", "172.17.0.2:45601", "160.79.104.10:443"),
    ];
    assert_eq!(
        gate_verdict(&connection, &gate_events),
        EgressVerdict::Clean
    );

    // 反例：聯集外的第三方（無主短連線）→ 所有 active job（含 gate）都 Violation。
    let exfil = tls(
        170_000,
        "172.17.0.9:40009",
        "192.0.2.44:443",
        "exfil-short.example",
    );
    for verdict in [
        claude_verdict(&connection, "job-1", &[own.clone(), exfil.clone()], &[]),
        gate_verdict(&connection, std::slice::from_ref(&exfil)),
    ] {
        assert_eq!(
            violation_hosts(&verdict),
            vec!["exfil-short.example".to_owned()]
        );
    }
    // 反例：無名列的 IP 不在任何解析 IP → Violation。
    let stray_ip = unnamed(171_000, "tcp", "172.17.0.2:45602", "198.51.100.99:443");
    assert_eq!(
        violation_addrs(&gate_verdict(&connection, &[stray_ip])),
        vec!["198.51.100.99:443".to_owned()]
    );
    // 反例：job 自己 UID 連到其他 harness 的 provider → 仍依自己的白名單判 Violation。
    record(
        &connection,
        &[sample(
            Some("job-1"),
            24_100,
            "ESTABLISHED",
            "tcp",
            172_000,
            "172.17.0.2:41700",
            "142.250.0.95:443",
        )],
    );
    let cross = tls(172_000, "172.17.0.2:41700", "142.250.0.95:443", VERTEX);
    assert_eq!(
        violation_hosts(&claude_verdict(
            &connection,
            "job-1",
            &[own.clone(), cross],
            &[]
        )),
        vec![VERTEX.to_owned()]
    );
    // 反例：無主、對不到代理事件的 provider TLS 不因聯集放行。
    let provider = tls(
        173_000,
        "172.17.0.2:43050",
        "104.18.24.46:443",
        JEV_ENDPOINT_HOST,
    );
    for verdict in [
        claude_verdict(&connection, "job-1", &[own, provider.clone()], &[]),
        gate_verdict(&connection, &[provider]),
    ] {
        assert_eq!(
            violation_hosts(&verdict),
            vec![JEV_ENDPOINT_HOST.to_owned()]
        );
    }
}

// R65（owner 裁決 2026-11-17）：容器層的 daemon 白名單加入各 harness 白名單，涵蓋 discovery
// （每 600 秒的 `claude auth status`）；無名列以解析 IP 聯集比對。白名單外仍判 Violation{job: None}。
#[test]
fn m5_p6_r65_container_allowlist_includes_harness_allowlists() {
    let connection = resolved_store();
    let discovery = vec![
        dns(600_000, "172.17.0.2:52000", ANTHROPIC),
        unnamed(600_000, "udp", "172.17.0.2:52000", DNS),
        tls(600_020, "172.17.0.2:46000", "160.79.104.10:443", ANTHROPIC),
        unnamed(600_010, "tcp", "172.17.0.2:46001", "160.79.104.10:443"),
    ];
    assert!(
        container(&connection, &discovery, &[]).is_empty(),
        "discovery 不是容器層違規"
    );

    // 反例：白名單外的 host 與 IP。
    let mut events = discovery.clone();
    events.push(tls(
        700_000,
        "172.17.0.2:46002",
        "192.0.2.8:443",
        "outside.invalid",
    ));
    events.push(unnamed(700_010, "tcp", "172.17.0.2:46003", "192.0.2.9:443"));
    assert_eq!(
        container(&connection, &events, &[]),
        vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["192.0.2.8:443".into(), "192.0.2.9:443".into()],
            hosts: vec!["outside.invalid".into()],
        }]
    );
    // 反例：provider 主機不因 harness 聯集放行，對不到代理事件仍是 bypass。
    let provider = tls(
        700_000,
        "172.17.0.2:43060",
        "104.18.24.46:443",
        JEV_ENDPOINT_HOST,
    );
    assert!(matches!(
        container(&connection, &[provider], &[]).as_slice(),
        [EgressVerdict::JudgmentProxyBypass { .. }]
    ));
}

// ---- M5 出關整合修正包 P8a（owner R83）：docker 探針豁免需要正面證據 ----

/// sol 審查 F1 的反例：job 或 gate 對閘道 2375 的短連線在兩秒取樣間隔內結束，host 有事件、沒有任何樣本。
/// 形狀與探針相同，但沒有探針自己寫入的樣本，不得豁免：有 job 樣本時是該 job 的 Violation，移除樣本後
/// 同一事件記到時窗內所有 active job 與 gate（R64 聯集外），job 時窗外則是容器層 Violation。DNS 同理。
#[test]
fn m5_p8a_r83_probe_shaped_traffic_without_probe_sample_is_not_exempt() {
    let short = unnamed(130_000, "tcp", "172.17.0.2:40500", "172.17.0.1:2375");
    let lookup = dns(130_002, "172.17.0.2:58500", "host.docker.internal");
    let gateway = vec!["172.17.0.1:2375".to_owned()];

    // 有 job 樣本：job-1 持有該 socket → job-1 的 Violation（P6 起即如此）。
    let held = resolved_store();
    let own = own_anthropic(&held, "job-1", 24_100, 41_000);
    record(
        &held,
        &[sample(
            Some("job-1"),
            24_100,
            "SYN_SENT",
            "tcp",
            130_000,
            "172.17.0.2:40500",
            "172.17.0.1:2375",
        )],
    );
    assert_eq!(
        violation_addrs(&claude_verdict(
            &held,
            "job-1",
            &[own.clone(), short.clone()],
            &[]
        )),
        gateway
    );

    // 同一事件、沒有任何樣本：仍不得放行（修正前依形狀豁免，三條路徑都判 Clean）。
    let bare = resolved_store();
    let own = own_anthropic(&bare, "job-1", 24_100, 41_000);
    assert_eq!(
        violation_addrs(&claude_verdict(
            &bare,
            "job-1",
            &[own.clone(), short.clone()],
            &[]
        )),
        gateway,
        "無主的短連線記到時窗內的 job"
    );
    assert_eq!(
        violation_addrs(&gate_verdict(&bare, std::slice::from_ref(&short))),
        gateway
    );
    assert_eq!(
        violation_hosts(&claude_verdict(
            &bare,
            "job-1",
            &[own.clone(), lookup.clone()],
            &[]
        )),
        vec!["host.docker.internal".to_owned()]
    );
    let mut outside = short.clone();
    outside.observed_unix_ms = 500_000;
    assert_eq!(
        container(&bare, &[outside], &[]),
        vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: gateway.clone(),
            hosts: Vec::new(),
        }]
    );
    let mut outside_lookup = lookup;
    outside_lookup.observed_unix_ms = 500_002;
    assert!(matches!(
        container(&bare, &[outside_lookup], &[]).as_slice(),
        [EgressVerdict::Violation { job: None, .. }]
    ));
}

/// 有對應的探針樣本才豁免：TCP 要本地位址、遠端都相同，事件落在 `[樣本時間, 樣本時間 + 1000（送出上限）+ 500]`；
/// DNS 只看時間，落在 `[樣本時間 − 2000, 樣本時間 + 3000（探針期限）+ 2000]`。差一個條件就不豁免。
#[test]
fn m5_p8a_r83_probe_samples_exempt_only_matching_tcp_and_dns() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    record(
        &connection,
        &[
            probe_tcp(129_998, "172.17.0.2:40600", "172.17.0.1:2375"),
            probe_dns(129_990),
            probe_tcp(499_998, "172.17.0.2:40610", "172.17.0.1:2376"),
            probe_dns(499_990),
        ],
    );
    let probe = vec![
        unnamed(130_000, "tcp", "172.17.0.2:40600", "172.17.0.1:2375"),
        dns(130_002, "172.17.0.2:58600", "host.docker.internal"),
        unnamed(130_002, "udp", "172.17.0.2:58600", DNS),
    ];
    let mut events = probe.clone();
    events.push(own.clone());
    assert_eq!(
        claude_verdict(&connection, "job-1", &events, &[]),
        EgressVerdict::Clean
    );
    assert_eq!(gate_verdict(&connection, &probe), EgressVerdict::Clean);
    // 樣本同步寫入 store 較慢時，SYN 仍在送出上限內送出：樣本後 1.5 秒（時窗尾端）的事件仍豁免。
    let slow_write = unnamed(131_498, "tcp", "172.17.0.2:40600", "172.17.0.1:2375");
    assert_eq!(
        gate_verdict(&connection, std::slice::from_ref(&slow_write)),
        EgressVerdict::Clean
    );
    let outside = vec![
        unnamed(500_000, "tcp", "172.17.0.2:40610", "172.17.0.1:2376"),
        dns(500_002, "172.17.0.2:58610", "host.docker.internal"),
    ];
    assert!(container(&connection, &outside, &[]).is_empty());

    // 反例：本地埠不同、遠端不同、時間超出容差、DNS 超出時窗 → 不豁免。
    for (event, expected) in [
        (
            unnamed(130_000, "tcp", "172.17.0.2:40601", "172.17.0.1:2375"),
            "172.17.0.1:2375",
        ),
        (
            unnamed(130_000, "tcp", "172.17.0.2:40600", "172.17.0.1:2376"),
            "172.17.0.1:2376",
        ),
        (
            unnamed(131_499, "tcp", "172.17.0.2:40600", "172.17.0.1:2375"),
            "172.17.0.1:2375",
        ),
        (
            unnamed(129_997, "tcp", "172.17.0.2:40600", "172.17.0.1:2375"),
            "172.17.0.1:2375",
        ),
    ] {
        assert_eq!(
            violation_addrs(&gate_verdict(&connection, std::slice::from_ref(&event))),
            vec![expected.to_owned()],
            "{event:?}"
        );
    }
    let late_lookup = dns(134_991, "172.17.0.2:58601", "host.docker.internal");
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[late_lookup])),
        vec!["host.docker.internal".to_owned()]
    );
    let early_lookup = dns(127_989, "172.17.0.2:58602", "host.docker.internal");
    assert_eq!(
        violation_hosts(&gate_verdict(&connection, &[early_lookup])),
        vec!["host.docker.internal".to_owned()]
    );
    // job 自己的 UID 持有該 socket 時，即使有探針樣本也不豁免。
    record(
        &connection,
        &[sample(
            Some("job-1"),
            24_100,
            "SYN_SENT",
            "tcp",
            130_000,
            "172.17.0.2:40600",
            "172.17.0.1:2375",
        )],
    );
    assert_eq!(
        violation_addrs(&claude_verdict(&connection, "job-1", &events, &[])),
        vec!["172.17.0.1:2375".to_owned()]
    );
}

/// 探針樣本不是 `/proc/net` 取樣：不讓 job 持有的 socket 變成無主（擴散到其他 job），也不算任何 job 的樣本
/// （job 時窗內只有探針樣本仍是 NoSamples）。
#[test]
fn m5_p8a_r83_probe_samples_never_attribute_or_flip_no_samples() {
    let connection = resolved_store();
    let own_one = own_anthropic(&connection, "job-1", 24_100, 41_000);
    let own_two = own_anthropic(&connection, "job-2", 24_101, 42_000);
    // job-1 持有連到閘道 2375 的 socket；同一五元組另有一筆探針樣本（臨時埠被重用的情形）。
    let leak = unnamed(130_000, "tcp", "172.17.0.2:40700", "172.17.0.1:2375");
    record(
        &connection,
        &[
            sample(
                Some("job-1"),
                24_100,
                "SYN_SENT",
                "tcp",
                130_000,
                "172.17.0.2:40700",
                "172.17.0.1:2375",
            ),
            probe_tcp(130_000, "172.17.0.2:40700", "172.17.0.1:2375"),
        ],
    );
    let events = vec![own_one, own_two, leak];
    assert_eq!(
        violation_addrs(&claude_verdict(&connection, "job-1", &events, &[])),
        vec!["172.17.0.1:2375".to_owned()],
        "job-1 持有的 socket 仍是 job-1 的 Violation"
    );
    assert_eq!(
        claude_verdict(&connection, "job-2", &events, &[]),
        EgressVerdict::Clean,
        "探針樣本不得把 job-1 的 socket 變成無主而記到 job-2"
    );

    // job-1 時窗內只有探針樣本：job 判定仍需自己的樣本（NoSamples，不得當 Clean）。
    let probe_only = resolved_store();
    record(
        &probe_only,
        &[
            probe_tcp(150_000, "172.17.0.2:40800", "172.17.0.1:2375"),
            probe_dns(150_000),
        ],
    );
    let anthropic = tls(150_000, "172.17.0.2:41000", "160.79.104.10:443", ANTHROPIC);
    assert_eq!(
        claude_verdict(&probe_only, "job-1", &[anthropic], &[]),
        EgressVerdict::NoSamples
    );
}

/// sol 審查 F1（P8a 第二輪）：探針連線結束後，job 在時窗外重用同一個來源 `IP:port` 連同一個 2375，且短連線沒被
/// 取樣到。舊探針樣本不得豁免它：TCP 時窗只涵蓋 `[樣本時間, 樣本時間 + 1500]`，不往前延伸；job、gate、容器層
/// 三條路徑都回到無主歸屬判定。時窗內則由探針 socket 握住該埠（`container.rs` 的 loopback 測試）。
#[test]
fn m5_p8a_r83_same_five_tuple_outside_probe_window_is_not_exempt() {
    let connection = resolved_store();
    let own = own_anthropic(&connection, "job-1", 24_100, 41_000);
    record(
        &connection,
        &[
            probe_tcp(130_000, "172.17.0.2:40900", "172.17.0.1:2375"),
            probe_tcp(499_000, "172.17.0.2:40910", "172.17.0.1:2375"),
        ],
    );
    let gateway = vec!["172.17.0.1:2375".to_owned()];
    // 探針本身（時窗內）豁免。
    let probe = unnamed(130_010, "tcp", "172.17.0.2:40900", "172.17.0.1:2375");
    assert_eq!(
        claude_verdict(&connection, "job-1", &[own.clone(), probe.clone()], &[]),
        EgressVerdict::Clean
    );
    assert_eq!(
        gate_verdict(&connection, std::slice::from_ref(&probe)),
        EgressVerdict::Clean
    );
    // 同五元組、時窗之後與之前：job 與 gate 都不豁免。
    for at in [131_501, 129_999] {
        let reuse = unnamed(at, "tcp", "172.17.0.2:40900", "172.17.0.1:2375");
        assert_eq!(
            violation_addrs(&claude_verdict(
                &connection,
                "job-1",
                &[own.clone(), reuse.clone()],
                &[]
            )),
            gateway,
            "{at}"
        );
        assert_eq!(
            violation_addrs(&gate_verdict(&connection, std::slice::from_ref(&reuse))),
            gateway,
            "{at}"
        );
    }
    // 容器層（job 時窗外）：探針本身豁免，時窗之後的同五元組是容器層 Violation。
    let outside_probe = unnamed(499_100, "tcp", "172.17.0.2:40910", "172.17.0.1:2375");
    assert!(container(&connection, &[outside_probe], &[]).is_empty());
    let outside_reuse = unnamed(500_501, "tcp", "172.17.0.2:40910", "172.17.0.1:2375");
    assert_eq!(
        container(&connection, &[outside_reuse], &[]),
        vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: gateway.clone(),
            hosts: Vec::new(),
        }]
    );
}
