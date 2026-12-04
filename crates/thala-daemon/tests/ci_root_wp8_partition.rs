//! 驗證主機及容器各自執行完整且互斥的 UID 測試。

fn partition_valid(workflow: &str, wp8: &str) -> bool {
    let Some(step) = workflow.split("- name: root-mode uid tests").nth(1) else {
        return false;
    };
    let step = step.split("\n      - name:").next().unwrap();
    let list = step
        .lines()
        .find(|line| line.contains("\"$uid_exe\"") && line.contains("--list"));
    let run = step
        .lines()
        .find(|line| line.contains("\"$uid_exe\"") && line.contains("root-uid.log"));
    let excluded =
        |line: Option<&str>| line.is_some_and(|line| line.contains("--ignored --skip m4_wp8::"));
    excluded(list)
        && excluded(run)
        && step.contains("uid_expected=$(grep -Ec ': test$' root-uid.list || true)")
        && step.contains("uid_count=$(count_listed_results root-uid.list root-uid.log)")
        && step.contains("uid_count != uid_expected")
        && wp8.contains("\"$executable\" m4_wp8:: --ignored --list > /tmp/wp8.list")
        && wp8.contains(
            "\"$executable\" m4_wp8:: --ignored --test-threads=1 --format pretty > /tmp/wp8.log",
        )
        && wp8.contains("expected=$(grep -c \": test$\" /tmp/wp8.list)")
        && wp8.contains("(expected, 0, 0, 0)")
}

#[test]
fn host_and_container_partition_and_negative_cases() {
    let workflow = include_str!("../../../.github/workflows/tests.yml");
    let wp8 = include_str!("../../../docker/tests/wp8.sh");
    assert!(partition_valid(workflow, wp8));
    assert!(!partition_valid(
        &workflow.replacen("--ignored --skip m4_wp8::", "--ignored", 1),
        wp8
    ));
    assert!(!partition_valid(
        &workflow.replace("--ignored --skip m4_wp8:: --format", "--ignored --format"),
        wp8
    ));
    assert!(!partition_valid(
        workflow,
        &wp8.replace(
            "m4_wp8:: --ignored --test-threads=1",
            "--ignored --test-threads=1"
        )
    ));
    assert!(!partition_valid(
        &workflow.replace("uid_count != uid_expected", "uid_count == uid_expected"),
        wp8
    ));
    assert!(!partition_valid(
        workflow,
        &wp8.replace("(expected, 0, 0, 0)", "(0, 0, 0, 0)")
    ));
}
