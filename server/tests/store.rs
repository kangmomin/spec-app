//! store 단위 검사(DB 불필요): pack 사전 검사, Indexer(verify), 트리·config 검사, 문서 크기, 받기 config 필터.
//! 근거: CT-02, CT-04, Plan "올리기 처리 순서" 5~9, "받기 데이터".

mod common;

use std::collections::BTreeMap;

use common::*;
use spec_app_server::store::{
    PackLimits, StoreError, check_tree, filter_config, index_pack, parse_config, precheck_pack,
    validate_head,
};
use spec_core::access::{Grant, ObjectType, Relation, Role};
use spec_core::project::Config;

const MIB: u64 = 1024 * 1024;

fn limits(object_max: u64, total_max: u64) -> PackLimits {
    PackLimits {
        object_max_bytes: object_max,
        total_max_bytes: total_max,
    }
}

fn assert_invalid_with(result: Result<impl std::fmt::Debug, StoreError>, needle: &str) {
    match result {
        Err(StoreError::Invalid(msg)) => {
            assert!(msg.contains(needle), "message에 {needle} 없음: {msg}")
        }
        other => panic!("Invalid({needle}) 기대, 실제: {other:?}"),
    }
}

// --- 올리기 처리 순서 5: pack 사전 검사 (CT-02) ---

#[test]
fn ct02_precheck_counts_real_objects_of_normal_pack() {
    let repo = TestRepo::new();
    let head = *project_history(&repo).last().unwrap();
    let (pack, count) = repo.pack_with_count(head);
    let stats = precheck_pack(&pack[..], limits(16 * MIB, 200 * MIB)).expect("정상 pack");
    assert_eq!(stats.objects, count as u64);
    assert!(stats.inflated_bytes > 0);
}

#[test]
fn ct02_precheck_rejects_object_over_object_max_with_quota() {
    let repo = TestRepo::new();
    let files = with(
        base_files(),
        file("docs/결제/큰.md", vec![b'x'; 2 * MIB as usize]),
    );
    let head = repo.commit(&files, &[]);
    let result = precheck_pack(&repo.pack(head)[..], limits(MIB, 200 * MIB));
    assert!(matches!(result, Err(StoreError::Quota(_))), "{result:?}");
}

#[test]
fn ct02_precheck_rejects_delta_bomb_with_quota() {
    // 결과 4 MiB delta(명령 64바이트) > 객체 상한 1 MiB
    let pack = bomb_pack(&[64]);
    assert!(pack.len() < 4096, "bomb pack은 작아야 함: {}", pack.len());
    let result = precheck_pack(&pack[..], limits(MIB, 200 * MIB));
    assert!(matches!(result, Err(StoreError::Quota(_))), "{result:?}");
}

#[test]
fn ct02_precheck_rejects_inflated_total_over_limit_with_quota() {
    // 각 delta 결과는 객체 상한 안(0.5~0.6 MiB)이지만 합계가 1 MiB를 넘는다.
    let pack = bomb_pack(&[8, 9, 10]);
    let ok = precheck_pack(&pack[..], limits(MIB, 16 * MIB)).expect("합계 상한 안이면 통과");
    assert_eq!(ok.objects, 4);
    let result = precheck_pack(&pack[..], limits(MIB, MIB));
    assert!(matches!(result, Err(StoreError::Quota(_))), "{result:?}");
}

// --- 올리기 처리 순서 6: Indexer(verify=true) (CT-01, CT-02) ---

fn index_into_new_repo(pack: &[u8]) -> (tempfile::TempDir, Result<(), StoreError>) {
    let dir = tempfile::tempdir().unwrap();
    let repo_dir = dir.path().join("p.git");
    git2::Repository::init_bare(&repo_dir).unwrap();
    let pack_file = dir.path().join("upload.pack");
    std::fs::write(&pack_file, pack).unwrap();
    let result = index_pack(&repo_dir, &pack_file);
    (dir, result)
}

#[test]
fn ct01_index_pack_keeps_every_commit_of_history() {
    let repo = TestRepo::new();
    let commits = project_history(&repo);
    let (dir, result) = index_into_new_repo(&repo.pack(*commits.last().unwrap()));
    result.expect("완전한 pack");
    let stored = git2::Repository::open_bare(dir.path().join("p.git")).unwrap();
    for c in commits {
        stored.find_commit(c).expect("이전 commit이 모두 있어야 함");
    }
}

