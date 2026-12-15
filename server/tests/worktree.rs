//! 서버 작업 폴더(bare 저장소 + git worktree) 통합 테스트.

mod common;

use std::path::Path;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use git2::{Repository, RepositoryInitOptions, WorktreeAddOptions};
use spec_core::author::Author;

const MAIN: &str = "refs/heads/main";

/// `files`로 첫 commit을 만든 bare 저장소(`main`).
fn bare_with(dir: &Path, files: &Files) -> git2::Oid {
    let mut opts = RepositoryInitOptions::new();
    opts.bare(true).initial_head("main");
    let repo = Repository::init_opts(dir, &opts).expect("bare init");
    let src = TestRepo::new();
    let head = src.commit(files, &[]);
    // Why: TestRepo의 객체를 이 저장소로 옮기려고 pack을 그대로 색인한다.
    {
        let odb = repo.odb().unwrap();
        let mut w = odb.packwriter().unwrap();
        std::io::Write::write_all(&mut w, &src.pack(head)).unwrap();
        w.commit().unwrap();
    }
    let repo = Repository::open_bare(dir).unwrap();
    repo.reference(MAIN, head, true, "test").unwrap();
    repo.set_head(MAIN).unwrap();
    head
}

#[test]
fn ct07_spike_record_in_worktree_moves_bare_main() {
    let tmp = tempfile::tempdir().unwrap();
    let bare_dir = tmp.path().join("p.git");
    let old_head = bare_with(&bare_dir, &live_files());
    let bare = Repository::open_bare(&bare_dir).unwrap();

    let work = tmp.path().join("work").join("p");
    std::fs::create_dir_all(work.parent().unwrap()).unwrap();
    let main_ref = bare.find_reference(MAIN).unwrap();
    let mut opts = WorktreeAddOptions::new();
    opts.reference(Some(&main_ref));
    bare.worktree("p", &work, Some(&opts))
        .expect("bare 저장소에서 main으로 worktree add");

    let doc = work.join("docs").join("결제").join("환불.md");
    let before = std::fs::read_to_string(&doc).expect("worktree에 문서가 checkout됨");
    std::fs::write(&doc, format!("{before}추가 문단\n")).unwrap();

    let ctx = spec_core::project::open_project(work.to_str().unwrap())
        .expect("worktree를 spec_core 프로젝트로 연다");
    let author = Author {
        name: "기록자".into(),
        email: "rec@example.com".into(),
    };
    let info = spec_core::vcs::record::record_changes(&ctx, "spike 기록", Some(&author))
        .expect("worktree에서 record_changes");

    let bare = Repository::open_bare(&bare_dir).unwrap();
    let new_head = bare.refname_to_id(MAIN).unwrap();
    assert_eq!(
        new_head.to_string(),
        info.commit_id,
        "bare main = 새 commit"
    );
    let commit = bare.find_commit(new_head).unwrap();
    assert_eq!(commit.parent_id(0).unwrap(), old_head);
    assert_eq!(commit.message().ok(), Some("spike 기록"));
    assert_eq!(commit.author().email().ok(), Some("rec@example.com"));
    let blob = commit
        .tree()
        .unwrap()
        .get_path(Path::new("docs/결제/환불.md"))
        .unwrap()
        .to_object(&bare)
        .unwrap()
        .peel_to_blob()
        .unwrap();
    assert!(
        String::from_utf8_lossy(blob.content()).contains("추가 문단"),
        "bare에 새 내용이 들어감"
    );
    assert_eq!(info.file_count, 1);
}

// --- 작업 폴더 복구 (서버 경유) ---

fn work_dir(app: &TestApp, id: &str) -> std::path::PathBuf {
    app.data_dir.join("work").join(id)
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_dirty_work_dir_is_cleaned_before_next_write() {
    let p = live_setup(|_| {}).await;
    let made = p
        .tree_op(&p.owner, &op_create_folder("", "새 폴더", "NEW"))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let work = work_dir(&p.app, &p.id);
    assert!(work.is_dir(), "트리 조작 뒤 작업 폴더 {work:?}가 있어야 함");

    // Why: 이전 쓰기가 중간에 멈춘 흔적(추적 파일 변경 + 추적 안 된 파일)을 흉내 낸다.
    std::fs::write(work.join("docs/결제/환불.md"), "망가진 내용").unwrap();
    std::fs::write(work.join("docs/쓰레기.md"), "추적 안 된 파일").unwrap();

    let resp = p.tree_op(&p.owner, &op_create_doc("수업", "새 문서")).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let head = p.head();
    assert_eq!(resp.json()["head"], head.to_string());
    assert_eq!(
        p.blob_at(head, "docs/결제/환불.md"),
        Some(REFUND_LIVE.as_bytes().to_vec())
    );
    assert_eq!(
        p.blob_at(head, "docs/쓰레기.md"),
        None,
        "추적 안 된 파일은 commit되지 않음"
    );
    assert!(
        !work.join("docs/쓰레기.md").exists(),
        "추적 안 된 파일은 지움"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_broken_worktree_is_recreated_on_first_lock_after_restart() {
    let p = live_setup(|_| {}).await;
    let made = p
        .tree_op(&p.owner, &op_create_folder("", "새 폴더", "NEW"))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let work = work_dir(&p.app, &p.id);
    assert!(work.is_dir(), "트리 조작 뒤 작업 폴더 {work:?}가 있어야 함");

    // Why: 작업 폴더만 사라지고 bare 쪽 worktree 기록은 남은 상태(서버가 중간에 꺼진 경우).
    std::fs::remove_dir_all(&work).unwrap();
    let restarted = p.restart(|_| {});
    let resp = restarted
        .tree_op(&restarted.owner, &op_create_doc("수업", "새 문서"))
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert!(work.is_dir(), "첫 잠금 때 작업 폴더를 새로 만듦");
    let head = restarted.head();
    assert!(restarted.blob_at(head, "docs/수업/새 문서.md").is_some());
}
