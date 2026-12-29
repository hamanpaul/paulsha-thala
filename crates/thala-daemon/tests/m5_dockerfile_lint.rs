//! F-ISO11（規格 §12.2、§13.5 第 16 列）：
//! 驗證 prod、ci-release、ci-test 三種 image 各有 `/opt/thala/bin/thala-isolation-probe`，
//! mode 0555、owner root、不可寫；`builtin-release` 的 binaries 摘要含之；
//! 以 `--entrypoint` 執行它不帶參數 → 印用法、退出碼 2。
//!
//! 包含：
//! 1. probe binary 本地直接執行驗證（無參數、額外參數、空/無效 stdin 皆退出碼 2 並輸出用法）。
//! 2. `thala-builtin-release.py` 內建摘要包含 probe binary 之驗證（正反例）。
//! 3. Dockerfile 各 stage 建置、複製、chmod 0555、chmod a-w 順序與不可竄改檢查。
//! 4. 真 container image 驗收明確 ignore，由 WP18 以 docker/tests/m5-isolation-egress.sh 執行。

#[path = "common/writable.rs"]
mod writable;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use thala_daemon::release::{DAEMON_PROTOCOL, MONITOR_WIRE};

fn dockerfile_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/Dockerfile")
        .canonicalize()
        .expect("canonicalize docker/Dockerfile path")
}

/// 驗證 compiled `thala-isolation-probe` binary 的退出碼與用法輸出契約。
fn verify_isolation_probe_binary_behavior() {
    let binary = env!("CARGO_BIN_EXE_thala-isolation-probe");

    // 1. 無參數執行（非 TTY / 空 stdin）→ 印用法、退出碼 2、stdout 為空
    let output = Command::new(binary)
        .stdin(Stdio::null())
        .output()
        .expect("execute thala-isolation-probe without args");
    assert_eq!(
        output.status.code(),
        Some(2),
        "exit code must be 2 when executed with no arguments"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("用法：thala-isolation-probe < probe-input.json"),
        "stderr must contain usage, got: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    // 2. 帶任意自由參數 → 視為用法錯誤，退出碼 2、印用法
    let output_with_arg = Command::new(binary)
        .args(["--unexpected-flag"])
        .stdin(Stdio::null())
        .output()
        .expect("execute thala-isolation-probe with args");
    assert_eq!(
        output_with_arg.status.code(),
        Some(2),
        "exit code must be 2 when executed with unexpected arguments"
    );
    let stderr_arg = String::from_utf8_lossy(&output_with_arg.stderr);
    assert!(
        stderr_arg.contains("用法：thala-isolation-probe < probe-input.json"),
        "stderr must contain usage, got: {stderr_arg}"
    );
    assert!(output_with_arg.stdout.is_empty(), "stdout must be empty");

    // 3. stdin 送入不合法 JSON → 退出碼 2、印用法
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thala-isolation-probe");
    {
        let mut stdin = child.stdin.take().expect("open child stdin");
        stdin
            .write_all(b"{not valid json")
            .expect("write malformed json");
    }
    let output_invalid_json = child
        .wait_with_output()
        .expect("wait thala-isolation-probe with invalid json");
    assert_eq!(
        output_invalid_json.status.code(),
        Some(2),
        "exit code must be 2 when stdin is invalid json"
    );
    let stderr_invalid = String::from_utf8_lossy(&output_invalid_json.stderr);
    assert!(
        stderr_invalid.contains("用法：thala-isolation-probe < probe-input.json"),
        "stderr must contain usage on invalid json, got: {stderr_invalid}"
    );
    assert!(
        output_invalid_json.stdout.is_empty(),
        "stdout must be empty"
    );
}

/// 驗證 Dockerfile 中的 `thala-builtin-release.py` 產生的 builtin-release 會納入 probe binary。
fn verify_builtin_release_includes_isolation_probe() {
    let dockerfile_path = dockerfile_path();
    let content = fs::read_to_string(&dockerfile_path).expect("read docker/Dockerfile");

    let generator = content
        .split_once("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n")
        .expect("find thala-builtin-release.py in Dockerfile")
        .1
        .split_once("\nPY")
        .expect("end of thala-builtin-release.py")
        .0;

    // 正例：mock 目錄內包含 thala-core 與 thala-isolation-probe
    let temp_dir = tempfile::tempdir().expect("create tempdir");
    let root = temp_dir.path();
    let _builtin = writable::WritableTreeGuard::new(&root.join("builtin-release"));
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");

    let core_path = bin_dir.join("thala-core");
    let fake_core = format!(
        "#!/bin/sh\nif [ \"$1\" = --release-manifest ]; then printf '%s\\n' '{{\"schema_version\":{},\"daemon_protocol\":{DAEMON_PROTOCOL},\"monitor_wire\":{MONITOR_WIRE},\"envelope_format\":1,\"terminal_contract\":1,\"stage_contract\":1}}'; exit 0; fi\nprintf '%s\\n' '{{\"build_flavor\":\"{}\",\"source_tree\":\"1234567890abcdef1234567890abcdef12345678\"}}'\n",
        thala_store::migrate::MIGRATIONS.last().unwrap().0 + u32::from(cfg!(feature = "test-support")), if cfg!(feature = "test-support") { "test_support" } else { "release" }
    );
    fs::write(&core_path, &fake_core).expect("write fake thala-core");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&core_path, fs::Permissions::from_mode(0o555))
            .expect("chmod fake core");
    }

    fs::copy(
        env!("CARGO_BIN_EXE_thala-daemon"),
        bin_dir.join("thala-daemon"),
    )
    .unwrap();
    let probe_src = Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe"));
    let probe_dst = bin_dir.join("thala-isolation-probe");
    fs::copy(probe_src, &probe_dst).expect("copy thala-isolation-probe to mock bin");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&probe_dst, fs::Permissions::from_mode(0o555))
            .expect("chmod fake probe");
    }

    fs::write(root.join("harness-versions.json"), b"{}").expect("write harness-versions.json");

    let py_output = Command::new("python3")
        .args(["-c", generator])
        .arg(root)
        .output()
        .expect("run thala-builtin-release.py");
    assert!(
        py_output.status.success(),
        "thala-builtin-release.py execution failed: {}",
        String::from_utf8_lossy(&py_output.stderr)
    );

    let builtin_dir = root.join("builtin-release");
    assert!(
        builtin_dir.join("manifest.json").exists(),
        "manifest.json must be generated"
    );
    // M5 B-2：內建 release 的 schema 必須等於一般初始化（MIGRATIONS）建出的 DB 版本。
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(builtin_dir.join("manifest.json")).expect("read manifest.json"),
    )
    .expect("parse manifest.json");
    let real_schema = thala_store::migrate::MIGRATIONS
        .last()
        .map(|migration| migration.0)
        .expect("MIGRATIONS 不可為空");
    assert_eq!(
        manifest["schema_version"], real_schema,
        "內建 release 的 schema_version 必須等於 MIGRATIONS 的最新版本"
    );
    assert!(!generator.contains("SCHEMA_VERSION"));
    for line in generator
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
    {
        for name in ["schema_version", "migration_target"] {
            if let Some((_, value)) = line.split_once(&format!("{name}=")) {
                assert!(
                    !value.trim_start().starts_with(|c: char| c.is_ascii_digit()),
                    "schema 版本不得寫死：{line}"
                );
            }
        }
    }
    // 協定常數是 image 建置常數（M4 spec 4.6／9.2），腳本內的字面值要與 Rust 端同步。
    // 把 MONITOR_WIRE 暫改成 4 時，此斷言會失敗。
    assert!(
        generator.contains(&format!("daemon_protocol={DAEMON_PROTOCOL}")),
        "產生器的 daemon_protocol 要跟 thala_daemon::release::DAEMON_PROTOCOL（{DAEMON_PROTOCOL}）同步"
    );
    assert!(
        generator.contains(&format!("monitor_wire={MONITOR_WIRE}")),
        "產生器的 monitor_wire 要跟 thala_daemon::release::MONITOR_WIRE（{MONITOR_WIRE}）同步"
    );
    // test-support 的 thala-core 自報 schema 含 fixture 7；內建 release 仍須是一般初始化的版本。
    let fake_test_support = format!(
        "#!/bin/sh\nif [ \"$1\" = --release-manifest ]; then printf '%s\\n' '{{\"schema_version\":{},\"daemon_protocol\":{DAEMON_PROTOCOL},\"monitor_wire\":{MONITOR_WIRE},\"envelope_format\":1,\"terminal_contract\":1,\"stage_contract\":1}}'; exit 0; fi\nprintf '%s\\n' '{{\"build_flavor\":\"test_support\",\"source_tree\":\"1234567890abcdef1234567890abcdef12345678\"}}'\n",
        real_schema + 1
    );
    let test_support_root = tempfile::tempdir().expect("create tempdir");
    let _support =
        writable::WritableTreeGuard::new(&test_support_root.path().join("builtin-release"));
    let test_support_bin = test_support_root.path().join("bin");
    fs::create_dir_all(&test_support_bin).expect("create bin dir");
    fs::write(test_support_bin.join("thala-core"), fake_test_support).expect("write fake core");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            test_support_bin.join("thala-core"),
            fs::Permissions::from_mode(0o555),
        )
        .expect("chmod fake core");
    }
    fs::copy(
        env!("CARGO_BIN_EXE_thala-daemon"),
        test_support_bin.join("thala-daemon"),
    )
    .unwrap();
    fs::write(
        test_support_root.path().join("harness-versions.json"),
        b"{}",
    )
    .expect("write harness-versions.json");
    let output = Command::new("python3")
        .args(["-c", generator])
        .arg(test_support_root.path())
        .output()
        .expect("run generator for test-support");
    assert!(
        output.status.success(),
        "test-support generator failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let test_support_manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(
            test_support_root
                .path()
                .join("builtin-release/manifest.json"),
        )
        .expect("read test-support manifest"),
    )
    .expect("parse test-support manifest");
    assert_eq!(test_support_manifest["schema_version"], real_schema);
    assert_eq!(test_support_manifest["build_flavor"], "test_support");
    assert!(
        builtin_dir.join("image-build-id").exists(),
        "image-build-id must be generated"
    );

    let verify_script = r#"