#[test]
fn ct02_index_pack_rejects_pack_missing_parent_commit() {
    let repo = TestRepo::new();
    let commits = project_history(&repo);
    let (_dir, result) = index_into_new_repo(&repo.pack_commit_only(commits[2]));
    assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
}

// --- 올리기 처리 순서 7: 트리 검사 (CT-02) ---

#[test]
fn ct02_check_tree_accepts_app_project_tree() {
    let repo = TestRepo::new();
    let files = with(base_files(), exec("docs/결제/run.md", "x"));
    let tree = repo.tree(&files);
    check_tree(&repo.repo, tree).expect("앱이 만드는 트리는 통과");
}

#[test]
fn ct02_check_tree_rejects_dangerous_entries_with_path_in_message() {
    let cases: Vec<((String, Entry), &str)> = vec![
        (file("docs/../x.md", "x"), ".."),
        (file(".git/config", "x"), ".git"),
        (file("docs/.git/config", "x"), ".git"),
        (
            link("docs/결제/링크.md", "../../../etc/passwd"),
            "docs/결제/링크.md",
        ),
        (file(".vscode/settings.json", "{}"), ".vscode"),
        (file(".spec/server.json", "{}"), ".spec/server.json"),
        (file("docs/CON.md", "x"), "docs/CON.md"),
        (file("docs/끝점.", "x"), "docs/끝점."),
    ];
    for (entry, needle) in cases {
        let repo = TestRepo::new();
        let tree = repo.tree(&with(base_files(), entry));
        assert_invalid_with(check_tree(&repo.repo, tree), needle);
    }
}

#[test]
fn ct02_check_tree_rejects_case_only_duplicates() {
    let repo = TestRepo::new();
    let files = with(
        with(base_files(), file("docs/결제/Readme.md", "a")),
        file("docs/결제/README.md", "b"),
    );
    let tree = repo.tree(&files);
    assert_invalid_with(check_tree(&repo.repo, tree), "docs/결제/");
}

// --- 올리기 처리 순서 8: config 검사 (CT-02) ---

fn config_bytes(patch: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut v = base_config();
    patch(&mut v);
    serde_json::to_vec(&v).unwrap()
}

#[test]
fn ct02_parse_config_accepts_app_config_and_dot_docs_root() {
    let config = parse_config(&config_bytes(|_| {})).expect("기본 config");
    assert_eq!(config.name, PROJECT_NAME);
    assert_eq!(config.prefix, "SP");
    let dot = parse_config(&config_bytes(|v| v["docsRoot"] = ".".into())).expect("docsRoot '.'");
    assert_eq!(dot.docs_root, ".");
    let hundred = "가".repeat(100);
    parse_config(&config_bytes(|v| v["name"] = hundred.clone().into())).expect("이름 100자");
}

