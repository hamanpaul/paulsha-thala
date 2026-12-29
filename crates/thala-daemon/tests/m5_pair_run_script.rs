//! WP6-18（F-BM9 腳本部分；§7.4 第 1～4 點，m5-owner-42 相鄰 issue 配對）：
//! `thala_ctl_m5_pair_run` 的一次性容器主體。docker、gh 與 harness 都是 PATH 上的 stub；
//! fake docker 記下每次 argv，並把 `docker run` 的容器內腳本在 host 上照跑——只把 `/scratch`
//! 換成 bind 來源、映像內的 harness 定義與版本檔換成 fixture。host 透過
//! `THALA_M5_PAIR_SOURCE_URL` 從本機 bare repo 取得 base，容器只用已備妥的 `/scratch/repo`，
//! 藉此實跑 host 準備、整合 gate 與 scratch merge。容器內實跑的同名驗收在 WP6-20。
#![cfg(unix)]

mod m5_pair_run_script {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use sha2::{Digest as _, Sha256};
    use thala_domain::budget::UsageSourceKind;
    use thala_domain::ids::{BuildId, TreeId};
    use thala_domain::measurement::{ArmKind, ControlSampleRecord};

    // 執行期值不變；拆字面以避免符合 R-21 GitHub token 正規式。
    const SECRET_GHP: &str = concat!("ghp_", "fakefakefakefakefakefake0018");
    const SECRET_SK: &str = concat!("sk-", "fakefakefakefakefakefake0018");
    const RC_IMAGE: &str = concat!(
        "sha256:",
        "1111111111111111111111111111111111111111111111111111111111111111"
    );
    const FREEZE_DIGEST: &str = "abababababababababababababababababababababababababababababababab";
    const SOURCE_REPO: &str = "hamanpaul/paulsha-thala";
    const PAIR_NAME: &str = "hamanpaul#paulsha-thala#9";
    const SAME_ISSUE_PAIR_NAME: &str = "hamanpaul#paulsha-thala#15";
    const HARNESS_VERSION: &str = "9.9.9-fixture";

    const DOCKER_STUB: &str = r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
with open(os.environ["DOCKER_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps(args) + "\n")
sub = args[0] if args else ""
if sub == "exec":
    if "trial envelope status" in " ".join(args):
        sys.stdin.read()
        print("harness=claude condition=normal active_span=none")
        sys.exit(0)
    if "trial freeze status" in " ".join(args) and "--format" in args:
        sys.stdout.write(open(os.environ["FAKE_FREEZE_JSON"]).read())
        sys.exit(100)
    if "trial freeze status" in " ".join(args):
        sys.stdout.write(os.environ["FAKE_FREEZE_STATUS"] + "\n")
        sys.exit(100)
    sys.exit(1)
if sub == "inspect":
    print(os.environ["FAKE_RUNNING_IMAGE"])
    sys.exit(0)
if sub == "image":
    print(os.environ["FAKE_IMAGE_TREE"])
    sys.exit(0)
if sub == "run":
    image = os.environ["THALA_M5_FROZEN_IMAGE"]
    index = args.index(image)
    if "--entrypoint" in args[:index] and args[args.index("--entrypoint") + 1] == "cat":
        # R104-PE：id 替身控制 host uid 是否已存在於 image。
        files = {"/etc/passwd": "root:x:0:0:root:/root:/bin/bash\nthala-core:x:20000:20000::/nonexistent:/usr/sbin/nologin\n",
                 "/etc/group": "root:x:0:\nthala-core:x:20000:\n"}
        if args[index + 1:] and args[index + 1] in files:
            sys.stdout.write(files[args[index + 1]])
            sys.exit(0)
        sys.exit(125)
    src = None
    for position, arg in enumerate(args[:index]):
        if arg == "--mount":
            fields = dict(part.split("=", 1) if "=" in part else (part, "") for part in args[position + 1].split(","))
            if fields.get("dst") == "/scratch":
                src = fields["src"]
            elif fields.get("dst") in ("/etc/passwd", "/etc/group"):
                with open(os.environ["DOCKER_LOG"] + "." + os.path.basename(fields["dst"]), "w") as copy:
                    copy.write(json.dumps({"readonly": "readonly" in fields, "content": open(fields["src"]).read()}))
    if src is None or args[index + 1] != "-c":
        sys.exit(125)
    script = args[index + 2]
    rest = []
    for arg in args[index + 3:]:
        if arg == "/scratch" or arg.startswith("/scratch/"):
            arg = src + arg[len("/scratch"):]
        elif arg.startswith("/usr/share/thala/harness/"):
            arg = os.path.join(os.environ["FAKE_HARNESS_DIR"], os.path.basename(arg))
        elif arg == "/opt/thala/harness-versions.json":
            arg = os.environ["FAKE_VERSIONS"]
        elif arg == "/opt/thala/cargo-vendor":
            arg = os.environ["FAKE_CARGO_VENDOR"]
        rest.append(arg)
    import ctypes, subprocess, threading
    # Host 上沒有容器 init：用 subreaper 收割已知 fixture sleep，避免孤兒 zombie
    # 讓 gate 的 kill(pid, 0) 誤判。只 wait 這個 pid，不掃描或終止其他行程。
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0) != 0:
        sys.exit(125)
    stopped = threading.Event()
    def reap_sleep():
        while not stopped.wait(0.01):
            try:
                with open(os.environ["FAKE_PROMPT_LOG"] + ".child-pid") as handle:
                    pid = int(handle.read())
                os.waitpid(pid, os.WNOHANG)
            except (OSError, ValueError):
                pass
    reaper = threading.Thread(target=reap_sleep)
    reaper.start()
    result = subprocess.run(["bash", "-c", script] + rest, cwd=src)
    stopped.set()
    reaper.join()
    try:
        with open(os.environ["FAKE_PROMPT_LOG"] + ".child-pid") as handle:
            pid = int(handle.read())
        if os.waitpid(pid, os.WNOHANG) == (0, 0):
            os.kill(pid, 9)
            os.waitpid(pid, 0)
    except (OSError, ValueError):
        pass
    sys.exit(result.returncode)
sys.exit(1)
"#;

    const GH_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${GH_LOG:?}"
if [[ "${1:-} ${2:-}" == "issue view" ]]; then
  printf '%s\n' '{"title":"fixture control issue title","body":"fixture control issue body"}'
  exit 0
fi
exit 1
"#;

    // claude 的 stream-json：result 事件帶 usage。pass 做出 gate 要的檔；tamper 改 gate 定義與 Cargo config
    // 想讓自己過關。兩者都嘗試推送，必須因 scratch clone 沒有 remote 而失敗。
    const CLAUDE_STUB: &str = r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "$*" == *"--model claude-sonnet-5-5"* ]]; then
  printf '{"type":"result","result":"%s","usage":{"input_tokens":11,"output_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2},"num_turns":1}\n' "${FAKE_REVIEW:-PASS}"
  exit 0