import hashlib, json, pathlib, sys

root = pathlib.Path(sys.argv[1])
builtin = root / 'builtin-release'
image_build_id = (builtin / 'image-build-id').read_text().strip()

probe_bytes = (root / 'bin/thala-isolation-probe').read_bytes()
probe_digest = hashlib.sha256(probe_bytes).hexdigest()

digests = {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
           for p in sorted((root / 'bin').iterdir()) if p.is_file()}

assert 'thala-isolation-probe' in digests, 'thala-isolation-probe missing from digests'
assert digests['thala-isolation-probe'] == probe_digest, 'probe digest mismatch'

identity = dict(source_tree='1234567890abcdef1234567890abcdef12345678',
                binaries=digests,
                harness_versions={})
expected_build_id = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
assert image_build_id == expected_build_id, f'build_id mismatch: {image_build_id} != {expected_build_id}'
"#;

    let verify_output = Command::new("python3")
        .args(["-c", verify_script])
        .arg(root)
        .output()
        .expect("run verify script");
    assert!(
        verify_output.status.success(),
        "builtin-release verification failed: {}",
        String::from_utf8_lossy(&verify_output.stderr)
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&builtin_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            dir_mode, 0o555,
            "builtin-release directory must be mode 0555"
        );
        let manifest_mode = fs::metadata(builtin_dir.join("manifest.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(manifest_mode, 0o444, "manifest.json must be mode 0444");
        let id_mode = fs::metadata(builtin_dir.join("image-build-id"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(id_mode, 0o444, "image-build-id must be mode 0444");
    }

    // 反例：若 bin 中缺少 thala-isolation-probe，生成的 image-build-id 必然不同（漏收偵測）
    let temp_dir_negative = tempfile::tempdir().expect("create tempdir negative");
    let root_neg = temp_dir_negative.path();
    let _negative = writable::WritableTreeGuard::new(&root_neg.join("builtin-release"));
    let bin_dir_neg = root_neg.join("bin");
    fs::create_dir_all(&bin_dir_neg).expect("create bin dir negative");

    let core_path_neg = bin_dir_neg.join("thala-core");
    fs::write(&core_path_neg, fake_core).expect("write fake thala-core");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&core_path_neg, fs::Permissions::from_mode(0o555)).unwrap();
    }
    fs::copy(
        env!("CARGO_BIN_EXE_thala-daemon"),
        bin_dir_neg.join("thala-daemon"),
    )
    .unwrap();
    fs::write(root_neg.join("harness-versions.json"), b"{}").unwrap();

    let py_output_neg = Command::new("python3")
        .args(["-c", generator])
        .arg(root_neg)
        .output()
        .expect("run thala-builtin-release.py negative");
    assert!(py_output_neg.status.success());

    let image_build_id_pos = fs::read_to_string(builtin_dir.join("image-build-id")).unwrap();
    let image_build_id_neg =
        fs::read_to_string(root_neg.join("builtin-release/image-build-id")).unwrap();
    assert_ne!(
        image_build_id_pos.trim(),
        image_build_id_neg.trim(),
        "omitting thala-isolation-probe must produce a different image-build-id"
    );
}

