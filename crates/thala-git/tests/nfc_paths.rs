//! §8.1／§4.7（§13.8 wp3-dev-01）：adapter 端路徑一律 NFC 正規化——`touched_paths` 與
//! `blob_manifest_hash` 收到分解形（NFD）的路徑時，輸出必須是預組形（NFC），兩平台一致。

use std::collections::BTreeSet;

use thala_git::fixture::RepoFixture;

const NFD_NAME: &str = "cafe\u{301}.txt";
const NFC_NAME: &str = "caf\u{e9}.txt";

#[test]
fn touched_paths_are_nfc_normalized() {
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("base.txt", b"base\n", "base");
    let commit = fixture.commit_file(NFD_NAME, b"nfd\n", "add a decomposed path");
    let touched = fixture
        .cli
        .touched_paths(&commit, &base)
        .expect("diff-tree paths are decoded and normalized");
    assert_eq!(touched, BTreeSet::from([NFC_NAME.to_owned()]));
    assert!(touched
        .iter()
        .all(|path| unicode_normalization::is_nfc(path)));
}

#[test]
fn blob_manifest_paths_are_nfc_normalized() {
    let fixture = RepoFixture::init(false);
    fixture.commit_file("base.txt", b"base\n", "base");
    let file = fixture.cli.repo_dir.join("payload.txt");
    std::fs::write(&file, b"payload\n").expect("write payload");
    let from_nfd = fixture
        .cli
        .blob_manifest_hash(
            "document".into(),
            &[(format!("docs/{NFD_NAME}"), file.clone())],
        )
        .expect("decomposed manifest path is normalized before validation");
    let from_nfc = fixture
        .cli
        .blob_manifest_hash("document".into(), &[(format!("docs/{NFC_NAME}"), file)])
        .expect("precomposed manifest path is accepted as-is");
    assert_eq!(from_nfd, from_nfc);
    assert_eq!(from_nfd.content_hash(), from_nfc.content_hash());
}