#[test]
fn ct02_parse_config_rejects_invalid_values() {
    let cases: Vec<Vec<u8>> = vec![
        b"{not json".to_vec(),
        config_bytes(|v| v["prefix"] = "sp".into()),
        config_bytes(|v| v["prefix"] = "TOOLONG".into()),
        config_bytes(|v| v["name"] = "".into()),
        config_bytes(|v| v["name"] = "가".repeat(101).into()),
        config_bytes(|v| v["docsRoot"] = "../밖".into()),
        config_bytes(|v| v["docsRoot"] = "docs/../밖".into()),
    ];
    for bytes in cases {
        let result = parse_config(&bytes);
        assert!(
            matches!(result, Err(StoreError::Invalid(_))),
            "{} → {result:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

// --- 올리기 처리 순서 7~9: head 검사 (CT-02, EC-12) ---

#[test]
fn ct02_validate_head_returns_config_for_valid_project() {
    let repo = TestRepo::new();
    let head = *project_history(&repo).last().unwrap();
    let config = validate_head(&repo.repo, head, DOC_MAX).expect("정상 프로젝트");
    assert_eq!(config.name, PROJECT_NAME);
}

#[test]
fn ct02_validate_head_rejects_non_commit_head() {
    let repo = TestRepo::new();
    let blob = repo.blob(b"not a commit");
    let result = validate_head(&repo.repo, blob, DOC_MAX);
    assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
}

#[test]
fn ct02_validate_head_rejects_missing_config() {
    let repo = TestRepo::new();
    let head = repo.commit(&without(base_files(), ".spec/config.json"), &[]);
    let result = validate_head(&repo.repo, head, DOC_MAX);
    assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
}

#[test]
fn ct02_validate_head_rejects_doc_over_limit_with_too_large_and_path() {
    let repo = TestRepo::new();
    let big = vec![b'a'; DOC_MAX as usize + 1];
    let head = repo.commit(&with(base_files(), file("docs/결제/큰 문서.md", &big)), &[]);
    match validate_head(&repo.repo, head, DOC_MAX) {
        Err(StoreError::TooLarge(msg)) => assert!(msg.contains("docs/결제/큰 문서.md"), "{msg}"),
        other => panic!("TooLarge 기대: {other:?}"),
    }
    let exact = vec![b'a'; DOC_MAX as usize];
    let ok = repo.commit(
        &with(base_files(), file("docs/결제/큰 문서.md", &exact)),
        &[],
    );
    validate_head(&repo.repo, ok, DOC_MAX).expect("상한과 같으면 통과");
}

#[test]
fn ct02_validate_head_checks_tree_and_config_before_doc_size() {
    let repo = TestRepo::new();
    let big = vec![b'a'; DOC_MAX as usize + 1];
    let files = with(base_files(), file("docs/결제/큰.md", &big));
    let bad_tree = repo.commit(&with(files, file(".vscode/x.json", "{}")), &[]);
    assert!(matches!(
        validate_head(&repo.repo, bad_tree, DOC_MAX),
        Err(StoreError::Invalid(_))
    ));
    let files = without(
        with(base_files(), file("docs/결제/큰.md", &big)),
        ".spec/config.json",
    );
    let no_config = repo.commit(&files, &[]);
    assert!(matches!(
        validate_head(&repo.repo, no_config, DOC_MAX),
        Err(StoreError::Invalid(_))
    ));
}

// --- 받기 데이터: config 필터 (CT-04, AC-14) ---

fn stored_config() -> Config {
    serde_json::from_value(base_config()).unwrap()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn numbers(pairs: &[(&str, u32)]) -> BTreeMap<String, u32> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

#[test]
fn ct04_filter_config_keeps_only_visible_folder_prefixes() {
    let grants = [Grant {
        object_type: ObjectType::Folder,
        path: "결제".into(),
        relation: Relation::Editor,
    }];
    let out = filter_config(&stored_config(), None, &grants);
    assert_eq!(out.folder_prefixes, map(&[("결제", "PAY")]));
    assert_eq!(out.last_numbers, numbers(&[("SP", 3), ("PAY", 2)]));
    assert_eq!(out.remote_url, None);
    assert_eq!(out.name, PROJECT_NAME);
    assert_eq!(out.prefix, "SP");
    assert_eq!(out.docs_root, "docs");
}

#[test]
fn ct04_filter_config_for_doc_grant_keeps_only_project_prefix() {
    let grants = [Grant {
        object_type: ObjectType::Doc,
        path: "결제/환불.md".into(),
        relation: Relation::Viewer,
    }];
    let out = filter_config(&stored_config(), None, &grants);
    assert!(out.folder_prefixes.is_empty(), "{:?}", out.folder_prefixes);
    assert_eq!(out.last_numbers, numbers(&[("SP", 3)]));
    assert_eq!(out.remote_url, None);
}

#[test]
fn ct04_filter_config_for_project_role_keeps_all_but_remote_url() {
    let out = filter_config(&stored_config(), Some(Role::Viewer), &[]);
    assert_eq!(
        out.folder_prefixes,
        map(&[("결제", "PAY"), ("수업", "CLS")])
    );
    assert_eq!(
        out.last_numbers,
        numbers(&[("SP", 3), ("PAY", 2), ("CLS", 5)])
    );
    assert_eq!(out.remote_url, None);
}

// --- 트리 fan-out·경로 길이·객체 수 상한 ---

use spec_app_server::store::{
    DEFAULT_TREE_MAX_ENTRIES, MAX_PATH_BYTES, cached_pack, check_tree_with, precheck_pack_with,
    validate_head_with,
};

fn assert_quota_with(result: Result<impl std::fmt::Debug, StoreError>, needle: &str) {
    match result {
        Err(StoreError::Quota(msg)) => {
            assert!(msg.contains(needle), "message에 {needle} 없음: {msg}")
        }
        other => panic!("Quota({needle}) 기대, 실제: {other:?}"),
    }
}

#[test]
fn tree_fanout_bomb_is_rejected_with_quota() {
    let repo = TestRepo::new();
    // 객체 22개, 방문 경로 약 2^21개
    let bomb = fanout_tree(&repo, 20);
    let head = commit_with_docs_subtree(&repo, "bomb", bomb);
    let pack = repo.pack(head);
    assert!(
        pack.len() < 16 * 1024,
        "bomb pack은 작아야 함: {}",
        pack.len()
    );

    let limit = DEFAULT_TREE_MAX_ENTRIES.to_string();
    assert_quota_with(
        check_tree_with(&repo.repo, bomb, DEFAULT_TREE_MAX_ENTRIES),
        &limit,
    );
    assert_quota_with(check_tree(&repo.repo, bomb), &limit);
    assert_quota_with(validate_head(&repo.repo, head, DOC_MAX), &limit);
}

#[test]
fn tree_entry_limit_counts_files_and_folders_of_normal_project() {
    let repo = TestRepo::new();
    let tree = repo.tree(&base_files());
    // 루트 4 + .spec 1 + docs 4 + 결제 2 + 수업 2
    check_tree_with(&repo.repo, tree, 13).expect("상한과 같으면 통과");
    assert_quota_with(check_tree_with(&repo.repo, tree, 12), "12개");

    let head = *project_history(&repo).last().unwrap();
    validate_head_with(&repo.repo, head, DOC_MAX, DEFAULT_TREE_MAX_ENTRIES)
        .expect("정상 프로젝트는 기본 상한 안");
}

#[test]
fn tree_same_subtree_under_two_small_names_passes() {
    // 같은 tree oid 재사용 자체는 막지 않는다(빈 폴더들이 같은 oid를 쓰는 경우).
    let repo = TestRepo::new();
    let shared = fanout_tree(&repo, 3);
    let head = commit_with_docs_subtree(&repo, "공유", shared);
    validate_head(&repo.repo, head, DOC_MAX).expect("작은 공유 트리는 통과");
}

#[test]
fn tree_path_over_4096_bytes_is_rejected_with_quota() {
    let repo = TestRepo::new();
    let long = "a".repeat(200);
    // 20단계: 20 × 201 + "x.md" = 4024 bytes → 통과
    let ok = nested_tree(&repo, 20, &[long.as_str()]);
    check_tree(&repo.repo, ok).expect("4096 bytes 이하 경로는 통과");
    // 21단계: 폴더 경로만 21 × 201 - 1 = 4220 bytes
    let deep = nested_tree(&repo, 21, &[long.as_str()]);
    assert_quota_with(check_tree(&repo.repo, deep), &MAX_PATH_BYTES.to_string());
}

#[test]
fn pack_object_count_over_limit_is_rejected_with_quota() {
    let repo = TestRepo::new();
    let head = *project_history(&repo).last().unwrap();
    let (pack, count) = repo.pack_with_count(head);
    let count = count as u64;
    let stats = precheck_pack_with(&pack[..], limits(16 * MIB, 200 * MIB), count)
        .expect("상한과 같으면 통과");
    assert_eq!(stats.objects, count);
    assert_quota_with(
        precheck_pack_with(&pack[..], limits(16 * MIB, 200 * MIB), count - 1),
        &(count - 1).to_string(),
    );
}

#[test]
fn cached_pack_builds_in_tmp_and_leaves_only_head_pack() {
    let repo = TestRepo::new();
    let head = *project_history(&repo).last().unwrap();
    repo.repo
        .reference("refs/heads/main", head, true, "test")
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let tmp_dir = tmp.path().join("tmp");

    let (got_head, path) = cached_pack(repo.repo.path(), &tmp_dir).expect("pack 캐시");
    assert_eq!(got_head, head);
    assert_eq!(
        path,
        repo.repo.path().join("cache").join(format!("{head}.pack"))
    );
    assert!(path.is_file());
    assert_eq!(
        dir_entries(&repo.repo.path().join("cache")),
        vec![format!("{head}.pack")]
    );
    assert!(dir_entries(&tmp_dir).is_empty(), "tmp에 남은 임시 파일");
    let (_dir, unpacked) = unpack(&std::fs::read(&path).unwrap());
    unpacked.find_commit(head).expect("head commit");

    // 두 번째 요청은 만든 파일을 그대로 쓴다.
    let (_, again) = cached_pack(repo.repo.path(), &tmp_dir).expect("캐시 재사용");
    assert_eq!(again, path);
}