/// 靜態檢查 Dockerfile 中各 stage 的建置、複製、chmod 0555、chmod a-w 順序與不可竄改性。
fn verify_dockerfile_stages_for_isolation_probe() {
    let path = dockerfile_path();
    let content = fs::read_to_string(&path).expect("read docker/Dockerfile");

    let stages: Vec<&str> = content.split("FROM ").collect();

    let mut builder_found = false;
    let mut test_builder_found = false;
    let mut prod_found = false;
    let mut ci_release_found = false;
    let mut ci_test_found = false;

    for stage in stages.iter().skip(1) {
        let first_line = stage.lines().next().unwrap_or_default();
        if first_line.contains("AS builder") {
            builder_found = true;
            assert!(
                stage.contains("--bin thala-isolation-probe"),
                "builder stage must include --bin thala-isolation-probe in cargo build"
            );
        } else if first_line.contains("AS test-builder") {
            test_builder_found = true;
            assert!(
                stage.contains("--bin thala-isolation-probe"),
                "test-builder stage must include --bin thala-isolation-probe in cargo build"
            );
        } else if first_line.contains("AS prod") {
            prod_found = true;
            check_runtime_stage(
                stage,
                "prod",
                "COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe",
                true,
            );
        } else if first_line.contains("AS ci-release") {
            ci_release_found = true;
            check_runtime_stage(
                stage,
                "ci-release",
                "COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe",
                false,
            );
        } else if first_line.contains("AS ci-test") {
            ci_test_found = true;
            check_runtime_stage(
                stage,
                "ci-test",
                "COPY --from=test-builder /workspace/target/test-support/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe",
                false,
            );
        }
    }

    assert!(builder_found, "builder stage not found");
    assert!(test_builder_found, "test-builder stage not found");
    assert!(prod_found, "prod stage not found");
    assert!(ci_release_found, "ci-release stage not found");
    assert!(ci_test_found, "ci-test stage not found");
}

fn check_runtime_stage(stage: &str, flavor: &str, expected_copy: &str, forbid_fake_harness: bool) {
    let copy_pos = stage
        .find(expected_copy)
        .unwrap_or_else(|| panic!("{flavor} stage must contain '{expected_copy}'"));

    let chmod_pos = stage
        .find("chmod 0555 /opt/thala/bin/*")
        .unwrap_or_else(|| panic!("{flavor} stage must contain 'chmod 0555 /opt/thala/bin/*'"));

    let builtin_pos = stage
        .find("python3 /usr/local/libexec/thala-builtin-release.py /opt/thala")
        .unwrap_or_else(|| panic!("{flavor} stage must execute thala-builtin-release.py"));

    let ro_pos = stage
        .find("chmod -R a-w /opt/thala")
        .unwrap_or_else(|| panic!("{flavor} stage must contain 'chmod -R a-w /opt/thala'"));

    // 順序驗證：先 COPY，後執行 builtin-release 與 chmod 0555，最後 chmod a-w
    assert!(
        copy_pos < builtin_pos,
        "{flavor} stage: COPY thala-isolation-probe must precede builtin-release generator"
    );
    assert!(
        copy_pos < chmod_pos,
        "{flavor} stage: COPY thala-isolation-probe must precede chmod 0555"
    );
    assert!(
        builtin_pos <= ro_pos,
        "{flavor} stage: builtin-release must precede or accompany chmod a-w"
    );

    // 檢查 chmod a-w 之後沒有任何刪除或改 mode 的破壞性指令
    let rest = &stage[ro_pos..];
    assert!(
        !rest.contains("rm ") && !rest.contains("unlink ") && !rest.contains("rmdir "),
        "{flavor} stage: must not delete /opt/thala binaries after chmod a-w"
    );
    assert!(
        !rest.contains("chmod ") || rest.contains("chmod 0555") || rest.contains("chmod -R a-w"),
        "{flavor} stage: must not modify /opt/thala permissions after protecting it"
    );

    if forbid_fake_harness {
        assert!(
            !stage.contains("thala-fake-harness"),
            "{flavor} stage must never contain test-support binary thala-fake-harness"
        );
    }
}