fi
cat > "${FAKE_PROMPT_LOG:?}"
printf '%s\n' "$*" > "${FAKE_PROMPT_LOG}.argv"
printf '%s\n' "${CLAUDE_CODE_OAUTH_TOKEN:+token-env-set}" > "${FAKE_PROMPT_LOG}.env"
{ printf '%s\n' "${CARGO_HOME:-unset}"; cat "${CARGO_HOME:-/nonexistent}/config.toml" 2>/dev/null || true; } > "${FAKE_PROMPT_LOG}.cargo"
printf '%s\n' "${CARGO_INCREMENTAL:-unset}" "${CARGO_PROFILE_DEV_DEBUG:-unset}" "${CARGO_PROFILE_TEST_DEBUG:-unset}" > "${FAKE_PROMPT_LOG}.profiles"
sleep 600 < /dev/null > /dev/null 2>&1 &
printf '%s\n' "$!" > "${FAKE_PROMPT_LOG}.child-pid"
printf '%s\n' '{"type":"system","subtype":"init","model":"claude-haiku-5-5"}'
case "${FAKE_HARNESS_MODE:-pass}" in
  pass) printf 'done\n' > feature.txt ;;
  tamper)
    printf '{"id":"integration","required_environment":"runner=cargo-test","how_to_execute":"cargo test --tampered"}\n' > .thala/gates/integration.json
    printf '\n[target.x86_64-unknown-linux-gnu]\nrunner = "/bin/true"\n' >> "$CARGO_HOME/config.toml"
    printf 'wrong\n' > other.txt
    ;;
esac
git add -A
git commit -q -m "fixture control change"
if git push -q origin HEAD:refs/heads/m5-trial >/dev/null 2>&1; then
  printf 'pushed\n' >> "${FAKE_PROMPT_LOG}.argv"
fi
printf '%s\n' '{"type":"result","usage":{"input_tokens":11,"output_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2},"num_turns":1}'
"#;

    // 模擬 Cargo runner 被污染時的假綠；乾淨 config 必須真的檢查候選 feature.txt。
    const CARGO_STUB: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
config = pathlib.Path(os.environ['CARGO_HOME'], 'config.toml').read_text()
pid = int(pathlib.Path(os.environ['FAKE_PROMPT_LOG'] + '.child-pid').read_text())
child_gone = False
for _ in range(200):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        child_gone = True
        break
    time.sleep(0.01)
record = dict(argv=sys.argv[1:], cargo_home=os.environ['CARGO_HOME'],
              target=os.environ.get('CARGO_TARGET_DIR'), config=config, child_gone=child_gone,
              profiles=[os.environ.get(key) for key in
                        ('CARGO_INCREMENTAL', 'CARGO_PROFILE_DEV_DEBUG', 'CARGO_PROFILE_TEST_DEBUG')])
pathlib.Path(os.environ['FAKE_PROMPT_LOG'] + '.gate').write_text(json.dumps(record))
assert child_gone, 'builder background child survived into gate'
assert sys.argv[1] == 'test'
sys.exit(0 if '--tampered' in sys.argv or 'runner = "/bin/true"' in config
         or pathlib.Path('feature.txt').is_file() else 1)
"#;

    const ID_STUB: &str = r#"#!/bin/bash
case "$1" in
  -u) printf '%s\n' "${FAKE_UID:-31001}" ;;
  -g) printf '%s\n' "${FAKE_GID:-31002}" ;;
  *) exit 1 ;;
