//! `POST /api/projects/{id}/tree/ops` 통합 테스트: commit, 권한, tuple 경로, 실패 복구, 크기 상한.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use git2::Oid;
use spec_app_server::Config;
use spec_app_server::worktree::FaultPoint;

/// 성공 응답을 확인하고 새 head가 `prev` 위의 commit 1개인지 본다. 반환: (응답 JSON, 새 head).
fn assert_one_commit(p: &LiveProj, resp: &Resp, prev: Oid) -> (serde_json::Value, Oid) {
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    let head = p.head();
    assert_eq!(body["head"], head.to_string(), "{body}");
    assert_eq!(p.commit(head).parents, vec![prev], "commit 1개");
    (body, head)
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_five_ops_each_make_one_commit_by_requester() {
    let p = live_setup(|_| {}).await;
    let mut head = p.head();

    let resp = p
        .tree_op(&p.owner, &op_create_folder("", "기타", "ETC"))
        .await;
    let (body, h) = assert_one_commit(&p, &resp, head);
    assert_eq!(body["path"], "기타");
    assert_eq!(p.commit(h).message.trim_end(), "만들기: 기타");
    assert!(p.blob_at(h, "docs/기타/.gitkeep").is_some());
    head = h;

    let resp = p.tree_op(&p.owner, &op_create_doc("기타", "새 문서")).await;
    let (body, h) = assert_one_commit(&p, &resp, head);
    assert_eq!(body["path"], "기타/새 문서.md");
    assert!(
        body["id"].as_str().is_some_and(|id| id.starts_with("ETC-")),
        "{body}"
    );
    assert_eq!(p.commit(h).message.trim_end(), "만들기: 새 문서");
    head = h;

    let resp = p
        .tree_op(&p.owner, &op_rename("기타/새 문서.md", "바뀐 문서"))
        .await;
    let (body, h) = assert_one_commit(&p, &resp, head);
    assert_eq!(body["path"], "기타/바뀐 문서.md");
    let msg = p.commit(h).message;
    assert!(
        msg.starts_with("이름 변경: ")
            && msg.contains("새 문서")
            && msg.contains("바뀐 문서")
            && msg.contains(" → "),
        "{msg}"
    );
    head = h;

    let resp = p
        .tree_op(&p.owner, &op_move("기타/바뀐 문서.md", "수업"))
        .await;
    let (body, h) = assert_one_commit(&p, &resp, head);
    assert_eq!(body["path"], "수업/바뀐 문서.md");
    let msg = p.commit(h).message;
    assert!(
        msg.starts_with("이동: ")
            && msg.contains("바뀐 문서")
            && msg.contains("수업")
            && msg.contains(" → "),
        "{msg}"
    );
    head = h;

    let resp = p.tree_op(&p.owner, &op_delete("수업/바뀐 문서.md")).await;
    let (_, h) = assert_one_commit(&p, &resp, head);
    let msg = p.commit(h).message;
    assert!(
        msg.starts_with("삭제: ") && msg.contains("바뀐 문서"),
        "{msg}"
    );
    assert!(p.blob_at(h, "docs/수업/바뀐 문서.md").is_none());

    let c = p.commit(h);
    assert_eq!(
        (c.author_name.as_str(), c.author_email.as_str()),
        ("주인", "owner@example.com")
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_same_name_returns_409_path_exists() {
    let p = live_setup(|_| {}).await;
    let head = p.head();

    let doc = p.tree_op(&p.owner, &op_create_doc("결제", "환불")).await;
    assert_api_error(&doc, StatusCode::CONFLICT, "PATH_EXISTS");
    let folder = p
        .tree_op(&p.owner, &op_create_folder("", "결제", "XYZ"))
        .await;
    assert_api_error(&folder, StatusCode::CONFLICT, "PATH_EXISTS");
    let renamed = p.tree_op(&p.owner, &op_rename("결제", "수업")).await;
    assert_api_error(&renamed, StatusCode::CONFLICT, "PATH_EXISTS");
    assert_eq!(p.head(), head);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rename_without_parent_folder_edit_returns_403() {
    let p = live_setup(|_| {}).await;
    let kim = p
        .member("kim", "김", &[("doc", "결제/환불.md", "editor")])
        .await;
    let head = p.head();

    let resp = p.tree_op(&kim, &op_rename("결제/환불.md", "새 이름")).await;

    assert_api_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
    assert_eq!(p.head(), head);
    assert_eq!(
        p.tuples_of("kim").await,
        vec![("doc".into(), "결제/환불.md".into(), "editor".into())]
    );
}

fn wildcard_files() -> Files {
    let mut config = live_config();
    let prefixes = config["folderPrefixes"].as_object_mut().unwrap();
    for (folder, prefix) in [("a_b", "AB"), ("axb", "AX"), ("50%", "PC"), ("50x", "PX")] {
        prefixes.insert(folder.into(), prefix.into());
    }
    let mut files = with(live_files(), config_file(&config));
    for (folder, prefix) in [("a_b", "AB"), ("axb", "AX"), ("50%", "PC"), ("50x", "PX")] {
        files.push(file(&format!("docs/{folder}/.gitkeep"), ""));
        files.push(file(
            &format!("docs/{folder}/문서.md"),
            format!("---\nid: {prefix}-1\ntitle: 문서\nstatus: draft\n---\n\n{folder} 본문\n"),
        ));
    }
    files
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rename_and_move_update_tuple_paths_with_wildcard_chars() {
    let p = live_setup_files(wildcard_files(), |_| {}).await;
    p.member(
        "kim",
        "김",
        &[
            ("folder", "a_b", "editor"),
            ("doc", "a_b/문서.md", "viewer"),
            ("folder", "axb", "editor"),
            ("doc", "axb/문서.md", "viewer"),
            ("folder", "50%", "editor"),
            ("doc", "50%/문서.md", "viewer"),
            ("doc", "50x/문서.md", "viewer"),
        ],
    )
    .await;

    let renamed = p.tree_op(&p.owner, &op_rename("a_b", "a_c")).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());
    let moved = p.tree_op(&p.owner, &op_move("50%/문서.md", "수업")).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());

    let t = |ty: &str, path: &str, rel: &str| (ty.to_string(), path.to_string(), rel.to_string());
    let mut want = vec![
        t("doc", "50x/문서.md", "viewer"),
        t("doc", "a_c/문서.md", "viewer"),
        t("doc", "axb/문서.md", "viewer"),
        t("doc", "수업/문서.md", "viewer"),
        t("folder", "50%", "editor"),
        t("folder", "a_c", "editor"),
        t("folder", "axb", "editor"),
    ];
    want.sort();
    assert_eq!(p.tuples_of("kim").await, want);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_stale_tuples_at_target_path_are_removed() {
    let p = live_setup(|_| {}).await;
    p.member(
        "kim",
        "김",
        &[
            ("doc", "결제/새 이름.md", "viewer"),
            ("doc", "강의/옛 문서.md", "editor"),
        ],
    )
    .await;
    p.member("lee", "이", &[("doc", "결제/환불.md", "editor")])
        .await;

    let doc = p
        .tree_op(&p.owner, &op_rename("결제/환불.md", "새 이름"))
        .await;
    assert_eq!(doc.status, StatusCode::OK, "{}", doc.text());
    let folder = p.tree_op(&p.owner, &op_rename("수업", "강의")).await;
    assert_eq!(folder.status, StatusCode::OK, "{}", folder.text());

    assert_eq!(
        p.tuples_of("kim").await,
        vec![],
        "대상 경로와 그 아래에 남은 tuple은 지움"
    );
    assert_eq!(
        p.tuples_of("lee").await,
        vec![("doc".into(), "결제/새 이름.md".into(), "editor".into())]
    );
}

// --- 실패 주입 (표시 파일 복구) ---

/// 실패 주입 지점을 켠 서버로 `op`를 보낸다. 반환: (실패 주입 서버, 조작 전 head, 응답).
async fn crash_at(fault: FaultPoint, adjust: impl FnOnce(&mut Config)) -> (LiveProj, Oid, Resp) {
    let base = live_setup(|_| {}).await;
    let p = base.restart(|c| {
        adjust(c);
        c.fault_point = Some(fault);
    });
    let old = p.head();
    let resp = p
        .tree_op(&p.owner, &op_create_doc("수업", "중단 문서"))
        .await;
    assert!(
        !resp.status.is_success(),
        "{fault:?}: 실패해야 함 {}",
        resp.text()
    );
    (p, old, resp)
}

async fn op_log_rows(p: &LiveProj) -> i64 {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tree_op_log WHERE project_id = $1")
        .bind(&p.id)
        .fetch_one(&p.app.pool)
        .await
        .expect("tree_op_log");
    n
}

/// 복구 뒤 다음 조작이 `old` 위에 commit 1개를 쌓고, 중단된 조작의 결과는 없는지 본다.
async fn assert_next_op_builds_on(p: &LiveProj, old: Oid) {
    let resp = p
        .tree_op(&p.owner, &op_create_folder("", "다음", "NXT"))
        .await;
    let (_, head) = assert_one_commit(p, &resp, old);
    assert!(
        p.blob_at(head, "docs/수업/중단 문서.md").is_none(),
        "중단된 조작은 되돌림"
    );
    assert!(!p.marker().exists(), "표시 파일 삭제");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_crash_after_git_commit_is_reverted_on_next_lock() {
    let (p, old, _) = crash_at(FaultPoint::AfterGitCommit, |_| {}).await;
    assert!(p.marker().exists(), "멈춘 쓰기는 표시 파일을 남김");

    let next = p.restart(|_| {});
    assert_next_op_builds_on(&next, old).await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_size_check_error_rolls_back_immediately() {
    let base = live_setup(|_| {}).await;
    base.member("lee", "이", &[("doc", "결제/환불.md", "editor")])
        .await;
    let p = base.restart(|c| c.fault_point = Some(FaultPoint::SizeCheckError));
    let old = p.head();

    let resp = p
        .tree_op(&p.owner, &op_rename("결제/환불.md", "새 이름"))
        .await;

    assert_api_error(&resp, StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL");
    assert_eq!(p.head(), old, "main 되돌림");
    assert!(!p.marker().exists(), "표시 파일 삭제");
    assert_eq!(
        p.tuples_of("lee").await,
        vec![("doc".into(), "결제/환불.md".into(), "editor".into())],
        "DB ROLLBACK"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_crash_before_db_commit_is_reverted_on_server_start() {
    let (p, old, _) = crash_at(FaultPoint::BeforeDbCommit, |_| {}).await;
    assert!(p.marker().exists(), "멈춘 쓰기는 표시 파일을 남김");

    spec_app_server::worktree::recover_markers(&p.app.pool, &p.app.data_dir)
        .await
        .expect("시작 때 복구");

    assert_eq!(p.head(), old, "서버 시작 때 main 되돌림");
    assert!(!p.marker().exists(), "표시 파일 삭제");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_crash_during_quota_rollback_is_reverted_on_next_lock() {
    let (p, old, _) = crash_at(FaultPoint::DuringQuotaRollback, |c| c.project_max_bytes = 1).await;
    assert!(p.marker().exists(), "멈춘 쓰기는 표시 파일을 남김");

    let next = p.restart(|c| c.project_max_bytes = 100_000_000);
    assert_next_op_builds_on(&next, old).await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_crash_after_db_commit_keeps_op_and_cleans_marker() {
    let (p, old, _) = crash_at(FaultPoint::AfterDbCommit, |_| {}).await;
    assert!(p.marker().exists(), "멈춘 쓰기는 표시 파일을 남김");
    let crashed = p.head();
    assert_ne!(crashed, old, "COMMIT까지 끝난 조작");

    let next = p.restart(|_| {});
    let resp = next
        .tree_op(&next.owner, &op_create_folder("", "다음", "NXT"))
        .await;
    let (_, head) = assert_one_commit(&next, &resp, crashed);
    assert!(
        next.blob_at(head, "docs/수업/중단 문서.md").is_some(),
        "COMMIT된 조작은 유지"
    );
    assert!(!next.marker().exists(), "표시 파일 삭제");
    assert_eq!(op_log_rows(&next).await, 0, "표시 파일 다음에 행 삭제");
}

// --- 크기 상한 (EC-13) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_quota_reverts_main_but_delete_still_works() {
    let base = live_setup(|_| {}).await;
    let p = base.restart(|c| c.project_max_bytes = 1);
    let old = p.head();

    let made = p.tree_op(&p.owner, &op_create_doc("수업", "새 문서")).await;
    assert_api_error(&made, StatusCode::CONFLICT, "QUOTA");
    assert_eq!(p.head(), old, "QUOTA → main 되돌림");
    assert!(!p.marker().exists());

    let deleted = p.tree_op(&p.owner, &op_delete("수업/안내.md")).await;
    let (_, head) = assert_one_commit(&p, &deleted, old);
    assert!(
        p.blob_at(head, "docs/수업/안내.md").is_none(),
        "줄이는 조작은 상한을 넘어도 됨"
    );
}

// --- 삭제된 문서의 방 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_folder_delete_sends_gone_deleted_and_save_does_not_revive_row() {
    let p = live_setup(|_| {}).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut b = connect(&server, &p.id, &bee).await;
    b.join(GUIDE_ID).await;
    let from = b.mark();
    let seq = b.edit(GUIDE_ID, "저장 대기 중인 변경").await;
    assert!(b.wait_ack(from, GUIDE_ID, seq).await, "ack");

    let resp = p.tree_op(&p.owner, &op_delete("수업")).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());

    let gone = b
        .wait_for(from, WAIT, |f| {
            is_kind(f, spec_core::collab::frame::FrameKind::Gone, GUIDE_ID)
                && json_of(f)["reason"] == "deleted"
        })
        .await;
    assert!(gone.is_some(), "gone deleted");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        p.doc_state_rows(GUIDE_ID).await,
        0,
        "디바운스 저장이 행을 되살리지 않음"
    );
}