/// 對實際 prod／ci-release／ci-test 映像檔執行驗收；缺任一輸入直接失敗（WP18）。
fn verify_real_container_images() {
    let images = [
        (
            "prod",
            std::env::var("THALA_IMAGE_PROD")
                .expect("THALA_IMAGE_PROD required for WP18 acceptance"),
        ),
        (
            "ci-release",
            std::env::var("THALA_IMAGE_CI_RELEASE")
                .expect("THALA_IMAGE_CI_RELEASE required for WP18 acceptance"),
        ),
        (
            "ci-test",
            std::env::var("THALA_IMAGE_CI_TEST")
                .expect("THALA_IMAGE_CI_TEST required for WP18 acceptance"),
        ),
    ];

    for (flavor, image) in images {
        // 1. 檢查 flavor 標籤
        let inspect_output = Command::new("docker")
            .args([
                "image",
                "inspect",
                "--format",
                "{{index .Config.Labels \"thala.flavor\"}}",
                &image,
            ])
            .output()
            .unwrap_or_else(|e| panic!("failed to run docker inspect for {image}: {e}"));
        assert!(
            inspect_output.status.success(),
            "docker inspect failed for {image}: {}",
            String::from_utf8_lossy(&inspect_output.stderr)
        );
        let actual_flavor = String::from_utf8_lossy(&inspect_output.stdout)
            .trim()
            .to_string();
        assert_eq!(
            actual_flavor, flavor,
            "image {image} flavor label expected {flavor}, got {actual_flavor}"
        );

        // 2. 以 --entrypoint 執行它不帶參數 → 印用法、退出碼 2（規格 §12 F-ISO11）
        let run_output = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                "--entrypoint",
                "/opt/thala/bin/thala-isolation-probe",
                &image,
            ])
            .output()
            .unwrap_or_else(|e| panic!("failed to run docker container for {image}: {e}"));
        assert_eq!(
            run_output.status.code(),
            Some(2),
            "docker run {image} --entrypoint /opt/thala/bin/thala-isolation-probe without args must exit with code 2"
        );
        let stderr = String::from_utf8_lossy(&run_output.stderr);
        assert!(
            stderr.contains("用法：thala-isolation-probe < probe-input.json"),
            "stderr must contain usage: {stderr}"
        );
        assert!(
            run_output.stdout.is_empty(),
            "stdout must be empty, got: {}",
            String::from_utf8_lossy(&run_output.stdout)
        );

        // 3. 檔案存在、mode 0555、owner root、不可寫、builtin-release 的 binaries 摘要含之
        let probe_sh = r#"
set -eu
file="/opt/thala/bin/thala-isolation-probe"
test -f "$file"

# mode 0555, owner root (uid 0, gid 0)
stat_info="$(stat -c "%u %g %a" "$file")"
test "$stat_info" = "0 0 555"

# 不可寫
test ! -w "$file"

# builtin-release 存在
test -f /opt/thala/builtin-release/manifest.json
test -f /opt/thala/builtin-release/image-build-id

# 內建摘要含之
python3 - <<'PY'
import hashlib, json, pathlib, subprocess

probe_path = pathlib.Path('/opt/thala/bin/thala-isolation-probe')
assert probe_path.is_file(), 'probe binary missing'
digest = hashlib.sha256(probe_path.read_bytes()).hexdigest()

root = pathlib.Path('/opt/thala')
harness_versions = json.loads((root / 'harness-versions.json').read_text())
digests = {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
           for p in sorted((root / 'bin').iterdir()) if p.is_file()}

assert 'thala-isolation-probe' in digests, 'thala-isolation-probe not in bin digests'
assert digests['thala-isolation-probe'] == digest, 'digest mismatch'

core_info = json.loads(subprocess.check_output(['/opt/thala/bin/thala-core', '--build-info']))
source = core_info['source_tree']

identity = dict(source_tree=source, binaries=digests, harness_versions=harness_versions)
expected_id = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
actual_id = (root / 'builtin-release/image-build-id').read_text().strip()
assert actual_id == expected_id, f'image-build-id mismatch: {actual_id} != {expected_id}'
PY
"#;

        let verify_output = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                // root 對 0555 檔案的 `test -w` 一律為真；以非特權 UID 驗「不可寫」才有意義（prod image 預設使用者是 root）。
                "--user",
                "65534:65534",
                "--entrypoint",
                "/bin/sh",
                &image,
                "-c",
                probe_sh,
            ])
            .output()
            .unwrap_or_else(|e| panic!("failed to run verification script in {image}: {e}"));
        assert!(
            verify_output.status.success(),
            "image {image} verification failed: {}\nstdout: {}",
            String::from_utf8_lossy(&verify_output.stderr),
            String::from_utf8_lossy(&verify_output.stdout)
        );
    }
}

#[test]
fn m5_iso11_binary_no_args_exit_code_2() {
    verify_isolation_probe_binary_behavior();
}

// The generator executes a POSIX shell fixture for Linux container images.
#[cfg_attr(windows, ignore = "requires POSIX shell executables for Linux images")]
#[test]
fn m5_iso11_builtin_release_includes_isolation_probe_digest() {
    verify_builtin_release_includes_isolation_probe();
}

#[test]
fn m5_iso11_dockerfile_stages_copy_and_protect_isolation_probe() {
    verify_dockerfile_stages_for_isolation_probe();
}

// The generator executes a POSIX shell fixture for Linux container images.
#[cfg_attr(windows, ignore = "requires POSIX shell executables for Linux images")]
#[test]
fn m5_iso11_image_acceptance_is_ignored_and_requires_all_images() {
    let name = "m5_iso11_image_contains_isolation_probe_0555";
    let executable = std::env::current_exe().unwrap();
    let listed = Command::new(&executable)
        .args([name, "--exact", "--ignored", "--list"])
        .output()
        .unwrap();
    assert!(listed.status.success());
    assert!(
        String::from_utf8_lossy(&listed.stdout)
            .lines()
            .any(|line| line == format!("{name}: test")),
        "image acceptance must be explicitly ignored, not reported as passed"
    );
    let variables = [
        "THALA_IMAGE_PROD",
        "THALA_IMAGE_CI_RELEASE",
        "THALA_IMAGE_CI_TEST",
    ];
    for missing in variables {
        let mut command = Command::new(&executable);
        command.args([name, "--exact", "--ignored", "--nocapture"]);
        for variable in variables {
            command.env(variable, "unused-image");
        }
        let out = command.env_remove(missing).output().unwrap();
        assert!(!out.status.success(), "missing {missing} must fail");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(missing),
            "all image inputs must be checked before Docker: {out:?}"
        );
    }
}

