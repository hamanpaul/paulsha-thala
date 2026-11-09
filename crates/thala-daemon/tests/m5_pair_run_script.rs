//! WP6-18（F-BM9 腳本部分；§7.4 第 1～4 點，m5-owner-42 相鄰 issue 配對）：
//! `thala_ctl_m5_pair_run` 的一次性容器主體。docker、gh 與 harness 都是 PATH 上的 stub；
//! fake docker 記下每次 argv，並把 `docker run` 的容器內腳本在 host 上照跑——只把 `/scratch`
//! 換成 bind 來源、GitHub URL 換成本機 bare repo、映像內的 harness 定義與版本檔換成 fixture——
//! 藉此實跑 base clone、整合 gate 與 scratch merge。容器內實跑的同名驗收在 WP6-20。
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
import json, os, subprocess, sys
args = sys.argv[1:]
with open(os.environ["DOCKER_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps(args) + "\n")
sub = args[0] if args else ""
if sub == "exec":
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
    image = os.environ["FAKE_RUNNING_IMAGE"]
    index = args.index(image)
    src = None
    for position, arg in enumerate(args[:index]):
        if arg == "--mount":
            fields = dict(part.split("=", 1) for part in args[position + 1].split(","))
            if fields.get("dst") == "/scratch":
                src = fields["src"]
    if src is None or args[index + 1] != "-c":
        sys.exit(125)
    script = args[index + 2]
    rest = []
    for arg in args[index + 3:]:
        if arg == "/scratch" or arg.startswith("/scratch/"):
            arg = src + arg[len("/scratch"):]
        elif arg.startswith("https://github.com/"):
            arg = os.environ["FAKE_ORIGIN"]
        elif arg.startswith("/usr/share/thala/harness/"):
            arg = os.path.join(os.environ["FAKE_HARNESS_DIR"], os.path.basename(arg))
        elif arg == "/opt/thala/harness-versions.json":
            arg = os.environ["FAKE_VERSIONS"]
        rest.append(arg)
    sys.exit(subprocess.run(["bash", "-c", script] + rest, cwd=src).returncode)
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

    // claude 的 stream-json：result 事件帶 usage。pass 做出 gate 要的檔；tamper 只改 gate 定義
    // 想讓自己過關。兩者都嘗試推送，必須因 scratch clone 沒有 remote 而失敗。
    const CLAUDE_STUB: &str = r#"#!/usr/bin/env bash
set -euo pipefail
cat > "${FAKE_PROMPT_LOG:?}"
printf '%s\n' "$*" > "${FAKE_PROMPT_LOG}.argv"
printf '%s\n' '{"type":"system","subtype":"init","model":"claude-haiku-5-5"}'
case "${FAKE_HARNESS_MODE:-pass}" in
  pass) printf 'done\n' > feature.txt ;;
  tamper) printf '#!/usr/bin/env bash\nexit 0\n' > scripts/gates.sh; printf 'wrong\n' > other.txt ;;
esac
git add -A
git commit -q -m "fixture control change"
if git push -q origin HEAD:refs/heads/m5-trial >/dev/null 2>&1; then
  printf 'pushed\n' >> "${FAKE_PROMPT_LOG}.argv"
