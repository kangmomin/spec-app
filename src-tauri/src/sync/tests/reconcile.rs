//! reconcile(이동·내용 변경·삭제), 첫 sync, 회수.

use std::fs;

use spec_core::access::Role;
use spec_core::collab::frame::FrameKind;

use super::*;
use crate::server::read_link;
use crate::sync::{DocMove, NoticeKind, NoticeReason, SyncEvent, SyncState, TreeOp, TreeOpOutput};

fn moves(env: &Env) -> Vec<DocMove> {
    lock(&env.events)
        .iter()
        .filter_map(|e| match e {
            SyncEvent::DocsChanged(c) => Some(c.moves.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn body_of(env: &Env, rel: &str) -> String {
    text_of(&env.read(rel).unwrap_or_default())
}

/// 저장 전 편집 1개를 남기고 세션을 닫아 pending 문서를 만든다.
async fn make_pending(env: &Env, manager: &SyncManager, path: &str, text: &str) {
    env.fake.with(|l| l.auto_save = false);
    let channel = Captured::default();
    let opened = open(manager, path, &channel).await;
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, text);
    within(manager.push(&opened.session, 1, update)).await.expect("collab_push");
    eventually("ack", || channel.has(FrameKind::Ack)).await;
    within(manager.close(&opened.session)).await.expect("collab_close");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reconcile_swaps_two_docs_by_doc_id_without_overwrite() {
    let env = Env::new(&[("f1/a.md", doc_bytes("SP-1", "a", "첫째")), ("f2/a.md", doc_bytes("SP-2", "a", "둘째"))]).await;
    let _manager = env.online().await;
    env.fake.with(|l| {
        let one = l.files.remove("docs/f1/a.md").unwrap();
        let two = l.files.remove("docs/f2/a.md").unwrap();
        l.files.insert("docs/f2/a.md".into(), one);
        l.files.insert("docs/f1/a.md".into(), two);
        l.commit_tree();
    });
    eventually("교환 이동", || body_of(&env, "f1/a.md").contains("둘째") && body_of(&env, "f2/a.md").contains("첫째")).await;
    assert!(body_of(&env, "f1/a.md").contains("id: SP-2"));
    assert!(body_of(&env, "f2/a.md").contains("id: SP-1"));
    let moved = moves(&env);
    assert!(moved.contains(&DocMove { from: "f1/a.md".into(), to: "f2/a.md".into() }), "{moved:?}");
    assert!(moved.contains(&DocMove { from: "f2/a.md".into(), to: "f1/a.md".into() }), "{moved:?}");
    assert!(backup_files(&env.store()).is_empty(), "이동은 백업하지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_pending_doc_moved_by_other_keeps_local_y_without_backup() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("sub/b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let manager = env.online().await;
    make_pending(&env, &manager, "a.md", "옮기기 전 내 변경").await;
    let before = env.local_doc("SP-1").expect("pending 로컬 Y");

    env.fake.with(|l| {
        l.move_file("docs/a.md", "docs/sub/a.md");
        l.commit_tree();
    });
    eventually("로컬 파일만 옮김", || env.exists("sub/a.md") && !env.exists("a.md")).await;
    let after = env.local_doc("SP-1").expect("이동해도 로컬 Y 유지");
    assert_eq!(markdown_of(&after.state), markdown_of(&before.state));
    assert!(after.is_pending());
    assert!(backup_files(&env.store()).is_empty(), "남 때문에 이동한 pending 문서는 백업하지 않는다");
    assert!(moves(&env).contains(&DocMove { from: "a.md".into(), to: "sub/a.md".into() }));
    eventually("pending 경로도 새 경로", || manager.status().pending_paths == vec!["sub/a.md".to_string()]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_own_rename_keeps_open_session() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;

    let out = within(manager.tree_op(TreeOp::Rename { path: "a.md".into(), new_name: "새이름".into() })).await.expect("이름 변경");
    assert_eq!(out, TreeOpOutput::Path("새이름.md".into()));
    assert!(env.exists("새이름.md") && !env.exists("a.md"), "반환 전에 reconcile을 끝낸다");

    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "이름 바꾼 뒤 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("같은 세션으로 push");
    eventually("열린 세션이 그대로 서버로 보냄", || env.fake.with(|l| l.doc_markdown("SP-1").contains("이름 바꾼 뒤 변경"))).await;
    assert!(!channel.has(FrameKind::Reset) && !channel.has(FrameKind::Gone), "내 이름 변경으로 편집기를 다시 만들지 않는다");
    assert!(moves(&env).contains(&DocMove { from: "a.md".into(), to: "새이름.md".into() }));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_remote_rename_updates_title_of_joined_doc_from_base() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "열린 문서의 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("collab_push");
    eventually("서버 반영", || env.fake.with(|l| l.doc_markdown("SP-1").contains("열린 문서의 변경"))).await;

    env.fake.with(|l| {
        let bytes = retitled(&l.files["docs/a.md"], "바뀐");
        l.files.remove("docs/a.md");
        l.files.insert("docs/바뀐.md".into(), bytes);
        l.commit_tree();
    });
    eventually("새 경로에 새 title", || body_of(&env, "바뀐.md").contains("title: 바뀐")).await;
    let text = body_of(&env, "바뀐.md");
    assert!(text.contains("열린 문서의 변경"), "본문의 출처는 Y: {text}");
    assert!(!env.exists("a.md"));
    assert!(env.fake.with(|l| l.batch_paths.contains(&"docs/바뀐.md".to_string())), "join된 문서도 base는 files/batch로 받는다");
    assert!(!channel.has(FrameKind::Reset));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_unjoined_changed_doc_is_written_from_files_batch() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let _manager = env.online().await;
    let next = doc_bytes("SP-2", "b", "서버에서 바뀐 내용");
    env.fake.with(|l| {
        l.files.insert("docs/b.md".into(), next.clone());
        l.commit_tree();
    });
    eventually("files/batch 내용으로 씀", || env.read("b.md") == Some(next.clone())).await;
    assert!(env.fake.with(|l| l.batch_paths.contains(&"docs/b.md".to_string())));
    assert_eq!(env.local_doc("SP-2"), None, "join 안 된 문서는 로컬 Y를 두지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reconcile_delete_backs_up_pending_and_deletes_acked_only() {
    let env = Env::new(&[
        ("a.md", doc_bytes("SP-1", "a", "가나다")),
        ("b.md", doc_bytes("SP-2", "b", "라마바")),
        ("note.txt", "메모".as_bytes().to_vec()),
    ])
    .await;
    let manager = env.online().await;
    make_pending(&env, &manager, "a.md", "지워질 문서의 내 변경").await;
    let channel = Captured::default();
    let opened = open(&manager, "b.md", &channel).await;
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "저장된 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("collab_push");
    eventually("ack", || channel.has(FrameKind::Ack)).await;
    env.fake.with(|l| l.save_now("SP-2"));
    within(manager.close(&opened.session)).await.expect("collab_close");

    env.fake.with(|l| {
        for path in ["docs/a.md", "docs/b.md", "docs/note.txt"] {
            l.files.remove(path);
        }
        l.commit_tree();
    });
    eventually("문서·파일 삭제", || !env.exists("a.md") && !env.exists("b.md") && !env.exists("note.txt")).await;
    let backups = backup_files(&env.store());
    assert_eq!(backups.len(), 1, "pending 문서만 백업: {backups:?}");
    assert!(backups[0].1.contains("지워질 문서의 내 변경"));
    assert_eq!(env.local_doc("SP-1"), None, "로컬 Y도 지움");
    eventually("removed 알림(head 다름 → deleted)", || {
        env.notices().iter().any(|n| n.kind == NoticeKind::Removed && n.reason == Some(NoticeReason::Deleted) && n.count == 2)
    })
    .await;
    assert!(env.notices().iter().any(|n| n.kind == NoticeKind::BackedUp && n.count == 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reconcile_hidden_doc_with_same_head_reports_hidden() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let manager = env.online().await;
    env.fake.with(|l| {
        l.hidden.insert("docs/b.md".into());
    });
    within(manager.reconcile()).await.expect("reconcile");
    assert!(!env.exists("b.md") && env.exists("a.md"));
    assert!(env.has_notice(NoticeKind::Removed, Some(NoticeReason::Hidden)), "head가 같으면 hidden");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_tree_op_returns_after_reconcile_and_collab_open_succeeds() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    let manager = env.online().await;
    let out = within(manager.tree_op(TreeOp::CreateDoc { folder_path: String::new(), title: "새 문서".into() })).await.expect("문서 만들기");
    let TreeOpOutput::Doc(created) = out else { panic!("CreatedDoc을 돌려줘야 한다: {out:?}") };
    assert_eq!(created.path, "새 문서.md");
    assert_eq!(created.meta.title, "새 문서");
    assert!(created.meta.id.starts_with("SP-"));
    assert!(env.exists("새 문서.md"), "반환 head까지 reconcile한 뒤 돌아온다");

    let channel = Captured::default();
    let opened = within(manager.open(&created.path, Some(&created.meta.id), channel.sink())).await.expect("바로 collab_open");
    assert_eq!(opened.doc_id, created.meta.id);
    assert_eq!((opened.editable, opened.reason), (true, None));

    let out = within(manager.tree_op(TreeOp::CreateFolder { parent_path: String::new(), name: "새 폴더".into(), prefix: "NEW".into() }))
        .await
        .expect("폴더 만들기");
    let TreeOpOutput::Folder(node) = out else { panic!("TreeNode를 돌려줘야 한다: {out:?}") };
    assert_eq!(node.path, "새 폴더");
    assert!(env.doc_path("새 폴더").is_dir());
    assert_eq!(env.fake.with(|l| l.tree_ops.len()), 2, "트리 조작은 서버로 보낸다");
}

// ---------- 첫 sync ----------

/// 로컬 기록 = 서버 HEAD인 상태에서 로컬만 고친 프로젝트. 서버는 SP-2를 옮기고 SP-3을 숨긴다.
async fn first_sync_env() -> Env {
    let docs = [
        ("a.md", doc_bytes("SP-1", "a", "서버와 같은 원본")),
        ("moved.md", doc_bytes("SP-2", "moved", "옮겨질 문서")),
        ("secret.md", doc_bytes("SP-3", "secret", "권한 없는 문서")),
        ("crlf.md", doc_bytes("SP-5", "crlf", "줄바꿈만 다른 문서")),
        ("b.md", doc_bytes("SP-6", "b", "작업 중 문서")),
        ("c.md", doc_bytes("SP-7", "c", "그대로인 문서")),
    ];
    let env = Env::prepared(&docs, Some(Role::Editor), |files| {
        let moved = files.remove("docs/moved.md").unwrap();
        files.insert("docs/sub/moved.md".into(), moved);
    })
    .await;
    env.fake.with(|l| {
        l.hidden.insert("docs/secret.md".into());
    });
    // Why: v0.5.0에서 로컬로 기록한 변경(서버 HEAD와 다른 commit).
    fs::write(env.doc_path("a.md"), doc_bytes("SP-1", "a", "내 로컬 기록")).unwrap();
    let author = Author { name: "테스트 작성자".into(), email: "tester@example.com".into() };
    record_changes(&env.ctx, "로컬 기록", Some(&author)).unwrap();
    // Why: 기록하지 않은 변경, 줄바꿈만 다른 파일, 서버에 없는 로컬 전용 문서.
    fs::write(env.doc_path("b.md"), doc_bytes("SP-6", "b", "기록 안 한 내 변경")).unwrap();
    let crlf = text_of(&env.read("crlf.md").unwrap()).replace('\n', "\r\n");
    fs::write(env.doc_path("crlf.md"), crlf).unwrap();
    fs::write(env.doc_path("local.md"), doc_bytes("SP-4", "local", "로컬 전용")).unwrap();
    fs::write(env.doc_path("mine.txt"), "로컬 전용 메모").unwrap();
    env
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_first_sync_backs_up_only_locally_changed_docs() {
    let env = first_sync_env().await;
    let _manager = env.online().await;
    eventually("첫 sync 끝(manifest 저장)", || env.store().read_manifest().ok().flatten().is_some()).await;

    let backups = backup_files(&env.store());
    let names: Vec<&str> = backups.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["a.md", "b.md", "local.md"], "로컬 기록·git status 변경·로컬 전용 문서만 백업");
    assert!(backups.iter().any(|(_, t)| t.contains("내 로컬 기록")));
    assert!(backups.iter().any(|(_, t)| t.contains("기록 안 한 내 변경")));
    assert!(env.notices().iter().any(|n| n.kind == NoticeKind::BackedUp && n.count == 3));

    assert!(body_of(&env, "a.md").contains("서버와 같은 원본"), "백업 뒤 서버 내용으로 덮음");
    assert!(body_of(&env, "b.md").contains("작업 중 문서"));
    assert!(!env.exists("local.md"), "로컬 전용 문서는 백업 폴더로 옮긴다");
    assert!(env.exists("crlf.md"), "줄바꿈만 다른 파일은 고치지 않은 파일");
    assert!(env.exists("mine.txt"), "문서가 아닌 로컬 전용 파일은 그대로 둔다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_first_sync_moves_docs_by_doc_id_and_deletes_hidden_untouched() {
    let env = first_sync_env().await;
    let _manager = env.online().await;
    eventually("첫 sync 끝(manifest 저장)", || env.store().read_manifest().ok().flatten().is_some()).await;
    assert!(env.exists("sub/moved.md") && !env.exists("moved.md"), "manifest의 docId 경로로 옮김");
    assert!(!env.exists("secret.md"), "권한 없는 고치지 않은 문서는 지움");
    assert!(!backup_files(&env.store()).iter().any(|(n, _)| n == "moved.md" || n == "secret.md" || n == "crlf.md" || n == "c.md"));
    assert!(body_of(&env, "c.md").contains("그대로인 문서"));
}

// ---------- 회수 ----------

#[tokio::test(flavor = "multi_thread")]
async fn ct09_live_404_alone_does_not_delete_files() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    env.fake.with(|l| l.live = Some(Reply::not_found()));
    let manager = env.manager();
    within(manager.start()).await.expect("sync 시작");
    eventually("/access로 다시 확인", || env.fake.with(|l| l.access_requests) >= 1).await;
    eventually("offline", || manager.status().state == SyncState::Offline).await;
    assert!(env.exists("a.md"), "WS 404만으로는 지우지 않는다");
    assert_ne!(read_link(&env.root()).unwrap().unwrap().state, LinkState::Revoked);

    env.fake.with(|l| l.live = Some(Reply::text(404, "not here")));
    within(manager.set_enabled(false)).await.expect("끔");
    within(manager.set_enabled(true)).await.expect("켬");
    pause(500).await;
    assert!(env.exists("a.md"), "서버 형식이 아닌 404도 지우지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_owner_revoked_keeps_files_and_marks_link_revoked() {
    let env = Env::with_role(&[("a.md", doc_bytes("SP-1", "a", "가나다"))], Some(Role::Owner)).await;
    env.fake.with(|l| l.access = Reply::not_found());
    let manager = env.manager();
    within(manager.start()).await.expect("sync 시작");
    eventually("revoked", || manager.status().state == SyncState::Revoked).await;
    assert_eq!(read_link(&env.root()).unwrap().unwrap().state, LinkState::Revoked);
    assert!(env.exists("a.md"), "마지막 역할이 owner면 파일을 지우지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_revoked_while_app_closed_deletes_manifest_files_on_start() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let first = env.online().await;
    make_pending(&env, &first, "a.md", "회수 전 내 변경").await;
    within(first.shutdown()).await;
    drop(first);
    fs::write(env.doc_path("mine.txt"), "로컬 전용 메모").unwrap();

    env.fake.with(|l| l.access = Reply::not_found());
    let second = env.manager();
    within(second.start()).await.expect("다시 시작");
    eventually("시작 때 회수 처리", || !env.exists("a.md") && !env.exists("b.md")).await;
    assert!(env.root().join(".git").is_dir() && env.root().join(".spec").is_dir(), ".git·.spec은 남긴다");
    assert!(env.exists("mine.txt"), "manifest에 없는 파일은 지우지 않는다");
    assert!(backup_files(&env.store()).iter().any(|(_, t)| t.contains("회수 전 내 변경")), "pending 문서는 백업");
    assert!(env.has_notice(NoticeKind::Removed, Some(NoticeReason::Revoked)));
    assert_eq!(second.status().state, SyncState::Revoked);
    assert_eq!(read_link(&env.root()).unwrap().unwrap().state, LinkState::Revoked);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_close_4404_rechecks_access_then_deletes() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    let manager = env.online().await;
    let before = env.fake.with(|l| l.access_requests);
    env.fake.with(|l| {
        l.access = Reply::not_found();
        l.close_all(4404);
    });
    eventually("/access 재확인", || env.fake.with(|l| l.access_requests) > before).await;
    eventually("revoked", || manager.status().state == SyncState::Revoked).await;
    eventually("파일 삭제", || !env.exists("a.md")).await;
    assert!(env.has_notice(NoticeKind::Removed, Some(NoticeReason::Revoked)));
}