/// F-ISO11 總成 fixture（規格 §12.2、§13.5 第 16 列）：
/// 綜合驗證 probe binary 契約、builtin-release 摘要納入、Dockerfile 階層保護與實體映像檔檢驗。
#[test]
#[ignore = "需本地 prod／ci-release／ci-test 三種真 image 與 Docker；由 WP18 執行 docker/tests/m5-isolation-egress.sh"]
fn m5_iso11_image_contains_isolation_probe_0555() {
    verify_isolation_probe_binary_behavior();
    verify_builtin_release_includes_isolation_probe();
    verify_dockerfile_stages_for_isolation_probe();
    verify_real_container_images();
}

const JUDGMENT_PROXY_BUILD_FLAG: &str = "--bin thala-judgment-proxy";
const JUDGMENT_PROXY_PROD_COPY: &str =
    "COPY --from=builder /workspace/target/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy";
const JUDGMENT_PROXY_CI_RELEASE_COPY: &str =
    "COPY --from=builder /workspace/target/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy";
const JUDGMENT_PROXY_CI_TEST_COPY: &str = "COPY --from=test-builder /workspace/target/test-support/release/thala-judgment-proxy /opt/thala/bin/thala-judgment-proxy";
const ISOLATION_PROBE_PROD_COPY: &str =
    "COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe";
const ISOLATION_PROBE_CI_RELEASE_COPY: &str =
    "COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe";
const ISOLATION_PROBE_CI_TEST_COPY: &str = "COPY --from=test-builder /workspace/target/test-support/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe";

/// F-JPX6 靜態半邊（規格 §10.6 第 1 點 r6（N1）、§13.5 第 16 列）：
/// builder 與 test-builder 的 cargo build 在 `--bin thala-isolation-probe` 之後加 `--bin thala-judgment-proxy`；
/// prod、ci-release 在 probe COPY 下一行 COPY `thala-judgment-proxy`；ci-test 自 test-builder 取得；
/// 每個 COPY 都在 `chmod 0555 /opt/thala/bin/*`、builtin-release 生成器與 `chmod -R a-w /opt/thala` 之前。
fn verify_dockerfile_stages_for_judgment_proxy() {
    let path = dockerfile_path();
    let content = fs::read_to_string(&path).expect("read docker/Dockerfile");

    let mut seen = Vec::new();
    for stage in content.split("FROM ").skip(1) {
        let first_line = stage.lines().next().unwrap_or_default();
        if first_line.contains("AS builder") || first_line.contains("AS test-builder") {
            let label = if first_line.contains("AS builder") {
                "builder"
            } else {
                "test-builder"
            };
            let probe_pos = stage
                .find("--bin thala-isolation-probe")
                .unwrap_or_else(|| panic!("{label} stage must build thala-isolation-probe"));
            let proxy_pos = stage
                .find(JUDGMENT_PROXY_BUILD_FLAG)
                .unwrap_or_else(|| panic!("{label} stage must build thala-judgment-proxy"));
            assert!(
                probe_pos < proxy_pos,
                "{label} stage: '{JUDGMENT_PROXY_BUILD_FLAG}' must follow '--bin thala-isolation-probe'"
            );
            seen.push(label);
        } else if first_line.contains("AS prod") {
            check_judgment_proxy_copy(
                stage,
                "prod",
                ISOLATION_PROBE_PROD_COPY,
                JUDGMENT_PROXY_PROD_COPY,
            );
            seen.push("prod");
        } else if first_line.contains("AS ci-release") {
            check_judgment_proxy_copy(
                stage,
                "ci-release",
                ISOLATION_PROBE_CI_RELEASE_COPY,
                JUDGMENT_PROXY_CI_RELEASE_COPY,
            );
            seen.push("ci-release");
        } else if first_line.contains("AS ci-test") {
            check_judgment_proxy_copy(
                stage,
                "ci-test",
                ISOLATION_PROBE_CI_TEST_COPY,
                JUDGMENT_PROXY_CI_TEST_COPY,
            );
            seen.push("ci-test");
        }
    }

    for required in ["builder", "test-builder", "prod", "ci-release", "ci-test"] {
        assert!(
            seen.contains(&required),
            "stage {required} not found in docker/Dockerfile"
        );
    }
}

fn check_judgment_proxy_copy(stage: &str, flavor: &str, probe_copy: &str, proxy_copy: &str) {
    let adjacent = format!("{probe_copy}\n{proxy_copy}");
    assert!(
        stage.contains(&adjacent),
        "{flavor} stage: '{proxy_copy}' must sit on the line directly after the isolation-probe COPY"
    );
    let proxy_pos = stage
        .find(proxy_copy)
        .unwrap_or_else(|| panic!("{flavor} stage must contain '{proxy_copy}'"));
    for (needle, what) in [
        ("chmod 0555 /opt/thala/bin/*", "chmod 0555 /opt/thala/bin/*"),
        (
            "python3 /usr/local/libexec/thala-builtin-release.py /opt/thala",
            "builtin-release generator",
        ),
        ("chmod -R a-w /opt/thala", "chmod -R a-w /opt/thala"),
    ] {
        let pos = stage
            .find(needle)
            .unwrap_or_else(|| panic!("{flavor} stage must contain {what}"));
        assert!(
            proxy_pos < pos,
            "{flavor} stage: judgment-proxy COPY must precede {what}"
        );
    }
}