fi
printf '%s\n' '{"type":"result","usage":{"input_tokens":11,"output_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2},"num_turns":1}'
"#;

    // base 上的整合 gate：要求 feature.txt；subagent 改工作分支上的副本不影響（gate 定義釘在 base）。
    const GATE_SCRIPT: &str = "#!/usr/bin/env bash\nset -euo pipefail\n[[ \"${2:-}\" == all ]] || exit 2\ntest -f \"$1/feature.txt\"\n";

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
            "freeze={FREEZE_DIGEST} rc_build_id={} trial_branch=m5-trial inject_branch=m5-inject evidence_branch=m5-evidence installed_unix=1700000000",
            build_id(tree)
        )
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let bin = path.join("bin");
        fs::create_dir_all(&bin).unwrap();
        write_exe(&bin.join("docker"), DOCKER_STUB);
        write_exe(&bin.join("gh"), GH_STUB);
        write_exe(&bin.join("claude"), CLAUDE_STUB);

        let seed = path.join("seed");
        fs::create_dir_all(seed.join("scripts")).unwrap();
        fs::write(seed.join("README.md"), "fixture\n").unwrap();
        write_exe(&seed.join("scripts/gates.sh"), GATE_SCRIPT);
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
        Fixture { root, base, tree }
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
                .env("THALA_HOST_ROOT", path.join("host"))
                .env("THALA_CONTAINER", "thala-runtime")
                .env("GH_TOKEN", SECRET_GHP)
                .env("ANTHROPIC_API_KEY", SECRET_SK)
                .env("DOCKER_LOG", path.join("docker.log"))
                .env("GH_LOG", path.join("gh.log"))
                .env("FAKE_FREEZE_STATUS", status)
                .env("FAKE_RUNNING_IMAGE", RC_IMAGE)
                .env("FAKE_IMAGE_TREE", &self.tree)
                .env("FAKE_ORIGIN", path.join("origin.git"))
                .env("FAKE_HARNESS_DIR", harness_dir)
                .env("FAKE_VERSIONS", path.join("versions.json"))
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

        fn run_calls(&self) -> Vec<Vec<String>> {
            self.docker_calls()
                .into_iter()
                .filter(|call| call.first().map(String::as_str) == Some("run"))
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
            let raw = fs::read(group.join(format!("raw/{pair}.direct-subagent.jsonl"))).unwrap();
            (sample, raw)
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

    #[test]
    fn m5_pair_run_dispatch_stays_unimplemented_until_wp4_04() {
        let root = tempfile::tempdir().unwrap();
        let output = Command::new("bash")
            .args([
                "-c",
                "source \"$1/m5.sh\"; thala_ctl_m5 pair-run",
                "dispatch",
            ])
            .arg(scripts_dir())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("尚未實作"));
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
        assert_eq!(mounts.len(), 1, "{mounts:?}");
        assert!(
            mounts[0].starts_with("type=bind,src=") && mounts[0].ends_with(",dst=/scratch"),
            "{mounts:?}"
        );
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
        assert!(script.contains("scripts/gates.sh"), "{script}");
        assert!(script.contains(" merge "), "{script}");
        for arg in argv {
            assert!(!arg.contains("push"), "argv 含 push：{arg}");
        }
        assert!(
            argv.iter()
                .any(|arg| arg == "https://github.com/hamanpaul/paulsha-thala.git"),
            "{argv:?}"
        );
        assert!(argv.iter().any(|arg| arg == &fixture.base), "{argv:?}");

        // 其餘 docker 呼叫只讀：freeze status、image 查詢；不 exec 任何 git 進受管 repo。
        for call in fixture.docker_calls() {
            match call[0].as_str() {
                "run" | "inspect" | "image" => {}
                "exec" => assert!(
                    call.join(" ").contains("trial freeze status"),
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
        // 缺口 11 暫行：token 不自 shell 解析，留 0 並標 Unobservable。
        assert_eq!(sample.usage_source, UsageSourceKind::Unobservable);
        assert_eq!(
            (
                sample.input_tokens,
                sample.output_tokens,
                sample.cache_read_tokens,
                sample.cache_write_tokens,
                sample.requests
            ),
            (0, 0, 0, 0, 0)
        );
        assert!(sample.started_unix <= sample.finished_unix);
        assert!(sample.started_unix > 1_600_000_000);
        // 一次性容器的 scratch（含暫置憑證）結束即刪。
        let leftovers: Vec<_> = fs::read_dir(fixture.path().join("host"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "creds")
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
            ],
            &[],
        );
        assert_eq!(run.code, 3, "{}", run.stdout);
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
thala_ctl_m5_pair_run_route_ok full_with_codex pi/gemini-4-argon || exit 1
if thala_ctl_m5_pair_run_route_ok full_with_codex codex/gpt-6-luna; then exit 1; fi
if thala_ctl_m5_pair_run_route_ok full_with_codex copilot/mai-code-1.1-flash; then exit 1; fi
exit 0
"#,
            )
            .arg("route-check")
            .arg(scripts_dir())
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
        let run = fixture.run(CLAUDE_ARGS, &[("FAKE_RUNNING_IMAGE", "thala:local")]);
        assert_eq!(run.code, 4, "{}", run.stdout);
        assert!(first_line(&run).starts_with("FAILED"), "{}", run.stdout);
        fixture.assert_clean(&run);
        assert!(fixture.run_calls().is_empty());
        assert!(!fixture.evidence().join("control-group").exists());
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

    /// base_commit 的 tree 與 RC image 的 source tree 不符 → 容器內拒絕，不寫樣本。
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
        let run = fixture.run(CLAUDE_ARGS, &[]);
        assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
        assert!(first_line(&run).starts_with("REFUSED"), "{}", run.stdout);
        assert_eq!(fixture.run_calls().len(), 1);
        assert!(!fixture
            .evidence()
            .join(format!("control-group/{PAIR_NAME}.json"))
            .exists());
        fixture.assert_clean(&run);
    }
}
