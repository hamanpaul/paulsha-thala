//! F-ISO11（規格 §12.2、§13.5 第 16 列）：
//! 靜態檢查 docker/Dockerfile 中包含 `thala-isolation-probe` 的建置與複製指令。

use std::fs;
use std::path::{Path, PathBuf};

fn dockerfile_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/Dockerfile")
        .canonicalize()
        .expect("canonicalize docker/Dockerfile path")
}

#[test]
fn m5_iso11_image_contains_isolation_probe_0555() {
    let path = dockerfile_path();
    let content = fs::read_to_string(&path).expect("read docker/Dockerfile");

    // 依 stage 切割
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
            assert!(
                stage.contains("COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe"),
                "prod stage must copy thala-isolation-probe from builder"
            );
            assert!(
                stage.contains("chmod 0555 /opt/thala/bin/*"),
                "prod stage must set 0555 mode on /opt/thala/bin/*"
            );
            assert!(
                !stage.contains("thala-fake-harness"),
                "prod stage must never contain test-support binary thala-fake-harness"
            );
        } else if first_line.contains("AS ci-release") {
            ci_release_found = true;
            assert!(
                stage.contains("COPY --from=builder /workspace/target/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe"),
                "ci-release stage must copy thala-isolation-probe from builder"
            );
            assert!(
                stage.contains("chmod 0555 /opt/thala/bin/*"),
                "ci-release stage must set 0555 mode on /opt/thala/bin/*"
            );
        } else if first_line.contains("AS ci-test") {
            ci_test_found = true;
            assert!(
                stage.contains("COPY --from=test-builder /workspace/target/test-support/release/thala-isolation-probe /opt/thala/bin/thala-isolation-probe"),
                "ci-test stage must copy thala-isolation-probe from test-builder"
            );
            assert!(
                stage.contains("chmod 0555 /opt/thala/bin/*"),
                "ci-test stage must set 0555 mode on /opt/thala/bin/*"
            );
        }
    }

    assert!(builder_found, "builder stage not found");
    assert!(test_builder_found, "test-builder stage not found");
    assert!(prod_found, "prod stage not found");
    assert!(ci_release_found, "ci-release stage not found");
    assert!(ci_test_found, "ci-test stage not found");
}