/// F-JPX6 容器實跑半邊（規格 §10.6 第 1 點、§13.5 第 16 列）：
/// 以 `THALA_IMAGE_PROD`／`THALA_IMAGE_CI_RELEASE`／`THALA_IMAGE_CI_TEST` 閘控；未設定時印 NOT RUN 並略過。
/// 檢查檔案 mode 0555、owner root、不可寫，以及 builtin-release 的 binaries 摘要含之。
/// `/proc/net/tcp` 的 LISTEN 列（uid 23014、127.0.0.1:39443）需啟動 daemon，由編排者容器實跑。
fn verify_real_container_images_for_judgment_proxy() {
    let images = [
        ("prod", std::env::var("THALA_IMAGE_PROD").ok()),
        ("ci-release", std::env::var("THALA_IMAGE_CI_RELEASE").ok()),
        ("ci-test", std::env::var("THALA_IMAGE_CI_TEST").ok()),
    ];
    let missing: Vec<&str> = images
        .iter()
        .filter(|(_, image)| image.is_none())
        .map(|(flavor, _)| *flavor)
        .collect();
    if !missing.is_empty() {
        eprintln!(
            "NOT RUN: F-JPX6 容器實跑半邊略過（缺 image 輸入：{}；需 THALA_IMAGE_PROD／THALA_IMAGE_CI_RELEASE／THALA_IMAGE_CI_TEST）",
            missing.join(", ")
        );
        return;
    }

    let proxy_sh = r#"
set -eu
file="/opt/thala/bin/thala-judgment-proxy"
test -f "$file"
test "$(stat -c "%u %g %a" "$file")" = "0 0 555"
test ! -w "$file"
test -f /opt/thala/builtin-release/manifest.json
test -f /opt/thala/builtin-release/image-build-id
python3 - <<'PY'
import hashlib, json, pathlib, subprocess

root = pathlib.Path('/opt/thala')
digests = {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
           for p in sorted((root / 'bin').iterdir()) if p.is_file()}
assert 'thala-judgment-proxy' in digests, 'thala-judgment-proxy not in bin digests'
harness_versions = json.loads((root / 'harness-versions.json').read_text())
core_info = json.loads(subprocess.check_output(['/opt/thala/bin/thala-core', '--build-info']))
identity = dict(source_tree=core_info['source_tree'], binaries=digests, harness_versions=harness_versions)
expected_id = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
actual_id = (root / 'builtin-release/image-build-id').read_text().strip()
assert actual_id == expected_id, f'image-build-id mismatch: {actual_id} != {expected_id}'
PY
"#;

    for (flavor, image) in images {
        let image = image.expect("checked above");
        let output = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                // 比照 F-ISO11，以實際執行 proxy 的 UID 驗證不可寫，避免 root 略過 0555。
                "--user",
                "23014:23014",
                "--entrypoint",
                "/bin/sh",
                &image,
                "-c",
                proxy_sh,
            ])
            .output()
            .unwrap_or_else(|e| panic!("failed to run docker for {flavor} image: {e}"));
        assert!(
            output.status.success(),
            "{flavor} image {image} judgment-proxy verification failed: {}\nstdout: {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
    }
    eprintln!("NOT RUN: /proc/net/tcp LISTEN 列（uid 23014、127.0.0.1:39443）需 daemon 啟動後由編排者實跑");
}

/// F-JPX6 總成 fixture（規格 §10.6 第 1 點 r6（N1）、§13.5 第 16 列）。
/// 靜態半邊每次執行；容器半邊以 THALA_* 閘控。
#[test]
fn m5_jpx6_image_contains_judgment_proxy_0555() {
    verify_dockerfile_stages_for_judgment_proxy();
    verify_real_container_images_for_judgment_proxy();
}

const CODEX_REQUIREMENTS_COPY: &str =
    "COPY --chown=0:0 --chmod=0444 docker/codex/requirements.toml /etc/codex/requirements.toml";

/// `COPY --chmod=0444` 會把新建的父目錄 `/etc/codex` 也標成 0444。目錄沒有搜尋位時，
/// discovery UID 與租約 UID（無 CAP_DAC_OVERRIDE）對 `/etc/codex/requirements.toml` 得到 EACCES。
/// root 的 `stat`／`cat` 仍成功，所以只檢查檔案 0444 的映像驗收會漏掉。
/// Codex 每次啟動都讀這份 managed requirements，包含 discovery 的 `--version` 與 `login status`
///（`docs/m5-spikes.md` SP1；非 root UID 23100 已實測可讀才套用強制層）。
/// discovery 的主群組是自己的私有群組，0640 root:root 對它不可讀；檔維持 0444，目錄必須 0755。
fn runtime_base_after_codex_requirements_copy(dockerfile: &str) -> &str {
    let at = dockerfile
        .find(CODEX_REQUIREMENTS_COPY)
        .expect("runtime image must COPY managed Codex requirements");
    let after = &dockerfile[at + CODEX_REQUIREMENTS_COPY.len()..];
    after
        .split("\nFROM ")
        .next()
        .expect("runtime-base stage continues")
}

fn shell_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_end_matches('\\').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for part in line.split("&&") {
            let part = part.trim().trim_end_matches(';').trim();
            if !part.is_empty() {
                commands.push(part.to_string());
            }
        }
    }
    commands
}