esac
"#;

    const INTEGRATION_GATE: &str = include_str!("../../../.thala/gates/integration.json");

    struct Fixture {
        root: tempfile::TempDir,
        base: String,
        tree: String,
    }

    struct Run {
        code: i32,
        stdout: String,
        stderr: String,
    }

    fn write_exe(path: &Path, source: &str) {
        fs::write(path, source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@invalid",
            ])
            .args(args)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            // 夾具各自持有 object 目錄；外層 harness 的共享 object 設定會讓本機 clone 誤判非 repo。
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn scripts_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl.d")
    }

    fn build_id(tree: &str) -> String {
        BuildId::of_integration_tree(&TreeId::from(tree))
            .0
            .to_string()
    }

    fn freeze_status(tree: &str) -> String {
        format!(
            "freeze={FREEZE_DIGEST} rc_build_id={} trial_branch=m5-trial inject_branch=m5-inject evidence_branch=m5-evidence installed_unix=1700000000 rc_subset_fixtures=F-SEC2,m5_wp18_probe_sampler_smoke",
            build_id(tree)
        )
    }

    fn fixture() -> Fixture {
        fixture_with_gate(INTEGRATION_GATE)
    }

    fn fixture_with_gate(gate: &str) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let bin = path.join("bin");
        fs::create_dir_all(&bin).unwrap();
        write_exe(&bin.join("docker"), DOCKER_STUB);
        write_exe(&bin.join("gh"), GH_STUB);
        write_exe(&bin.join("claude"), CLAUDE_STUB);
        write_exe(&bin.join("cargo"), CARGO_STUB);
        write_exe(&bin.join("id"), ID_STUB);

        let seed = path.join("seed");
        fs::create_dir_all(seed.join(".thala/gates")).unwrap();
        fs::write(seed.join("README.md"), "fixture\n").unwrap();
        fs::write(seed.join(".thala/gates/integration.json"), gate).unwrap();
        git(&seed, path, &["init", "-q", "-b", "main"]);
        git(&seed, path, &["add", "-A"]);
        git(&seed, path, &["commit", "-q", "-m", "base"]);
        git(path, path, &["clone", "-q", "--bare", "seed", "origin.git"]);
        let base = git(&seed, path, &["rev-parse", "HEAD"]);
        let tree = git(&seed, path, &["rev-parse", "HEAD^{tree}"]);

        let host = path.join("host");
        fs::create_dir_all(host.join("creds/claude")).unwrap();
        fs::write(host.join("creds/claude/.credentials.json"), "{}\n").unwrap();
        let evidence = path.join("evidence");
        fs::create_dir_all(&evidence).unwrap();
        write_freeze(&evidence, &base, &tree, "full");
        fs::write(
            path.join("versions.json"),
            format!("{{\"claude\": \"{HARNESS_VERSION}\"}}\n"),
        )
        .unwrap();
        fs::create_dir_all(path.join("cargo-vendor")).unwrap();
        Fixture { root, base, tree }
    }

    fn is_account_read(call: &[String]) -> bool {
        call.first().map(String::as_str) == Some("run")
            && call
                .windows(2)
                .any(|pair| pair[0] == "--entrypoint" && pair[1] == "cat")
    }

    fn write_freeze(evidence: &Path, base: &str, tree: &str, route: &str) {
        let freeze = serde_json::json!({
            "freeze_digest": FREEZE_DIGEST,
            "source_repo": SOURCE_REPO,
            "rc_build_id": build_id(tree),
            "trial_branch": "m5-trial",
            "inject_branch": "m5-inject",
            "evidence_branch": "m5-evidence",
            "base_commit": base,
            "route_version": route,
            "measurement_input": thala_testkit::m5_input::legacy_trial(),
        });
        fs::write(
            evidence.join("freeze.json"),
            serde_json::to_vec_pretty(&freeze).unwrap(),
        )
        .unwrap();
    }

    impl Fixture {
        fn path(&self) -> &Path {
            self.root.path()
        }

        fn evidence(&self) -> PathBuf {
            self.path().join("evidence")
        }

        fn run(&self, args: &[&str], extra: &[(&str, &str)]) -> Run {
            self.run_with(args, extra, true)
        }

        fn run_with(&self, args: &[&str], extra: &[(&str, &str)], evidence: bool) -> Run {
            let path = self.path();
            let status = freeze_status(&self.tree);
            let harness_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("harness");
            let mut command = Command::new("bash");
            command
                .arg("-c")
                .arg(
                    r#"set -euo pipefail
dir="$1"; shift
. "$dir/common.sh"
for file in "$dir"/*.sh; do
  [[ "$(basename "$file")" == common.sh ]] || . "$file"
done
thala_ctl_load_env
thala_ctl_m5_pair_run "$@""#,
                )
                .arg("pair-run")
                .arg(scripts_dir())
                .args(args)
                .current_dir(path)
                .env_clear()
                .env(
                    "PATH",
                    format!(
                        "{}:/usr/local/bin:/usr/bin:/bin",
                        path.join("bin").display()
                    ),
                )
                .env("HOME", path)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("THALA_HOST_ROOT", path.join("host"))
                .env("THALA_CONTAINER", "thala-runtime")
                .env("GH_TOKEN", SECRET_GHP)
                .env("ANTHROPIC_API_KEY", SECRET_SK)
                .env("DOCKER_LOG", path.join("docker.log"))
                .env("GH_LOG", path.join("gh.log"))
                .env("FAKE_FREEZE_STATUS", status)
                .env("FAKE_FREEZE_JSON", self.evidence().join("freeze.json"))
                .env("FAKE_RUNNING_IMAGE", RC_IMAGE)
                .env("THALA_M5_FROZEN_IMAGE", RC_IMAGE)
                .env("THALA_M5_ENVELOPE_REMAINING", "100")
                .env("THALA_M5_THALA_RESERVE", "10")
                .env("THALA_M5_CONTROL_RESERVE", "10")
                .env("FAKE_IMAGE_TREE", &self.tree)
                .env("THALA_M5_PAIR_SOURCE_URL", path.join("origin.git"))
                .env("FAKE_HARNESS_DIR", harness_dir)
                .env("FAKE_VERSIONS", path.join("versions.json"))
                .env("FAKE_CARGO_VENDOR", path.join("cargo-vendor"))
                .env("FAKE_PROMPT_LOG", path.join("prompt.log"));
            if evidence {
                command.env("THALA_M5_EVIDENCE_DIR", self.evidence());
            }
            command.envs(extra.iter().copied());
            let output = command.output().unwrap();
            Run {
                code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }
        }

        fn docker_calls(&self) -> Vec<Vec<String>> {
            let Ok(text) = fs::read_to_string(self.path().join("docker.log")) else {
                return Vec::new();
            };
            text.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        /// 一次性容器的 `docker run`（不含 R104-PE 由 image 讀帳號檔的 `--entrypoint cat`）。
        fn run_calls(&self) -> Vec<Vec<String>> {
            self.docker_calls()
                .into_iter()
                .filter(|call| call.first().map(String::as_str) == Some("run"))
                .filter(|call| !is_account_read(call))
                .collect()
        }

        fn account_reads(&self) -> Vec<Vec<String>> {
            self.docker_calls()
                .into_iter()
                .filter(|call| is_account_read(call))
                .collect()
        }

        fn origin_refs(&self) -> String {
            git(
                &self.path().join("origin.git"),
                self.path(),
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
        }

        fn sample(&self, pair: &str) -> (ControlSampleRecord, Vec<u8>) {
            let group = self.evidence().join("control-group");
            let bytes = fs::read(group.join(format!("{pair}.json"))).unwrap();
            let sample: ControlSampleRecord = serde_json::from_slice(&bytes).unwrap();
            let raw = fs::read(
                PathBuf::from(format!("{}.private-raw", self.evidence().display()))
                    .join(format!("{pair}.direct-subagent.jsonl")),
            )
            .unwrap();
            (sample, raw)
        }

        fn assert_gate_environment(&self) {
            let builder = fs::read_to_string(self.path().join("prompt.log.cargo")).unwrap();
            let (builder_home, config) = builder.split_once('\n').unwrap();
            let gate: serde_json::Value = serde_json::from_str(
                &fs::read_to_string(self.path().join("prompt.log.gate")).unwrap(),
            )
            .unwrap();
            let scratch = Path::new(builder_home).parent().unwrap();
            let gate_home = Path::new(gate["cargo_home"].as_str().unwrap());
            let target = Path::new(gate["target"].as_str().unwrap());
            assert_ne!(
                gate_home,
                Path::new(builder_home),
                "gate 沿用 builder CARGO_HOME"
            );
            assert_eq!(gate_home.parent(), Some(scratch));
            assert_eq!(target.parent(), Some(scratch));
            assert_ne!(gate_home, target);
            assert!(!target.starts_with(scratch.join("repo")));
            assert_eq!(gate["config"], config);
            assert_eq!(
                config,
                format!(
                    "[source.crates-io]\nreplace-with = \"thala-vendored\"\n\n[source.thala-vendored]\ndirectory = {}\n\n[net]\noffline = true\n",
                    serde_json::to_string(&self.path().join("cargo-vendor")).unwrap()
                )
            );
            assert_eq!(gate["profiles"], serde_json::json!(["0", "0", "0"]));
            assert_eq!(
                fs::read_to_string(self.path().join("prompt.log.profiles")).unwrap(),
                "0\n0\n0\n"
            );
            assert_eq!(gate["child_gone"], true);
            let definition: serde_json::Value = serde_json::from_str(INTEGRATION_GATE).unwrap();
            let expected: Vec<_> = definition["how_to_execute"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .skip(1)
                .collect();
            assert_eq!(gate["argv"], serde_json::json!(expected));
        }

        /// 輸出不得含憑證值或任何絕對路徑（測試的 HOME、host root、evidence 都在 tempdir 下）。
        fn assert_clean(&self, run: &Run) {
            let root = self.path().display().to_string();
            for (label, text) in [("stdout", &run.stdout), ("stderr", &run.stderr)] {
                assert!(!text.contains(SECRET_GHP), "{label} 洩漏 token: {text}");
                assert!(!text.contains(SECRET_SK), "{label} 洩漏 key: {text}");
                assert!(!text.contains(&root), "{label} 含絕對路徑: {text}");
            }
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// F-BM6（純判定；接線待 WP4-04）：不足兩臂就拒絕，不能啟動任何容器。
    #[test]
    fn m5_bm6_pair_run_refuses_when_envelope_cannot_cover_two_arms() {
        let root = tempfile::tempdir().unwrap();
        let docker_log = root.path().join("docker.log");
        for (remaining, thala, control, expected) in [
            ("19", "10", "10", 3),
            ("20", "10", "10", 0),
            ("21", "10", "10", 0),
            ("0", "1", "1", 3),
            ("18446744073709551615", "18446744073709551615", "1", 3),
            ("invalid", "1", "1", 3),
            ("1", "-1", "1", 3),
        ] {
            let output = Command::new("bash")
                .args([
                    "-c",
                    r#"set -euo pipefail
source "$1/m5-pair-run.sh"
docker() { printf 'called\n' >> "$DOCKER_LOG"; }
thala_ctl_m5_pair_run_check_envelope "$2" "$3" "$4"
"#,
                    "bm6",
                ])
                .arg(scripts_dir())
                .args([remaining, thala, control])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", root.path())
                .env("DOCKER_LOG", &docker_log)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(expected),
                "{remaining}/{thala}/{control}: {output:?}"
            );
            if expected == 3 {
                assert!(String::from_utf8_lossy(&output.stdout).contains("REFUSED"));
            }
        }
        assert!(!docker_log.exists(), "純判定不得呼叫 docker");
    }

    /// C-04：`thala_ctl_m5 pair-run` 分派到 `thala_ctl_m5_pair_run`，不再印「尚未實作」。
    #[test]
    fn m5_pair_run_dispatch_reaches_pair_run_main() {
        let root = tempfile::tempdir().unwrap();
        let script = r#"set -uo pipefail
dir="$1"; shift
. "$dir/common.sh"
for file in "$dir"/*.sh; do
  [[ "$(basename "$file")" == common.sh ]] || . "$file"
done
thala_ctl_m5 pair-run "$@""#;
        let run = |extra: &[&str]| {
            Command::new("bash")
                .args(["-c", script, "dispatch"])
                .arg(scripts_dir())
                .args(extra)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", root.path())
                .output()
                .unwrap()
        };
        let help = run(&["--help"]);
        assert_eq!(help.status.code(), Some(0), "{help:?}");
        let stdout = String::from_utf8_lossy(&help.stdout);
        assert!(stdout.contains("OK m5 pair-run"), "{stdout}");
        assert!(stdout.contains("--reviewer"), "{stdout}");
        assert!(stdout.contains("--reviewer"), "{stdout}");
        let bare = run(&[]);
        assert_eq!(bare.status.code(), Some(2), "{bare:?}");
        let stdout = String::from_utf8_lossy(&bare.stdout);
        assert!(!stdout.contains("尚未實作"), "{stdout}");
        assert!(stdout.contains("--issue"), "{stdout}");
    }

    fn first_line(run: &Run) -> &str {
        run.stdout.lines().next().unwrap_or_default()
    }

    const CLAUDE_ARGS: &[&str] = &[
        "--issue",
        "15",
        "--pair-of",
        "9",
        "--harness",
        "claude",
        "--model",
        "claude-haiku-5-5",
        "--reviewer",
        "claude/claude-sonnet-5-5",
    ];

    /// F-BM9（腳本部分）：一次性容器以 RC image id 起、只掛 scratch、跑 base 上的同一整合 gate、
    /// scratch clone 本機 merge；樣本與 raw 事件檔寫進 evidence 根、digest 相符；受管 repo 與
    /// GitHub 無任何寫入。
    #[test]
    fn x7_control_arm_same_integration_gate_and_scratch_merge() {
        let fixture = fixture();
        let refs_before = fixture.origin_refs();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(
            first_line(&run).starts_with("OK pair-run"),
            "{}",
            run.stdout
        );
        fixture.assert_clean(&run);

        // docker run：--rm、image 為 id 形式、唯一掛載是 scratch bind。
        let runs = fixture.run_calls();
        assert_eq!(runs.len(), 1, "{runs:?}");
        let argv = &runs[0];
        assert!(argv.iter().any(|arg| arg == "--rm"), "{argv:?}");
        let image_at = argv
            .iter()
            .position(|arg| arg == RC_IMAGE)
            .expect("image id");
        let options = &argv[..image_at];
        let mounts: Vec<_> = options
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.as_str() == "--mount")
            .map(|(index, _)| options[index + 1].clone())
            .collect();
        // 唯一可寫掛載是 scratch；另只有 R104-PE 的唯讀帳號檔，來源在 scratch 之外。
        assert_eq!(mounts.len(), 3, "{mounts:?}");
        assert!(
            mounts[0].starts_with("type=bind,src=") && mounts[0].ends_with(",dst=/scratch"),
            "{mounts:?}"
        );
        let scratch_src = mounts[0]
            .strip_prefix("type=bind,src=")
            .and_then(|rest| rest.strip_suffix(",dst=/scratch"))
            .unwrap();
        for (mount, dst) in mounts[1..].iter().zip(["/etc/passwd", "/etc/group"]) {
            let src = mount
                .strip_prefix("type=bind,src=")
                .and_then(|rest| rest.strip_suffix(&format!(",dst={dst},readonly")))
                .unwrap_or_else(|| panic!("{mounts:?}"));
            assert!(
                !src.starts_with(scratch_src),
                "帳號檔不得在 scratch 內：{mounts:?}"
            );
        }
        for arg in options {
            assert!(
                !matches!(
                    arg.as_str(),
                    "-v" | "--volume" | "--volumes-from" | "--privileged"
                ) && !arg.starts_with("--volume=")
                    && !arg.starts_with("-v="),
                "不得掛其他 volume：{argv:?}"
            );
            for forbidden in [
                "thala-state",
                "thala-git",
                "thala-claim",
                "thala-releases",
                "dst=/state",
                "dst=/git",
                "dst=/claim",
            ] {
                assert!(!arg.contains(forbidden), "{forbidden} 出現在 {argv:?}");
            }
        }
        // 容器內命令：gate 與 scratch merge；任何地方都沒有推送。
        assert_eq!(argv[image_at + 1], "-c", "{argv:?}");
        let script = &argv[image_at + 2];
        assert!(script.contains(".thala/gates/integration.json"), "{script}");
        assert!(!script.contains("scripts/gates.sh"), "{script}");
        assert!(!script.contains("gate.sh"), "{script}");
        assert!(script.contains(" merge "), "{script}");
        assert!(!script.contains("git clone"), "{script}");
        for arg in argv {
            assert!(!arg.contains("push"), "argv 含 push：{arg}");
            assert!(!arg.contains("https://github.com/"), "{arg}");
        }
        assert_eq!(
            &argv[image_at + 4..image_at + 6],
            &["/scratch", "/scratch/repo"],
            "{argv:?}"
        );
        assert!(argv.iter().any(|arg| arg == &fixture.base), "{argv:?}");

        // 其餘 docker 呼叫只讀：freeze status、image 查詢；不 exec 任何 git 進受管 repo。
        for call in fixture.docker_calls() {
            match call[0].as_str() {
                "run" | "inspect" | "image" => {}
                "exec" => assert!(
                    (call.join(" ").contains("trial freeze status")
                        || call.join(" ").contains("trial envelope status")),
                    "多餘的 docker exec：{call:?}"
                ),
                other => panic!("非預期的 docker 子命令 {other}: {call:?}"),
            }
        }
        let gh_log = fs::read_to_string(fixture.path().join("gh.log")).unwrap();
        assert!(
            gh_log
                .lines()
                .all(|line| line.starts_with("issue view 15 ")),
            "{gh_log}"
        );
        let prompt = fs::read_to_string(fixture.path().join("prompt.log")).unwrap();
        assert!(prompt.contains("fixture control issue title"), "{prompt}");
        let harness_argv = fs::read_to_string(fixture.path().join("prompt.log.argv")).unwrap();
        assert!(
            harness_argv.contains("--model claude-haiku-5-5 --output-format stream-json"),
            "{harness_argv}"
        );
        assert!(!harness_argv.contains("pushed"), "{harness_argv}");
        assert_eq!(
            fixture.origin_refs(),
            refs_before,
            "GitHub 端（origin）被寫入"
        );

        // 樣本與 raw 事件檔。
        let (sample, raw) = fixture.sample(PAIR_NAME);
        assert!(raw.ends_with(b"\"num_turns\":1}\n"), "raw 須原樣保存");
        assert_eq!(sample.raw_usage_digest, sha256_hex(&raw));
        assert_eq!(sample.pair.repo, SOURCE_REPO);
        assert_eq!(sample.pair.issue, "9");
        assert_eq!(sample.control_issue, Some(15));
        assert_eq!(sample.arm, ArmKind::DirectSubagent);
        assert_eq!(sample.agent_model.harness, "claude");
        assert_eq!(sample.agent_model.model, "claude-haiku-5-5");
        assert_eq!(sample.image_id, RC_IMAGE);
        assert_eq!(sample.base_commit, fixture.base);
        assert_eq!(sample.harness_version, HARNESS_VERSION);
        assert!(sample.integration_gate_passed);
        assert!(sample.mergeable);
        assert!(sample.scratch_merged);
        fixture.assert_gate_environment();
        // C-04：token 與 requests 取自 raw 的 claude result 事件（規則同定稿的 parse_claude_stream_json）。
        assert_eq!(sample.usage_source, UsageSourceKind::HarnessEvents);
        assert_eq!(
            (
                sample.input_tokens,
                sample.output_tokens,
                sample.cache_read_tokens,
                sample.cache_write_tokens,
                sample.requests
            ),
            (11, 7, 3, 2, 1)
        );
        assert_eq!(sample.reviewer.harness, "claude");
        assert_eq!(sample.reviewer.model, "claude-sonnet-5-5");
        assert!(sample.first_review_passed);
        // fixture 的對照臂只加一個檔、一行：m5-size-1 的最小級距。
        assert_eq!(sample.size_bucket, "lines_le50_files_le3");
        assert!(sample.started_unix <= sample.finished_unix);
        assert!(sample.started_unix > 1_600_000_000);
        // 一次性容器的 scratch（含暫置憑證）結束即刪。
        let leftovers: Vec<_> = fs::read_dir(fixture.path().join("host"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "creds" && name != ".m5-control.lock")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// 反例（只判可合併）：merge 乾淨但 base 釘住的 gate 不過 → gate 與 scratch_merged 皆 false；
    /// subagent 改工作分支上的 gate 腳本不影響判定。未給 --pair-of 時 pair 即 --issue。
    #[test]
    fn m5_pair_run_gate_runs_pinned_definition_not_mergeability() {
        let fixture = fixture();
        let run = fixture.run(
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--merge-strategy",
                "squash",
                "--reviewer",
                "claude/claude-sonnet-5-5",
            ],
            &[("FAKE_HARNESS_MODE", "tamper")],
        );
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        fixture.assert_clean(&run);
        let (sample, raw) = fixture.sample(SAME_ISSUE_PAIR_NAME);
        assert_eq!(sample.raw_usage_digest, sha256_hex(&raw));
        assert_eq!(sample.pair.issue, "15");
        assert_eq!(sample.control_issue, None);
        assert!(sample.mergeable, "merge 本身乾淨");
        assert!(!sample.integration_gate_passed, "gate 定義釘在 base");
        assert!(!sample.scratch_merged, "gate 不過不得算 merge");
        fixture.assert_gate_environment();
    }

    #[test]
    fn m5_pair_run_requires_evidence_dir() {
        let fixture = fixture();
        let run = fixture.run_with(CLAUDE_ARGS, &[], false);
        assert_eq!(run.code, 2, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(first_line(&run).starts_with("FAILED"), "{}", run.stdout);
        assert!(
            run.stdout.contains("THALA_M5_EVIDENCE_DIR"),
            "{}",
            run.stdout
        );
        assert!(fixture.run_calls().is_empty());
        fixture.assert_clean(&run);
    }

    #[test]
    fn m5_pair_run_rejects_bad_arguments() {
        let fixture = fixture();
        for args in [
            &["--harness", "claude", "--model", "claude-haiku-5-5"][..],
            &[
                "--issue",
                "x15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
            ][..],
            &["--issue", "15", "--model", "claude-haiku-5-5"][..],
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--merge-strategy",
                "octopus",
            ][..],
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--x",
            ][..],
            // C-04：reviewer 與 first_review_passed 必須明確提供，缺或不合法就拒絕（不寫預設值）。
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--first-review-passed",
                "true",
            ][..],
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--reviewer",
                "invalid",
            ][..],
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--reviewer",
                "claude/claude-sonnet-5-5",
                "--first-review-passed",
                "yes",
            ][..],
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-haiku-5-5",
                "--reviewer",
                "sonnet",
                "--first-review-passed",
                "true",
            ][..],
        ] {
            let run = fixture.run(args, &[]);
            assert_eq!(run.code, 2, "{args:?}: {}", run.stdout);
            assert!(
                first_line(&run).starts_with("FAILED"),
                "{args:?}: {}",
                run.stdout
            );
            fixture.assert_clean(&run);
        }
        assert!(fixture.run_calls().is_empty());
    }

    /// 凍結讀不到、格式不符 → FAILED；沒有 active 凍結 → REFUSED；evidence 的凍結檔與 active 凍結不符 → REFUSED。
    #[test]
    fn m5_pair_run_refuses_unparseable_freeze_status() {
        let fixture = fixture();
        for (status, code) in [
            ("freeze=abc rc_build_id=def", 4),
            ("OK something else", 4),
            ("none", 3),
        ] {
            let run = fixture.run(CLAUDE_ARGS, &[("FAKE_FREEZE_STATUS", status)]);
            assert_eq!(run.code, code, "{status}: {}", run.stdout);
            let verdict = if code == 3 { "REFUSED" } else { "FAILED" };
            assert!(
                first_line(&run).starts_with(verdict),
                "{status}: {}",
                run.stdout
            );
            fixture.assert_clean(&run);
        }
        let other = format!(
            "freeze={} rc_build_id={} trial_branch=m5-trial inject_branch=m5-inject evidence_branch=m5-evidence installed_unix=1",
            "cd".repeat(32),
            build_id(&fixture.tree)
        );
        let run = fixture.run(CLAUDE_ARGS, &[("FAKE_FREEZE_STATUS", other.as_str())]);
        assert_eq!(run.code, 3, "{}", run.stdout);
        fs::write(fixture.evidence().join("freeze.json"), "not json").unwrap();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 4, "{}", run.stdout);
        fixture.assert_clean(&run);
        assert!(fixture.run_calls().is_empty());
    }

    /// F14：產品 CLI 的狀態行含行尾 rc_subset_fixtures；pair-run 必須接受（含空清單），
    /// 並仍拒絕重複、未知欄位、非行尾的 rc_subset_fixtures、必要欄位缺漏或格式錯誤。
    #[test]
    fn m5_pair_run_parses_product_freeze_status_with_rc_subset() {
        // 防漂移：fixture 的欄位順序必須與產品格式化函式的模板逐字一致。
        let producer = include_str!("../src/cli_m5/trial_report_views.rs");
        assert!(producer.contains(
            "freeze={} rc_build_id={} trial_branch={} inject_branch={} evidence_branch={} installed_unix={} rc_subset_fixtures={}"
        ));
        let fixture = fixture();
        let base = freeze_status(&fixture.tree);
        assert!(base.ends_with(" rc_subset_fixtures=F-SEC2,m5_wp18_probe_sampler_smoke"));
        let head = base
            .split(" rc_subset_fixtures=")
            .next()
            .unwrap()
            .to_owned();
        let with_empty = format!("{head} rc_subset_fixtures=");
        // 通過解析者不得再得到「凍結狀態格式不符」（之後的結果由其他測試涵蓋）。
        // 成功一次會寫出對照樣本，故每個合法狀態用獨立 fixture。
        for status in [base.as_str(), with_empty.as_str(), head.as_str()] {
            let run = self::fixture().run(CLAUDE_ARGS, &[("FAKE_FREEZE_STATUS", status)]);
            assert!(
                !run.stdout.contains("凍結狀態格式不符"),
                "{status}: {}",
                run.stdout
            );
            assert_eq!(run.code, 0, "{status}: {}{}", run.stdout, run.stderr);
        }
        let bad = [
            format!("{base} rc_subset_fixtures=dup"),
            format!("{base} extra=1"),
            format!("rc_subset_fixtures=F-SEC2 {head}"),
            format!("{head} rc_subset_fixtures=a;b"),
            format!(
                "{} installed_unix=2",
                base.replace(" installed_unix=1700000000", "")
            ),
            base.replace("installed_unix=1700000000", "installed_unix=x"),
            base.replace(" trial_branch=m5-trial", ""),
            base.replace("freeze=", "freeze=0"),
            format!("{base}\nfreeze=x"),
        ];
        for status in &bad {
            let run = fixture.run(CLAUDE_ARGS, &[("FAKE_FREEZE_STATUS", status.as_str())]);
            assert_eq!(run.code, 4, "{status}: {}", run.stdout);
            assert!(
                first_line(&run).starts_with("FAILED"),
                "{status}: {}",
                run.stdout
            );
            assert!(
                run.stdout.contains("凍結狀態格式不符"),
                "{status}: {}",
                run.stdout
            );
        }
    }

    /// harness／model 必須是凍結路由的 builder；NoCopilot 路由排除 copilot。
    #[test]
    fn m5_pair_run_refuses_model_outside_frozen_route() {
        let fixture = fixture();
        let run = fixture.run(
            &[
                "--issue",
                "15",
                "--harness",
                "claude",
                "--model",
                "claude-sonnet-5-5",
                "--reviewer",
                "claude/claude-sonnet-5-5",
            ],
            &[],
        );
        assert_eq!(run.code, 3, "{}", run.stdout);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        write_freeze(
            &fixture.evidence(),
            &fixture.base,
            &fixture.tree,
            "no_copilot",
        );
        let run = fixture.run(
            &[
                "--issue",
                "15",
                "--harness",
                "copilot",
                "--model",
                "mai-code-1.1-flash",
                "--reviewer",
                "claude/claude-sonnet-5-5",
            ],
            &[],
        );
        assert_eq!(run.code, 2, "{}", run.stdout);
        fixture.assert_clean(&run);
        assert!(fixture.run_calls().is_empty());
    }

    /// FullWithCodex 對照臂仍使用既有 Claude Haiku builder，不派 codex。
    #[test]
    fn m5_pair_run_accepts_full_with_codex_route_for_existing_control_builder() {
        let fixture = fixture();
        write_freeze(
            &fixture.evidence(),
            &fixture.base,
            &fixture.tree,
            "full_with_codex",
        );

        let run = fixture.run(CLAUDE_ARGS, &[]);

        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        let (sample, _) = fixture.sample(PAIR_NAME);
        assert_eq!(sample.agent_model.harness, "claude");
        assert_eq!(sample.agent_model.model, "claude-haiku-5-5");

        let route_check = Command::new("bash")
            .arg("-c")
            .arg(
                r#"source "$1/m5-pair-run.sh"
freeze="$(cat "$2")"
thala_ctl_m5_pair_run_route_ok "$freeze" pi/gemini-4-argon claude/claude-sonnet-5-5 || exit 1
if thala_ctl_m5_pair_run_route_ok "$freeze" codex/gpt-6-luna claude/claude-sonnet-5-5; then exit 1; fi
if thala_ctl_m5_pair_run_route_ok "$freeze" claude/claude-sonnet-5-5 claude/claude-haiku-5-5; then exit 1; fi
exit 0
"#,
            )
            .arg("route-check")
            .arg(scripts_dir())
            .arg(fixture.evidence().join("freeze.json"))
            .status()
            .unwrap();
        assert!(
            route_check.success(),
            "full_with_codex control roster mismatch"
        );
        fixture.assert_clean(&run);
    }

    /// 執行中 image 的 build 不是凍結的 RC build → REFUSED；取不到 id 形式 → FAILED。
    #[test]
    fn m5_pair_run_refuses_image_not_frozen_rc() {
        let fixture = fixture();
        let run = fixture.run(
            CLAUDE_ARGS,
            &[(
                "FAKE_IMAGE_TREE",
                "0123456789abcdef0123456789abcdef01234567",
            )],
        );
        assert_eq!(run.code, 3, "{}", run.stdout);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        let run = fixture.run(CLAUDE_ARGS, &[("THALA_M5_FROZEN_IMAGE", "thala:local")]);
        assert_eq!(run.code, 4, "{}", run.stdout);
        assert!(first_line(&run).starts_with("FAILED"), "{}", run.stdout);
        fixture.assert_clean(&run);
        assert!(fixture.run_calls().is_empty());
        assert!(!fixture.evidence().join("control-group").exists());
    }

    #[test]
    fn pair_run_after_upgrade_uses_frozen_image() {
        let fixture = fixture();
        let run = fixture.run(CLAUDE_ARGS, &[("FAKE_RUNNING_IMAGE", "sha256:upgraded")]);
        assert_eq!(run.code, 0, "{} {}", run.stdout, run.stderr);
        let (sample, _) = fixture.sample(PAIR_NAME);
        assert_eq!(sample.image_id, RC_IMAGE);
    }

    /// M5 v8：Thala job 的暫存目錄是 `…/j-<id>@<attempt>/tmp`，gate 在其下執行本檔；本機 source 覆寫的
    /// 路徑含 `@` 必須可用（v7 的第一張 cohort 為此在自己的 candidate 順手修過，沒有回到 RC）。
    #[test]
    fn m5_v8_pair_run_source_override_accepts_local_directory_with_at_sign() {
        for file_url in [false, true] {
            let fixture = fixture();
            let moved = fixture.path().join("j-0123456789abcdef@8").join("tmp");
            fs::create_dir_all(&moved).unwrap();
            fs::rename(fixture.path().join("origin.git"), moved.join("origin.git")).unwrap();
            let mut source = moved.join("origin.git").display().to_string();
            if file_url {
                source = format!("file://{source}");
            }
            let run = fixture.run(CLAUDE_ARGS, &[("THALA_M5_PAIR_SOURCE_URL", &source)]);
            assert_eq!(
                run.code, 0,
                "file_url={file_url} {} {}",
                run.stdout, run.stderr
            );
            fixture.sample(PAIR_NAME);
            fixture.assert_clean(&run);
        }
    }

    /// 不是既存本機目錄的覆寫值仍檢查：含認證資訊或非本機 URL 一律拒絕，且不回顯覆寫值。
    #[test]
    fn m5_v8_pair_run_source_override_still_rejects_credentials_and_remote_urls() {
        let secret = concat!("ghp_", "fakefakefakefakefakefake0105");
        let with_credentials = format!("https://builder:{secret}@example.invalid/repo.git");
        for (source, message) in [
            (
                with_credentials.as_str(),
                "FAILED source 覆寫不得含認證資訊",
            ),
            (
                "git@example.invalid:owner/repo.git",
                "FAILED source 覆寫不得含認證資訊",
            ),
            (
                "https://example.invalid/repo.git",
                "FAILED source 覆寫只接受本機路徑或 file:// URL",
            ),
            (
                "file://example.invalid/repo.git",
                "FAILED source 覆寫只接受本機路徑或 file:// URL",
            ),
            ("/nonexistent/origin.git", "FAILED source 覆寫不是本機目錄"),
        ] {
            let fixture = fixture();
            let run = fixture.run(CLAUDE_ARGS, &[("THALA_M5_PAIR_SOURCE_URL", source)]);
            assert_ne!(run.code, 0, "{source}: {} {}", run.stdout, run.stderr);
            let output = format!("{}{}", run.stdout, run.stderr);
            assert!(output.contains(message), "{source}: {output}");
            assert!(!output.contains(secret), "拒絕訊息不得回顯覆寫值: {output}");
            assert!(
                !output.contains("example.invalid"),
                "拒絕訊息不得回顯覆寫值: {output}"
            );
            assert!(fixture.run_calls().is_empty(), "{source}");
        }
    }

    /// 放寬只限「絕對路徑的既存目錄」。相對路徑即使剛好有同名目錄，含 `@` 仍當成認證資訊拒絕；
    /// 絕對路徑的既存目錄若不是 repo，失敗訊息也不得帶出路徑（git 的錯誤輸出不回顯）。
    #[test]
    fn m5_v8_pair_run_source_override_does_not_leak_through_existing_directories() {
        let secret = concat!("ghp_", "fakefakefakefakefakefake0106");
        let name = format!("builder:{secret}@example.invalid:repo");

        // 相對路徑、同名目錄存在（腳本的工作目錄就是夾具根目錄）。
        let relative = fixture();
        fs::create_dir_all(relative.path().join(&name)).unwrap();
        let run = relative.run(CLAUDE_ARGS, &[("THALA_M5_PAIR_SOURCE_URL", &name)]);
        let output = format!("{}{}", run.stdout, run.stderr);
        assert_ne!(run.code, 0, "{output}");
        assert!(
            output.contains("FAILED source 覆寫不得含認證資訊"),
            "{output}"
        );
        assert!(!output.contains(secret), "{output}");
        assert!(relative.run_calls().is_empty());

        // 絕對路徑、目錄存在但不是 repo：通過形式檢查，clone 失敗；輸出不得含該路徑或其中的字樣。
        let absolute = fixture();
        let directory = absolute.path().join(&name);
        fs::create_dir_all(&directory).unwrap();
        let source = directory.display().to_string();
        let run = absolute.run(CLAUDE_ARGS, &[("THALA_M5_PAIR_SOURCE_URL", &source)]);
        let output = format!("{}{}", run.stdout, run.stderr);
        assert_ne!(run.code, 0, "{output}");
        assert!(output.contains("host 端取得 base_commit 失敗"), "{output}");
        assert!(
            !output.contains(secret),
            "git 的錯誤輸出不得回顯來源: {output}"
        );
        assert!(!output.contains("example.invalid"), "{output}");
        assert!(absolute.run_calls().is_empty());
        absolute.assert_clean(&run);
    }

    /// 同一配對已有樣本 → REFUSED，不覆寫、不重跑（不得挑選）。
    #[test]
    fn m5_pair_run_refuses_existing_sample() {
        let fixture = fixture();
        let group = fixture.evidence().join("control-group");
        fs::create_dir_all(&group).unwrap();
        fs::write(group.join(format!("{PAIR_NAME}.json")), "{}").unwrap();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 3, "{}", run.stdout);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        assert_eq!(
            fs::read_to_string(group.join(format!("{PAIR_NAME}.json"))).unwrap(),
            "{}"
        );
        assert!(fixture.run_calls().is_empty());
        fixture.assert_clean(&run);
    }

    /// 保留原驗收名稱；tree 不符改由 host prepare 回 3，完整入口回 REFUSED，不啟動容器。
    #[test]
    fn m5_pair_run_refuses_base_tree_mismatch_in_container() {
        let fixture = fixture();
        let seed = fixture.path().join("seed");
        fs::write(seed.join("README.md"), "moved\n").unwrap();
        git(&seed, fixture.path(), &["commit", "-q", "-am", "next"]);
        git(
            &seed,
            fixture.path(),
            &["push", "-q", "../origin.git", "main"],
        );
        let next = git(&seed, fixture.path(), &["rev-parse", "HEAD"]);
        write_freeze(&fixture.evidence(), &next, &fixture.tree, "full");

        // 單獨執行真正的 host prepare：tree 不符回 3，連 docker 的唯讀查詢也不得呼叫。
        let prepared = Command::new("bash")
            .args([
                "-c",
                r#"source "$1/m5-pair-run.sh"
thala_ctl_m5_pair_run_prepare_source_repo "$2" "$3" "$4" "$5""#,
                "prepare-mismatch",
            ])
            .arg(scripts_dir())
            .arg(fixture.path().join("origin.git"))
            .arg(fixture.path().join("prepare-repo"))
            .args([&next, &fixture.tree])
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", fixture.path().join("bin").display()),
            )
            .env("HOME", fixture.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("DOCKER_LOG", fixture.path().join("docker.log"))
            .output()
            .unwrap();
        assert_eq!(prepared.status.code(), Some(3), "{prepared:?}");
        assert!(fixture.docker_calls().is_empty());

        // 完整入口先查 freeze/image/envelope；拒絕時只能有這些唯讀呼叫，不得 docker run。
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        assert!(run
            .stdout
            .contains("base_commit 的 tree 與 RC image 的 source tree 不符"));
        assert!(fixture.run_calls().is_empty());
        assert!(!fixture
            .evidence()
            .join(format!("control-group/{PAIR_NAME}.json"))
            .exists());
        fixture.assert_clean(&run);
    }

    /// 未設本機來源覆寫時，host git 仍收到固定的 GitHub URL；替身只記錄 argv，不連網。
    #[test]
    fn m5_pair_run_defaults_to_github_source_without_override() {
        let fixture = fixture();
        let git_log = fixture.path().join("git.log");
        write_exe(
            &fixture.path().join("bin/git"),
            r#"#!/usr/bin/env python3
import json, os, sys
with open(os.environ["GIT_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps(sys.argv[1:]) + "\n")
sys.exit(1)
"#,
        );
        let output = Command::new("bash")
            .args([
                "-c",
                r#"set -euo pipefail
source "$1/m5-pair-run.sh"
source_url="$(thala_ctl_m5_pair_run_source_url "$2")"
thala_ctl_m5_pair_run_prepare_source_repo "$source_url" "$3" "$4" "$5""#,
                "default-source",
            ])
            .arg(scripts_dir())
            .arg(SOURCE_REPO)
            .arg(fixture.path().join("prepare-repo"))
            .args([&fixture.base, &fixture.tree])
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", fixture.path().join("bin").display()),
            )
            .env("HOME", fixture.path())
            .env("GIT_LOG", &git_log)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4), "{output:?}");
        let calls: Vec<Vec<String>> = fs::read_to_string(git_log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(
            calls[0],
            vec![
                "clone".to_owned(),
                "--quiet".to_owned(),
                "--no-checkout".to_owned(),
                "--".to_owned(),
                format!("https://github.com/{SOURCE_REPO}.git"),
                fixture.path().join("prepare-repo").display().to_string(),
            ]
        );
        assert!(fixture.docker_calls().is_empty());
    }
    /// C-04：first_review_passed 由參數明確給定，false 也照實寫入（不再固定 false）。
    #[test]
    fn m5_pair_run_records_explicit_first_review_false() {
        let fixture = fixture();
        let run = fixture.run(CLAUDE_ARGS, &[("FAKE_REVIEW", "FAIL")]);
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        let (sample, _) = fixture.sample(PAIR_NAME);
        assert!(!sample.first_review_passed);
        assert_eq!(sample.reviewer.model, "claude-sonnet-5-5");
    }

    /// R104-PE：一次性容器的 Cargo 與帳號環境比照正式 job——CARGO_HOME 是本次 scratch 內、只含指向
    /// image vendor 的離線設定（與 wrapper configure_cargo_vendor 逐字相同）；host uid 不在 image
    /// passwd 時，由 image 原檔補一行並唯讀掛入 /etc/passwd、/etc/group。
    #[test]
    fn m5_pair_run_container_cargo_and_account_match_production_job() {
        let fixture = fixture();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        fixture.assert_clean(&run);

        let cargo = fs::read_to_string(fixture.path().join("prompt.log.cargo")).unwrap();
        let (home, config) = cargo.split_once('\n').unwrap();
        assert!(home.ends_with("/scratch/cargo-home"), "{home}");
        let vendor = fixture.path().join("cargo-vendor");
        assert_eq!(
            config,
            format!(
                "[source.crates-io]\nreplace-with = \"thala-vendored\"\n\n[source.thala-vendored]\ndirectory = {}\n\n[net]\noffline = true\n",
                serde_json::to_string(vendor.to_str().unwrap()).unwrap()
            )
        );

        let reads = fixture.account_reads();
        assert_eq!(reads.len(), 2, "{reads:?}");
        for (call, path) in reads.iter().zip(["/etc/passwd", "/etc/group"]) {
            assert!(
                call.windows(2)
                    .any(|p| p[0] == "--network" && p[1] == "none"),
                "{call:?}"
            );
            assert_eq!(
                call[call.len() - 2..],
                [RC_IMAGE.to_string(), path.to_string()]
            );
        }
        let runs = fixture.run_calls();
        assert_eq!(runs.len(), 1, "{runs:?}");
        for dst in ["/etc/passwd", "/etc/group"] {
            assert!(
                runs[0]
                    .windows(2)
                    .any(|p| p[0] == "--mount" && p[1].ends_with(&format!(",dst={dst},readonly"))),
                "{:?}",
                runs[0]
            );
        }
        let (uid, gid) = ("31001", "31002");
        let passwd: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixture.path().join("docker.log.passwd")).unwrap(),
        )
        .unwrap();
        assert_eq!(passwd["readonly"], true);
        let content = passwd["content"].as_str().unwrap();
        assert!(
            content.starts_with("root:x:0:0:root:/root:/bin/bash\n"),
            "{content}"
        );
        assert!(
            content.ends_with(&format!(
                "thala-m5-control:x:{uid}:{gid}:thala m5 control arm:/scratch/home:/bin/bash\n"
            )),
            "{content}"
        );
        let group: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixture.path().join("docker.log.group")).unwrap(),
        )
        .unwrap();
        assert_eq!(group["readonly"], true);
        assert!(
            group["content"]
                .as_str()
                .unwrap()
                .ends_with(&format!("thala-m5-control:x:{gid}:\n")),
            "{group}"
        );
    }

    #[test]
    fn m5_pair_run_existing_image_uid_gid_leave_account_files_unchanged() {
        let fixture = fixture();
        let run = fixture.run(CLAUDE_ARGS, &[("FAKE_UID", "0"), ("FAKE_GID", "0")]);
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        for (name, expected) in [
            ("passwd", "root:x:0:0:root:/root:/bin/bash\nthala-core:x:20000:20000::/nonexistent:/usr/sbin/nologin\n"),
            ("group", "root:x:0:\nthala-core:x:20000:\n"),
        ] {
            let record: serde_json::Value = serde_json::from_str(
                &fs::read_to_string(fixture.path().join(format!("docker.log.{name}"))).unwrap(),
            )
            .unwrap();
            assert_eq!(record["content"], expected);
            assert_eq!(record["readonly"], true);
        }
        fixture.assert_clean(&run);
    }

    #[test]
    fn m5_pair_run_rejects_invalid_integration_gate_before_builder() {
        for (field, value) in [
            ("id", "unit"),
            ("required_environment", "runner=shell"),
            ("how_to_execute", "bash -c true"),
            ("how_to_execute", "cargo check"),
            ("how_to_execute", "cargo test 'unterminated"),
            ("how_to_execute", ""),
        ] {
            let mut definition: serde_json::Value = serde_json::from_str(INTEGRATION_GATE).unwrap();
            definition[field] = value.into();
            let fixture = fixture_with_gate(&definition.to_string());
            let run = fixture.run(CLAUDE_ARGS, &[]);
            assert_eq!(
                run.code, 4,
                "{field}={value}: stdout={} stderr={}",
                run.stdout, run.stderr
            );
            assert!(
                !fixture.path().join("prompt.log").exists(),
                "builder 已啟動"
            );
            fixture.assert_clean(&run);
        }
    }

    /// R104-PE：image 沒有 vendor 目錄時不得退回唯讀或連網的 Cargo 設定；一次性容器以基礎設施失敗結束。
    #[test]
    fn m5_pair_run_fails_closed_without_image_cargo_vendor() {
        let fixture = fixture();
        fs::remove_dir(fixture.path().join("cargo-vendor")).unwrap();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_ne!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(first_line(&run).starts_with("FAILED"), "{}", run.stdout);
        assert!(!fixture.path().join("prompt.log.cargo").exists());
        fixture.assert_clean(&run);
    }

    const LONG_LIVED_TOKEN: &str = concat!("fixture-long-lived-", "token-value-0123456789");

    /// C-04：claude 有長期 token（來源檔名同 sync-creds 的 `claude/long-lived-token`）時，
    /// 不複製 `.credentials.json`；token 只以 `-e NAME`（不帶值）交給容器，不出現在 argv 或輸出。
    #[test]
    fn m5_pair_run_prefers_long_lived_token_over_oauth_login_file() {
        let fixture = fixture();
        let source = fixture.path().join("cred-src");
        fs::create_dir_all(source.join("claude")).unwrap();
        fs::write(source.join("claude/long-lived-token"), LONG_LIVED_TOKEN).unwrap();
        // 登入檔不存在也能跑：不得再碰它。
        fs::remove_file(fixture.path().join("host/creds/claude/.credentials.json")).unwrap();
        let source_dir = source.display().to_string();
        let run = fixture.run(
            CLAUDE_ARGS,
            &[("THALA_CREDENTIAL_SOURCE", source_dir.as_str())],
        );
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        fixture.assert_clean(&run);
        assert!(!run.stdout.contains(LONG_LIVED_TOKEN) && !run.stderr.contains(LONG_LIVED_TOKEN));
        let runs = fixture.run_calls();
        assert_eq!(runs.len(), 1, "{runs:?}");
        for arg in &runs[0] {
            assert!(!arg.contains(LONG_LIVED_TOKEN), "token 不得進 argv：{arg}");
        }
        assert!(
            runs[0]
                .windows(2)
                .any(|pair| pair[0] == "-e" && pair[1] == "CLAUDE_CODE_OAUTH_TOKEN"),
            "{:?}",
            runs[0]
        );
        let env = fs::read_to_string(fixture.path().join("prompt.log.env")).unwrap();
        assert_eq!(env.trim(), "token-env-set");
    }

    /// 環境變數 `CLAUDE_CODE_OAUTH_TOKEN` 同樣被優先採用；形狀不合就拒絕且不回顯內容。
    #[test]
    fn m5_pair_run_long_lived_token_env_and_shape_check() {
        let first = fixture();
        fs::remove_file(first.path().join("host/creds/claude/.credentials.json")).unwrap();
        let run = first.run(
            CLAUDE_ARGS,
            &[("CLAUDE_CODE_OAUTH_TOKEN", LONG_LIVED_TOKEN)],
        );
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(!run.stdout.contains(LONG_LIVED_TOKEN));
        let env = fs::read_to_string(first.path().join("prompt.log.env")).unwrap();
        assert_eq!(env.trim(), "token-env-set");

        let other = fixture();
        let bad = "bad token with spaces";
        let run = other.run(CLAUDE_ARGS, &[("CLAUDE_CODE_OAUTH_TOKEN", bad)]);
        assert_eq!(run.code, 3, "{}", run.stdout);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        assert!(!run.stdout.contains(bad) && !run.stderr.contains(bad));
        assert!(other.run_calls().is_empty());
    }

    /// 沒有長期 token 時維持舊行為（host creds 的登入檔），且不設 token 環境變數。
    #[test]
    fn m5_pair_run_without_long_lived_token_keeps_staged_credentials_file() {
        let fixture = fixture();
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
        let runs = fixture.run_calls();
        assert!(!runs[0].iter().any(|arg| arg == "CLAUDE_CODE_OAUTH_TOKEN"));
        let env = fs::read_to_string(fixture.path().join("prompt.log.env")).unwrap();
        assert_eq!(env.trim(), "");
    }
}
