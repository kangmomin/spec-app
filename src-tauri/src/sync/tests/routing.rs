//! 연결된 프로젝트의 IPC 라우팅: 로컬 쓰기 거부, sync 꺼짐·offline 오류, 서버 상태·기록, 화면 형식.

use serde_json::json;
use spec_core::ErrorCode;
use spec_core::project::create_project;

use super::*;
use crate::sync::store::SyncSettings;
use crate::sync::{
    CollabReason, DocMove, DocsChanged, NoticeKind, NoticeReason, RecordSkipped, SyncRecordInfo, SyncState, SyncStatus, TreeOp,
    reject_local_write,
};

fn code<T: std::fmt::Debug>(result: Result<T, spec_core::AppError>) -> ErrorCode {
    result.expect_err("실패해야 한다").code
}

fn all_ops() -> Vec<TreeOp> {
    vec![
        TreeOp::CreateFolder { parent_path: String::new(), name: "폴더".into(), prefix: "FD".into() },
        TreeOp::CreateDoc { folder_path: String::new(), title: "문서".into() },
        TreeOp::Rename { path: "a.md".into(), new_name: "b".into() },
        TreeOp::Move { path: "a.md".into(), target_folder_path: "sub".into() },
        TreeOp::Delete { path: "a.md".into() },
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_linked_project_rejects_local_write_doc() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    assert_eq!(code(reject_local_write(&env.root())), ErrorCode::SyncRequired, "연결된 프로젝트의 write_doc은 거부");

    let plain = env.dir.path().join("plain");
    fs::create_dir(&plain).unwrap();
    let sources = AuthorSources { app_config_dir: env.dir.path().join("cfg2"), global_git_configs: Vec::new() };
    let author = Author { name: "작성자".into(), email: "a@example.com".into() };
    create_project(plain.to_str().unwrap(), "로컬", "LC", Some(author), &sources).unwrap();
    assert!(reject_local_write(&plain).is_ok(), "연결 안 된 프로젝트는 지금과 같다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_sync_off_returns_sync_required_without_server_requests() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    env.store().write_settings(&SyncSettings { enabled: false }).expect("sync 끔");
    let manager = env.manager();
    within(manager.start()).await.expect("sync 시작");
    for op in all_ops() {
        assert_eq!(code(within(manager.tree_op(op.clone())).await), ErrorCode::SyncRequired, "{op:?}");
    }
    assert_eq!(code(within(manager.record_changes("사유")).await), ErrorCode::SyncRequired);
    assert_eq!(code(within(manager.get_status()).await), ErrorCode::SyncRequired);
    env.fake.with(|l| {
        assert!(l.tree_ops.is_empty() && l.record_bodies.is_empty(), "서버로 보내지 않는다");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_offline_returns_server_unreachable() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    env.fake.with(|l| l.live = Some(Reply::text(502, "bad gateway")));
    let manager = env.manager();
    within(manager.start()).await.expect("sync 시작");
    eventually("offline", || manager.status().state == SyncState::Offline).await;
    for op in all_ops() {
        assert_eq!(code(within(manager.tree_op(op.clone())).await), ErrorCode::ServerUnreachable, "{op:?}");
    }
    assert_eq!(code(within(manager.record_changes("사유")).await), ErrorCode::ServerUnreachable);
    assert!(env.fake.with(|l| l.tree_ops.is_empty() && l.record_bodies.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_get_status_routes_to_server_and_keeps_ipc_shape() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다"))]).await;
    env.fake.with(|l| l.status = Reply::json(200, r#"{"hasChanges":true,"changedDocs":[{"path":"docs/a.md","title":"a"}]}"#));
    let manager = env.online().await;
    let status = within(manager.get_status()).await.expect("get_status");
    assert!(status.has_changes);
    assert_eq!(status.changed_docs.len(), 1);
    assert!(status.changed_docs[0].ends_with("a.md"), "changedDocs IPC 형태는 경로 글자: {:?}", status.changed_docs);
}

#[test]
fn ct09_sync_types_match_ipc_ts() {
    let status = SyncStatus { enabled: true, state: SyncState::SignedOut, pending_paths: vec!["a.md".into()] };
    assert_eq!(serde_json::to_value(status).unwrap(), json!({ "enabled": true, "state": "signedOut", "pendingPaths": ["a.md"] }));
    let notice = SyncNotice { kind: NoticeKind::BackedUp, reason: Some(NoticeReason::Revoked), count: 2, dir: Some("백업".into()) };
    assert_eq!(serde_json::to_value(notice).unwrap(), json!({ "kind": "backedUp", "reason": "revoked", "count": 2, "dir": "백업" }));
    let changed = DocsChanged { paths: vec!["b.md".into()], moves: vec![DocMove { from: "a.md".into(), to: "b.md".into() }] };
    assert_eq!(serde_json::to_value(changed).unwrap(), json!({ "paths": ["b.md"], "moves": [{ "from": "a.md", "to": "b.md" }] }));
    assert_eq!(serde_json::to_value(CollabReason::NotInManifest).unwrap(), json!("notInManifest"));
    let info = SyncRecordInfo {
        commit_id: "c".into(),
        file_count: 1,
        skipped: vec![RecordSkipped { path: "big.md".into(), code: ErrorCode::TooLarge }],
    };
    assert_eq!(
        serde_json::to_value(info).unwrap(),
        json!({ "commitId": "c", "fileCount": 1, "skipped": [{ "path": "big.md", "code": "TOO_LARGE" }] })
    );
}