#[test]
fn m5_codex_requirements_directory_is_traversable_for_discovery_uid() {
    let dockerfile = fs::read_to_string(dockerfile_path()).expect("read docker/Dockerfile");
    let after = runtime_base_after_codex_requirements_copy(&dockerfile);
    let commands = shell_commands(after);
    assert!(
        commands
            .iter()
            .any(|command| command == "chmod 0755 /etc/codex"),
        "after COPY --chmod=0444, /etc/codex must be restored to 0755 so discovery can traverse it"
    );
    assert!(
        commands
            .iter()
            .any(|command| command == "chmod 0444 /etc/codex/requirements.toml"),
        "managed requirements file must stay mode 0444"
    );
    assert!(
        commands.iter().any(|command| {
            command.split_whitespace().collect::<Vec<_>>()
                == ["chown", "0:0", "/etc/codex", "/etc/codex/requirements.toml"]
        }),
        "requirements directory and file must stay root:root"
    );
    for writable in [
        "chmod 0644 /etc/codex/requirements.toml",
        "chmod 0664 /etc/codex/requirements.toml",
        "chmod 0666 /etc/codex/requirements.toml",
        "chmod 0777 /etc/codex",
        "chmod 0777 /etc/codex/requirements.toml",
    ] {
        assert!(
            !commands.iter().any(|command| command == writable),
            "requirements must not become writable: {writable}"
        );
    }
}

/// 重現 wp14b 的 EACCES：目錄 0444 時連擁有者都無法搜尋；改回 0755 且檔案 0444 後可讀、不可寫。
/// root／CAP_DAC_OVERRIDE 讀得了 0444 目錄，這正是映像裡 root 檢查會綠、discovery 會失敗的分歧。
#[cfg(target_os = "linux")]
#[test]
fn m5_codex_requirements_mode_0444_directory_denies_discovery_read() {
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let directory = temp.path().join("codex");
    fs::create_dir(&directory).expect("mkdir");
    let file = directory.join("requirements.toml");
    fs::write(&file, b"plugins = false\n").expect("write requirements");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).expect("chmod file");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o444)).expect("chmod directory");

    let uid = fs::read_to_string("/proc/self/status")
        .expect("status")
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .expect("Uid line")
        .split_whitespace()
        .nth(1)
        .expect("effective uid")
        .parse::<u32>()
        .expect("uid number");
    match fs::read(&file) {
        Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}"),
        Ok(_) => assert_eq!(
            uid, 0,
            "only root/CAP_DAC_OVERRIDE may read through a mode-0444 directory"
        ),
    }

    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).expect("restore traversal");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).expect("keep file 0444");
    assert_eq!(
        fs::read(&file).expect("discovery can read"),
        b"plugins = false\n"
    );
    let directory_mode = fs::metadata(&directory)
        .expect("dir meta")
        .permissions()
        .mode()
        & 0o777;
    let file_mode = fs::metadata(&file).expect("file meta").permissions().mode() & 0o777;
    assert_eq!(directory_mode, 0o755);
    assert_eq!(file_mode, 0o444);
    assert_eq!(
        directory_mode & 0o002,
        0,
        "others must not write the directory"
    );
    assert_ne!(
        directory_mode & 0o001,
        0,
        "others must traverse the directory"
    );
    match std::fs::OpenOptions::new().write(true).open(&file) {
        Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}"),
        Ok(_) => assert_eq!(uid, 0, "mode 0444 is writable only with CAP_DAC_OVERRIDE"),
    }
}

/// T0-03 R3/R14: raw fixture tool must never enter prod, ci-release or runtime-base.
#[test]
fn m5_t0_fixture_is_built_in_test_builder_and_copied_only_to_ci_test() {
    let text = fs::read_to_string(dockerfile_path()).unwrap();
    let tool = "thala-m5-t0-fixture";
    let mut built = false;
    let mut copied = false;
    for stage in text.split("\nFROM ").skip(1) {
        let declaration = stage.lines().next().unwrap();
        if declaration.ends_with(" AS test-builder") {
            assert!(stage
                .contains("-p thala-testkit --bin thala-m5-fake-freeze --bin thala-m5-t0-fixture"));
            built = true;
        } else if declaration.ends_with(" AS ci-test") {
            let copy = stage.find("COPY --from=test-builder /workspace/target/test-support/release/thala-m5-t0-fixture /usr/local/libexec/thala-m5-t0-fixture").expect("ci-test fixture COPY");
            let chmod = stage.find("chmod 0555 /opt/thala/bin/* /opt/harness/libexec/* /usr/local/libexec/thala-m5-fake-freeze /usr/local/libexec/thala-m5-t0-fixture").expect("fixture executable 0555");
            assert!(copy < chmod);
            copied = true;
        } else {
            assert!(!stage.contains(tool), "fixture leaked into {declaration}");
        }
    }
    assert!(built && copied);
}

#[test]
fn m5_realrh_r42_shared_runtime_has_rsync_and_system_node() {
    let text = fs::read_to_string(dockerfile_path()).unwrap();
    let shared = text
        .split(" AS runtime-base\n")
        .nth(1)
        .unwrap()
        .split("FROM runtime-base AS real-harness")
        .next()
        .unwrap();
    assert!(shared.contains("https://snapshot.ubuntu.com/ubuntu/${UBUNTU_SNAPSHOT}/"));
    let install = shared
        .lines()
        .find(|line| line.contains("apt-get install"))
        .unwrap();
    assert!(install.split_whitespace().any(|word| word == "rsync"));
    assert!(shared.contains("ln -s /opt/node/bin/node /usr/bin/node"));
    for stage in ["prod", "ci-release", "ci-test"] {
        assert!(text.contains(&format!("FROM runtime-base AS {stage}\n")));
    }
}

/// 出關整合修正包 P6（F2）：claude CLI 會把遙測送到第三方 logging 端點（v4 實測 `http-intake.logs.us5.datadoghq.com`，
/// 只有 claude job 的租約 UID 持有該 socket），外連驗收必判 Violation。image 內建 managed settings
/// （Linux 的最高優先序設定檔，`env` 不論 claude 如何啟動都生效），以 `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`
/// 關閉遙測、錯誤回報與自動更新檢查；job 與 discovery 呼叫的 claude 都套用。
const CLAUDE_MANAGED_SETTINGS_COPY: &str = "COPY --chown=0:0 --chmod=0444 docker/claude/managed-settings.json /etc/claude-code/managed-settings.json";

