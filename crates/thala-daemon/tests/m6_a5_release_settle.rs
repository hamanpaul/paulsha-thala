#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use direct_ctl::{executable, Fixture};
use std::process::Command;

#[test]
fn release_settles_in_both_deployments() {
    for deployment in ["direct", "container"] {
        for (scenario, expected, code) in [
            (
                "progress",
                "release current=build-new promotion=healthy release_switch=closed",
                0,
            ),
            (
                "gate",
                "release current=build-new promotion=healthy release_switch=closed",
                0,
            ),
            (
                "rollback",
                "release current=old promotion=rolled_back release_switch=closed",
                4,
            ),
            (
                "timeout",
                "release current=new promotion=switched release_switch=closed",
                5,
            ),
        ] {
            let f = Fixture::new();
            let root = f.tmp.path();
            let fake = format!(
                r##"#!/bin/sh
case "$*" in
  *'release status')
    n=0; [ ! -f '{0}/count' ] || n=$(cat '{0}/count'); n=$((n+1)); echo "$n" > '{0}/count'
    case '{1}' in
      progress) case "$n" in 1) echo '{{"current":"old","promotion":"waiting_drain"}}';; 2) echo '{{"current":"new","promotion":"switched"}}';; *) echo '{{"current":"build-new","promotion":"healthy"}}';; esac;;
      gate) echo '{{"current":"build-new","promotion":"healthy"}}';;
      rollback) echo '{{"current":"old","promotion":"rolled_back"}}';;
      timeout) echo '{{"current":"new","promotion":"switched"}}';;
    esac;;
  *'drain status --json')
    n=$(cat '{0}/count'); if {{ [ '{1}' = progress ] && [ "$n" -lt 3 ]; }} || {{ [ '{1}' = gate ] && [ "$n" -lt 2 ]; }}; then echo '{{"gates":[{{"reason":"release_switch","closed_seq":null}}]}}'; else echo '{{"gates":[{{"reason":"release_switch","closed_seq":8}}]}}'; fi;;
esac
exit {2}
"##,
                root.display(),
                scenario,
                if deployment == "container" { 100 } else { 0 }
            );
            executable(&root.join("program/bin/thala"), &fake);
            executable(&root.join("fakebin/docker"), &fake);
            let mut cmd = Command::new("bash");
            cmd.env_clear()
                .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
                .env("HOME", root)
                .env("USER", "test")
                .env("THALA_DIRECT_CONFIG", root.join("daemon.json"))
                .env("THALA_DIRECT_RUN_DIR", root.join("run"))
                .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"));
            // 直接 source 共用函式，以同一夾具驗證兩種部署。
            cmd.arg("-c").arg(format!("source '{0}/../../scripts/container/thala-ctl.d/common.sh'; source '{0}/../../scripts/container/thala-ctl.d/direct.sh'; source '{0}/../../scripts/container/thala-ctl.d/ops-log.sh'; thala_ctl_wait_release_settled new", env!("CARGO_MANIFEST_DIR")));
            cmd.env("THALA_DEPLOYMENT", deployment)
                .env("THALA_CONTAINER", "test")
                .env("THALA_RELEASE_SETTLE_POLL", "0.1")
                .env("THALA_RELEASE_SETTLE_TIMEOUT", "2");
            let out = cmd.output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(code),
                "{deployment} {scenario}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
            if scenario == "gate" {
                assert!(
                    std::fs::read_to_string(root.join("count"))
                        .unwrap()
                        .trim()
                        .parse::<u32>()
                        .unwrap()
                        >= 2
                );
            }
        }
    }
}
