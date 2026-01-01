#[test]
fn production_records_the_installed_agy_executable_digest() {
    let dockerfile = include_str!("../../../docker/Dockerfile");
    let tools = dockerfile
        .split_once("FROM runtime-base AS real-tools")
        .unwrap()
        .1
        .split_once("FROM runtime-base AS prod")
        .unwrap()
        .0;
    let prod = dockerfile
        .split_once("FROM runtime-base AS prod")
        .unwrap()
        .1
        .split_once("FROM runtime-base AS ci-release")
        .unwrap()
        .0;
    assert!(tools.contains("install -m 0555 /tmp/thala-vendor/agy /opt/harness-extra/agy-real"));
    assert!(prod.contains("COPY --from=real-tools /opt/harness-extra/. /opt/harness/bin/"));
    let records: Vec<_> = prod
        .lines()
        .filter(|line| {
            let line = line.trim();
            !line.starts_with('#')
                && line.contains("sha256sum")
                && line.contains("/opt/thala/agy.sha256")
        })
        .map(str::trim)
        .collect();
    assert_eq!(
        records,
        ["sha256sum /opt/harness/bin/agy-real > /opt/thala/agy.sha256; \\"]
    );
}