#[test]
fn m5_p6_claude_managed_settings_disable_nonessential_traffic() {
    let source = fs::read_to_string(
        dockerfile_path()
            .parent()
            .expect("docker directory")
            .join("claude/managed-settings.json"),
    )
    .expect("read docker/claude/managed-settings.json");
    let value: serde_json::Value = serde_json::from_str(&source).expect("managed settings JSON");
    assert_eq!(
        value,
        serde_json::json!({"env": {"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}}),
        "managed settings must only disable non-essential traffic"
    );

    let dockerfile = fs::read_to_string(dockerfile_path()).expect("read docker/Dockerfile");
    // runtime-base 安裝一次，prod、ci-release、ci-test 都繼承；其他 stage 不得另外改寫。
    let runtime_base = dockerfile
        .split(" AS runtime-base\n")
        .nth(1)
        .expect("runtime-base stage")
        .split("\nFROM ")
        .next()
        .expect("runtime-base body");
    let at = runtime_base
        .find(CLAUDE_MANAGED_SETTINGS_COPY)
        .expect("runtime-base must COPY root-owned read-only claude managed settings");
    for stage in dockerfile.split("\nFROM ").skip(1) {
        let declaration = stage.lines().next().unwrap_or_default();
        if !declaration.ends_with(" AS runtime-base") {
            assert!(
                !stage.contains("/etc/claude-code"),
                "{declaration} must not touch /etc/claude-code"
            );
        }
    }
    for flavor in ["prod", "ci-release", "ci-test"] {
        assert!(dockerfile.contains(&format!("FROM runtime-base AS {flavor}\n")));
    }
    // 與 /etc/codex 相同：COPY --chmod 會把新建的父目錄也標成 0444，job 與 discovery UID 無法搜尋；
    // 目錄改回 root:root 0755、檔案 root:root 0444（所有 UID 可讀、不可寫）。
    let commands = shell_commands(&runtime_base[at + CLAUDE_MANAGED_SETTINGS_COPY.len()..]);
    for required in [
        "chmod 0755 /etc/claude-code",
        "chmod 0444 /etc/claude-code/managed-settings.json",
    ] {
        assert!(
            commands.iter().any(|command| command == required),
            "missing `{required}`"
        );
    }
    assert!(
        commands.iter().any(|command| {
            command.split_whitespace().collect::<Vec<_>>()
                == [
                    "chown",
                    "0:0",
                    "/etc/claude-code",
                    "/etc/claude-code/managed-settings.json",
                ]
        }),
        "managed settings directory and file must stay root:root"
    );
    for command in &commands {
        if command.contains("/etc/claude-code") {
            assert!(
                [
                    "chmod 0755 /etc/claude-code",
                    "chmod 0444 /etc/claude-code/managed-settings.json",
                ]
                .contains(&command.as_str())
                    || command.starts_with("chown 0:0 "),
                "unexpected command on managed settings: {command}"
            );
        }
    }
}

#[test]
#[cfg(unix)]
fn builtin_schema_follows_daemon_contract() {
    use std::os::unix::fs::PermissionsExt;
    let content = fs::read_to_string(dockerfile_path()).unwrap();
    let generator = content
        .split_once("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n")
        .unwrap()
        .1
        .split_once("\nPY")
        .unwrap()
        .0;
    for target in [8, 9] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let _builtin = writable::WritableTreeGuard::new(&root.join("builtin-release"));
        fs::create_dir(root.join("bin")).unwrap();
        for (name, body) in [("thala-core", format!("if [ \"$1\" = --release-manifest ]; then echo '{{\"schema_version\":{target}}}'; else echo '{{\"build_flavor\":\"release\",\"source_tree\":\"unknown\"}}'; fi")), ("thala-daemon", format!("echo '{{\"schema_contract\":{{\"range\":{{\"readable_min\":1,\"readable_max\":{target},\"writable_min\":1,\"writable_max\":{target},\"migrates_to\":null}},\"migration_target\":{target}}}}}'"))] {
            let path = root.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(root.join("harness-versions.json"), "{}").unwrap();
        let output = Command::new("python3")
            .args(["-c", generator])
            .arg(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("builtin-release/manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["schema_version"], target);
    }
}

#[test]
#[cfg(unix)]
fn builtin_schema_rejects_invalid_contracts_and_core() {
    use std::os::unix::fs::PermissionsExt;
    let content = fs::read_to_string(dockerfile_path()).unwrap();
    let generator = content
        .split_once("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n")
        .unwrap()
        .1
        .split_once("\nPY")
        .unwrap()
        .0;
    let valid = r#"{"schema_contract":{"range":{"readable_min":5,"readable_max":7,"writable_min":5,"writable_max":7,"migrates_to":null},"migration_target":6}}"#;
    let outside = valid.replace("\"migration_target\":6", "\"migration_target\":8");
    for (contract, flavor, core, reason) in [
        ("{}", "release", 6, "schema_contract"),
        ("not json", "release", 6, "schema_contract"),
        (outside.as_str(), "release", 6, "writable"),
        (valid, "release", 7, "不符"),
        (valid, "test_support", 5, "低於"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let _builtin = writable::WritableTreeGuard::new(&root.join("builtin-release"));
        fs::create_dir(root.join("bin")).unwrap();
        for (name, body) in [("thala-core", format!("if [ \"$1\" = --release-manifest ]; then echo '{{\"schema_version\":{core}}}'; else echo '{{\"build_flavor\":\"{flavor}\",\"source_tree\":\"unknown\"}}'; fi")), ("thala-daemon", format!("printf '%s\\n' '{contract}'"))] {
            let path = root.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(root.join("harness-versions.json"), "{}").unwrap();
        let output = Command::new("python3")
            .args(["-c", generator])
            .arg(root)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
        assert!(!root.join("builtin-release").exists());
    }
}
