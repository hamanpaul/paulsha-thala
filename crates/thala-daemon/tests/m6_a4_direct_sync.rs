#![cfg(unix)]
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;
use direct_ctl::Fixture;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn setup() -> Fixture {
    let f = Fixture::new();
    let r = f.tmp.path();
    fs::write(r.join("daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}","runtime_root":"{0}","release_root":"{0}","credential_source_dir":"{0}/data/credential-source","skills_root":"{0}/data/skills/current"}},"repo_dir":"{0}","docker_api_reachable_ack":true}}"#, r.display())).unwrap();
    fs::create_dir_all(r.join("source/codex")).unwrap();
    fs::write(r.join("source/codex/auth.json"), "synthetic").unwrap();
    f
}
fn run(f: &Fixture, args: &[&str], source: &Path) -> std::process::Output {
    f.command(args)
        .env("THALA_CREDENTIAL_SOURCE", source)
        .output()
        .unwrap()
}
fn ok(o: &std::process::Output) {
    assert!(
        o.status.success(),
        "{} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}
fn refused(o: &std::process::Output) {
    assert!(!o.status.success());
    assert!(format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
    .contains("REFUSED"));
}
#[test]
fn credentials_and_jev() {
    let f = setup();
    let r = f.tmp.path();
    let source = r.join("source");
    let dest = r.join("data/credential-source");
    refused(&run(
        &f,
        &["sync-creds", "--harness", "codex", "--harness", "jev"],
        &source,
    ));
    assert!(!dest.join("codex/auth.json").exists());
    fs::create_dir_all(dest.join("jev")).unwrap();
    fs::write(dest.join("jev/key"), "synthetic").unwrap();
    let out = run(&f, &["sync-creds"], &source);
    refused(&out);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--remove jev")
            || String::from_utf8_lossy(&out.stdout).contains("--remove jev")
    );
    assert!(!dest.join("codex/auth.json").exists());
    ok(&run(&f, &["sync-creds", "--remove", "jev"], &source));
    ok(&run(&f, &["sync-creds"], &source));
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(dest.join("codex/auth.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!r.join("creds").exists());
    assert!(!r.join("docker").exists());
}
/// Thala 存回換新的登入後，同一帳號的舊來源不能再蓋回去（#122）。
#[test]
fn older_codex_source_does_not_replace_saved_login() {
    let f = setup();
    let r = f.tmp.path();
    let source = r.join("source");
    let saved = r.join("data/credential-source/codex/auth.json");
    let login = |account: &str, refreshed: &str| {
        format!(r#"{{"tokens":{{"account_id":"{account}"}},"last_refresh":"{refreshed}"}}"#)
    };
    let sync = |value: &str| {
        fs::write(source.join("codex/auth.json"), value).unwrap();
        let output = run(&f, &["sync-creds", "--harness", "codex"], &source);
        ok(&output);
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let first = login("team", "2026-12-31T09:00:01.5Z");
    assert!(!sync(&first).contains("保留"));
    for older in ["2026-12-31T09:00:01.25Z", "2026-12-21T00:00:00Z"] {
        assert!(sync(&login("team", older)).contains("codex=保留較新的登入"));
        assert_eq!(fs::read_to_string(&saved).unwrap(), first);
    }
    // 重新登入的時間較晚，換帳號或明確移除後也照常更換。
    let again = login("team", "2027-01-01T00:00:00Z");
    assert!(!sync(&again).contains("保留"));
    let other = login("other", "2026-12-01T00:00:00Z");
    assert!(!sync(&other).contains("保留"));
    assert_eq!(fs::read_to_string(&saved).unwrap(), other);
    ok(&run(&f, &["sync-creds", "--remove", "codex"], &source));
    let older = login("other", "2026-11-01T00:00:00Z");
    assert!(!sync(&older).contains("保留"));
    assert_eq!(fs::read_to_string(&saved).unwrap(), older);
}
#[test]
fn source_ancestor_is_refused() {
    let f = setup();
    refused(&run(&f, &["sync-creds"], &f.tmp.path().join("data")));
}
#[test]
fn skills_generations_and_invalid_root() {
    let f = setup();
    let r = f.tmp.path();
    let source = r.join("skills-source");
    fs::create_dir_all(source.join("one")).unwrap();
    fs::write(source.join("one/SKILL.md"), "test").unwrap();
    for _ in 0..4 {
        ok(&f
            .command(&["sync-skills", "--src", source.to_str().unwrap()])
            .output()
            .unwrap());
    }
    let root = r.join("data/skills");
    assert_eq!(
        fs::read_link(root.join("current")).unwrap(),
        Path::new("gen-4")
    );
    assert!(!root.join("gen-1").exists());
    assert!(root.join("gen-4/.complete").exists());
    let cfg = fs::read_to_string(r.join("daemon.json"))
        .unwrap()
        .replace("skills/current", "skills/other");
    fs::write(r.join("daemon.json"), cfg).unwrap();
    refused(
        &f.command(&["sync-skills", "--src", source.to_str().unwrap()])
            .output()
            .unwrap(),
    );
}
