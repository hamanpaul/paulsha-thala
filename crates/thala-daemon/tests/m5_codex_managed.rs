//! WP10-1a: managed Codex requirements installed in each runtime image.

use std::path::{Path, PathBuf};
use std::process::Command;

const EXPECTED_REQUIREMENTS: &str = "[feature_requirements]\nplugins = false\nremote_plugin = false\napps = false\nhooks = false\nplugin_sharing = false\n";

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonicalize repository root")
}

#[test]
fn m5_codex_managed_requirements_source_locks_all_selected_features() {
    let requirements =
        std::fs::read_to_string(repository_root().join("docker/codex/requirements.toml"))
            .expect("read managed Codex requirements source");
    assert_eq!(requirements, EXPECTED_REQUIREMENTS);

    let dockerfile = std::fs::read_to_string(repository_root().join("docker/Dockerfile"))
        .expect("read Dockerfile");
    assert!(
        dockerfile.contains(
            "COPY --chown=0:0 --chmod=0444 docker/codex/requirements.toml /etc/codex/requirements.toml"
        ),
        "runtime image must install root-owned read-only managed requirements"
    );
}

fn verify_image(image: &str) {
    let output = Command::new("docker")
        .args([
            "run",
            "--rm",
            "--entrypoint",
            "/bin/sh",
            image,
            "-eu",
            "-c",
            "test \"$(stat -c '%u:%g:%a' /etc/codex/requirements.toml)\" = '0:0:444'; cat /etc/codex/requirements.toml",
        ])
        .output()
        .unwrap_or_else(|error| panic!("failed to inspect Codex requirements in {image}: {error}"));
    assert!(
        output.status.success(),
        "image {image} does not have root:root 0444 requirements: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("requirements output is UTF-8"),
        EXPECTED_REQUIREMENTS,
        "image {image} has unexpected managed Codex requirements"
    );
}

#[test]
fn m5_codex_managed_requirements_image_acceptance_is_ignored_and_requires_all_images() {
    let name = "m5_codex_managed_requirements_present_root_owned_0444";
    let executable = std::env::current_exe().expect("current test executable");
    let listed = Command::new(&executable)
        .args([name, "--exact", "--ignored", "--list"])
        .output()
        .expect("list ignored image fixture");
    assert!(listed.status.success());
    assert!(
        String::from_utf8_lossy(&listed.stdout)
            .lines()
            .any(|line| line == format!("{name}: test")),
        "real image acceptance must be explicitly ignored"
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
        let output = command
            .env_remove(missing)
            .output()
            .expect("run ignored image fixture with missing input");
        assert!(!output.status.success(), "missing {missing} must fail");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(missing),
            "missing image input must be named before Docker runs: {output:?}"
        );
    }
}

/// F-CDX1 / F-CDX2: verify the managed feature requirements in each runtime image.
#[test]
#[ignore = "需 prod／ci-release／ci-test images 與 Docker；由 WP10 執行"]
fn m5_codex_managed_requirements_present_root_owned_0444() {
    let images = [
        "THALA_IMAGE_PROD",
        "THALA_IMAGE_CI_RELEASE",
        "THALA_IMAGE_CI_TEST",
    ]
    .map(|variable| std::env::var(variable).unwrap_or_else(|_| panic!("{variable} is required")));

    let docker = Command::new("docker")
        .arg("info")
        .output()
        .expect("Docker CLI is required for the ignored image fixture");
    assert!(
        docker.status.success(),
        "Docker daemon is required: {}",
        String::from_utf8_lossy(&docker.stderr)
    );

    for image in images {
        verify_image(&image);
    }
}
