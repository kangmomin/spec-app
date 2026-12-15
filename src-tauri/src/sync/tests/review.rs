//! 백업 실패, 세션 교체, 회수 정리 이어 하기, 경로 검사, 이동 충돌, 응답 크기, 로그 되돌리기, 빈 변경, 연결 감시.

use std::fs;
use std::io::{self, Write};
use std::time::Duration;

use serde_json::{Value, json};
use spec_core::ErrorCode;
use spec_core::access::Role;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::ydoc;
use yrs::{ReadTxn, Transact, XmlFragment};

use super::*;
use crate::server::read_link;
use crate::sync::docs::checked_path;
use crate::sync::reconcile::batches;
use crate::sync::session::{DocEntry, Join, Out, adds_to_server};
use crate::sync::store::{DocFlags, LocalDoc, LogFile, SyncSettings, SyncStore, write_records};
use crate::sync::{NoticeKind, NoticeReason, SyncState, TreeOp, TreeOpOutput, to_docs_rel};

fn one_doc() -> Vec<(&'static str, Vec<u8>)> {
    vec![("a.md", doc_bytes("SP-1", "a", "가나다"))]
}

fn json_of(frame: &Frame) -> Value {
    frame.json::<Value>().ok().flatten().unwrap_or(Value::Null)
}

/// 첫 문단을 지운다(새 블록 없이 delete set만 있는 편집). 돌려주는 값 = (편집 뒤 상태, 편집 update).
fn delete_first(state: &[u8], client_id: u64) -> (Vec<u8>, Vec<u8>) {
    let doc = ydoc::new_doc(Some(client_id));
    ydoc::apply_update(&doc, state).unwrap();
    let before = doc.transact().state_vector();
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        body.remove_range(&mut txn, 0, 1);
    }
    let update = doc.transact().encode_diff_v1(&before);
    (ydoc::encode_state(&doc), update)
}

fn state_file(env: &Env, doc_id: &str, ext: &str) -> std::path::PathBuf {
    env.store().project_dir().join("state").join(format!("{}.{ext}", SyncStore::doc_key(doc_id)))
}

fn meta_json(env: &Env, doc_id: &str) -> Value {
    fs::read(state_file(env, doc_id, "meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

/// 백업 폴더 자리에 파일을 두어 백업이 실패하게 한다.
fn block_backup(env: &Env) {
    let root = env.store().backup_root();
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::write(&root, b"not a folder").unwrap();
}

fn unblock_backup(env: &Env) {
    fs::remove_file(env.store().backup_root()).unwrap();
}

fn removed_notices(env: &Env, reason: NoticeReason) -> usize {
    env.notices().iter().filter(|n| n.kind == NoticeKind::Removed && n.reason == Some(reason)).count()
}

async fn make_pending(env: &Env, manager: &SyncManager, path: &str, text: &str) {
    env.fake.with(|l| l.auto_save = false);
    let channel = Captured::default();
    let opened = open(manager, path, &channel).await;
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, text);
    within(manager.push(&opened.session, 1, update)).await.expect("collab_push");
    eventually("ack", || channel.has(FrameKind::Ack)).await;
    within(manager.close(&opened.session)).await.expect("collab_close");
}

// ---------- 로컬 저장 ----------

struct FailingLog {
    data: Vec<u8>,
    fail_after: usize,
}

impl Write for FailingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.fail_after.saturating_sub(self.data.len());
        if room == 0 {
            return Err(io::Error::other("disk full"));
        }
        let n = room.min(buf.len());
        self.data.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl LogFile for FailingLog {
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.data.truncate(len as usize);
        Ok(())
    }
}

#[test]
fn ylog_write_failure_restores_the_original_length() {
    let mut file = FailingLog { data: vec![7; 10], fail_after: 15 };
    assert!(write_records(&mut file, 10, &[1; 20]).is_err());
    assert_eq!(file.data, vec![7; 10], "반쯤 쓴 레코드를 남기지 않는다");

    let mut file = FailingLog { data: vec![7; 10], fail_after: 100 };
    assert_eq!(write_records(&mut file, 10, &[1; 20]).unwrap(), 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn meta_keeps_all_editor_ids_and_marks_first_unconfirmed_push() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "첫째 문단"))]).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    let (state, update) = edit(&opened.update, EDITOR_CLIENT, "저장될 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("saved 뒤 확인됨", || meta_json(&env, "SP-1")["unconfirmed"] == json!(false)).await;

    env.fake.with(|l| l.auto_save = false);
    let (state, update) = delete_first(&state, EDITOR_CLIENT);
    within(manager.push(&opened.session, 2, update)).await.expect("지우기만 한 push");
    assert_eq!(meta_json(&env, "SP-1")["unconfirmed"], json!(true), "saved 뒤 첫 편집은 바로 디스크에 '확인 안 됨'을 남긴다");
    let (_, update) = edit(&state, EDITOR_CLIENT + 1, "다시 연 편집기의 변경");
    within(manager.push(&opened.session, 3, update)).await.expect("다른 client id의 push");
    let mine = meta_json(&env, "SP-1")["mine"].as_array().cloned().unwrap_or_default();
    assert!(mine.contains(&json!(EDITOR_CLIENT)) && mine.contains(&json!(EDITOR_CLIENT + 1)), "{mine:?}");

    // Why: 정리 없이 꺼진 것처럼 버리고, 연결하지 않는 관리자로 다시 읽는다.
    drop(manager);
    env.store().write_settings(&SyncSettings { enabled: false }).unwrap();
    let again = env.manager();
    within(again.start()).await.expect("다시 시작");
    eventually("재시작 뒤에도 보내지 않은 변경", || again.status().pending_paths == vec!["a.md".to_string()]).await;
}

// ---------- 백업 실패 ----------

#[tokio::test(flavor = "multi_thread")]
async fn rebuild_is_skipped_when_backup_fails() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    block_backup(&env);
    env.fake.with(|l| l.reject = Some("FORBIDDEN"));
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "백업 못 한 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");

    eventually("거부 알림", || channel.has(FrameKind::Rejected)).await;
    eventually("로컬 Y의 변경은 .md에 남음", || env.read("a.md").is_some_and(|b| text_of(&b).contains("백업 못 한 변경"))).await;
    pause(400).await;
    assert!(!channel.has(FrameKind::Reset), "백업하지 못하면 다시 만들지 않는다");
    assert!(!env.has_notice(NoticeKind::BackedUp, None), "백업하지 못하면 백업 알림도 없다");
    assert_eq!(env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()), 1, "다시 join하지 않는다");
    eventually("보내지 않은 변경으로 표시", || manager.status().pending_paths == vec!["a.md".to_string()]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_keeps_deleted_doc_when_backup_fails() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let manager = env.online().await;
    make_pending(&env, &manager, "a.md", "지워질 문서의 내 변경").await;
    block_backup(&env);
    env.fake.with(|l| {
        l.files.remove("docs/a.md");
        l.commit_tree();
    });
    pause(800).await;
    assert!(env.exists("a.md"), "백업하지 못하면 지우지 않는다");
    assert!(state_file(&env, "SP-1", "meta.json").exists(), "로컬 Y도 남긴다");
    assert_eq!(removed_notices(&env, NoticeReason::Deleted), 0);

    unblock_backup(&env);
    within(manager.reconcile()).await.expect("다시 맞춤");
    assert!(!env.exists("a.md"));
    assert!(backup_files(&env.store()).iter().any(|(_, t)| t.contains("지워질 문서의 내 변경")));
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_local_y_is_moved_to_backup_not_overwritten() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let (generation, server_state) = env.fake.with(|l| (l.doc("SP-1").generation.clone(), l.doc("SP-1").state.clone()));
    for id in ["SP-1", "SP-2"] {
        let doc = LocalDoc { generation: generation.clone(), client_id: 7000, state: server_state.clone(), acked_sv: Vec::new(), md_sv: Vec::new() };
        env.store().save_doc(id, &doc).unwrap();
        fs::write(state_file(&env, id, "ydoc"), [0xff; 16]).unwrap();
    }
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    assert!(opened.editable);
    eventually("열 때 읽지 못한 로컬 Y를 백업", || env.has_notice(NoticeKind::BackedUp, None)).await;
    let key = SyncStore::doc_key("SP-1");
    assert!(backup_files(&env.store()).iter().any(|(n, _)| *n == format!("{key}.ydoc")));

    env.fake.with(|l| {
        l.files.remove("docs/b.md");
        l.commit_tree();
    });
    eventually("문서 삭제", || !env.exists("b.md")).await;
    let key = SyncStore::doc_key("SP-2");
    assert!(backup_files(&env.store()).iter().any(|(n, _)| *n == format!("{key}.meta.json")), "읽지 못한 로컬 Y는 지우지 않고 옮긴다");
}

// ---------- 세션 교체 ----------

#[tokio::test(flavor = "multi_thread")]
async fn open_during_reset_returns_new_session_and_old_push_errors() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let first = Captured::default();
    let opened = open(&manager, "a.md", &first).await;
    env.fake.with(|l| {
        l.reject = Some("FORBIDDEN");
        l.defer_joins = true;
    });
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "거부될 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("다시 만들기 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 2).await;

    let second = Captured::default();
    let (result, ()) = tokio::join!(within(manager.open("a.md", None, second.sink())), async {
        pause(300).await;
        env.fake.with(|l| {
            l.reject = None;
            l.release_joins();
        });
    });
    let reopened = result.expect("reset을 기다린 collab_open");
    let reset = second.of(FrameKind::Reset);
    assert_eq!(reset.len(), 1);
    assert_eq!(json_of(&reset[0])["session"], json!(reopened.session), "돌려준 세션 = reset 뒤 세션");
    assert!(reopened.editable);

    let err = within(manager.push(&opened.session, 2, Vec::new())).await.expect_err("옛 세션 push");
    assert_eq!(err.code, ErrorCode::Conflict);
    within(manager.close(&opened.session)).await.expect("옛 세션 close는 그냥 끝");

    let (_, update) = edit(&reopened.update, EDITOR_CLIENT + 2, "새 세션의 변경");
    within(manager.push(&reopened.session, 1, update)).await.expect("새 세션 push");
    eventually("새 세션 변경이 서버로", || env.fake.with(|l| l.doc_markdown("SP-1").contains("새 세션의 변경"))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_during_rebuild_are_kept_in_backup_not_dropped() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| {
        l.reject = Some("FORBIDDEN");
        l.defer_joins = true;
    });
    let (state, update) = edit(&opened.update, EDITOR_CLIENT, "거부될 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("다시 만들기 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 2).await;

    let (_, update) = edit(&state, EDITOR_CLIENT, "다시 만드는 동안의 변경");
    within(manager.push(&opened.session, 2, update)).await.expect("다시 만드는 동안의 push도 로컬에 저장");
    env.fake.with(|l| {
        l.reject = None;
        l.release_joins();
    });
    eventually("reset", || channel.has(FrameKind::Reset)).await;
    eventually("그 사이 편집도 백업", || backup_files(&env.store()).iter().any(|(_, t)| t.contains("다시 만드는 동안의 변경"))).await;
    assert!(!env.fake.with(|l| l.doc_markdown("SP-1")).contains("다시 만드는 동안의 변경"), "서버로 보내지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn tree_op_accepts_newer_head_after_another_commit() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    env.fake.with(|l| l.commit_after_op = true);
    let before = env.fake.with(|l| l.manifest_requests);

    let out = within(manager.tree_op(TreeOp::Rename { path: "a.md".into(), new_name: "새이름".into() })).await.expect("이름 변경");

    assert_eq!(out, TreeOpOutput::Path("새이름.md".into()));
    assert!(env.exists("새이름.md") && !env.exists("a.md"), "반환 전에 reconcile을 끝낸다");
    let rounds = env.fake.with(|l| l.manifest_requests) - before;
    assert!(rounds < 8, "더 새 head로 맞추면 다시 묻지 않고 끝낸다(manifest 요청 {rounds}번)");
}

// ---------- 회수 ----------

#[tokio::test(flavor = "multi_thread")]
async fn revoked_link_written_by_refresh_is_still_cleaned_once() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let first = env.online().await;
    within(first.shutdown()).await;
    drop(first);
    env.fake.with(|l| l.access = Reply::not_found());
    within(env.client.refresh_link(&env.root())).await.expect("화면의 권한 확인");
    assert_eq!(read_link(&env.root()).unwrap().unwrap().state, LinkState::Revoked);
    assert!(env.exists("a.md"), "링크 확인만으로는 지우지 않는다");

    let second = env.manager();
    within(second.start()).await.expect("시작");
    eventually("시작 때 정리를 이어서 함", || !env.exists("a.md") && !env.exists("b.md")).await;
    assert!(env.store().read_access().unwrap().is_some_and(|r| r.revoke_cleaned));
    assert_eq!(removed_notices(&env, NoticeReason::Revoked), 1);
    within(second.shutdown()).await;
    drop(second);

    let third = env.manager();
    within(third.start()).await.expect("다시 시작");
    assert_eq!(third.status().state, SyncState::Revoked);
    pause(300).await;
    assert_eq!(removed_notices(&env, NoticeReason::Revoked), 1, "정리를 마친 뒤에는 다시 하지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_while_running_cleans_revoked_project() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    env.fake.with(|l| l.access = Reply::not_found());
    within(env.client.refresh_link(&env.root())).await.expect("화면의 권한 확인");
    within(manager.after_link_refresh()).await;
    assert!(!env.exists("a.md"));
    assert_eq!(manager.status().state, SyncState::Revoked);
}

#[tokio::test(flavor = "multi_thread")]
async fn revoked_owner_keeps_files_and_records_cleanup() {
    let env = Env::with_role(&one_doc(), Some(Role::Owner)).await;
    env.fake.with(|l| l.access = Reply::json(200, r#"{"role":"owner","grants":[]}"#));
    let first = env.online().await;
    within(first.shutdown()).await;
    drop(first);
    env.fake.with(|l| l.access = Reply::not_found());
    within(env.client.refresh_link(&env.root())).await.expect("권한 확인");
    let second = env.manager();
    within(second.start()).await.expect("시작");
    assert_eq!(second.status().state, SyncState::Revoked);
    assert!(env.exists("a.md"), "owner는 지우지 않는다");
    assert!(env.store().read_access().unwrap().is_some_and(|r| r.revoke_cleaned && r.role == Some(Role::Owner)));
}

#[tokio::test(flavor = "multi_thread")]
async fn revoke_cleanup_waits_for_backup_and_resumes_next_start() {
    let env = Env::new(&one_doc()).await;
    let first = env.online().await;
    make_pending(&env, &first, "a.md", "회수 전 내 변경").await;
    within(first.shutdown()).await;
    drop(first);
    block_backup(&env);
    env.fake.with(|l| l.access = Reply::not_found());

    let second = env.manager();
    within(second.start()).await.expect("시작");
    eventually("revoked", || second.status().state == SyncState::Revoked).await;
    assert!(env.exists("a.md"), "백업하지 못하면 지우지 않는다");
    assert!(!env.store().read_access().unwrap().is_some_and(|r| r.revoke_cleaned));
    within(second.shutdown()).await;
    drop(second);

    unblock_backup(&env);
    let third = env.manager();
    within(third.start()).await.expect("다시 시작");
    eventually("다음 시작 때 이어서 정리", || !env.exists("a.md")).await;
    assert!(backup_files(&env.store()).iter().any(|(_, t)| t.contains("회수 전 내 변경")));
    assert!(env.store().read_access().unwrap().is_some_and(|r| r.revoke_cleaned));
}

// ---------- 경로 ----------

#[test]
fn server_paths_outside_docs_folder_are_refused() {
    for bad in ["docs/../x.md", "docs/a\\b.md", "docs/C:/x.md", "docs//etc/x.md", "docs/.hidden/x.md", "docs/a/../../x.md", "docs/"] {
        assert_eq!(to_docs_rel("docs/", bad), None, "{bad}");
    }
    assert_eq!(to_docs_rel("docs/", "docs/sub/.gitkeep").as_deref(), Some("sub/.gitkeep"));
    assert_eq!(to_docs_rel("docs/", "docs/결제/환불.md").as_deref(), Some("결제/환불.md"));
}

#[cfg(windows)]
#[test]
fn checked_path_refuses_junction_leading_out_of_docs() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&docs).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let made = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(docs.join("link")).arg(&outside).output();
    assert!(made.is_ok_and(|o| o.status.success()), "정션 만들기");
    assert!(checked_path(&docs, "link/x.md").is_none(), "정션을 따라 문서 폴더 밖으로 나가지 않는다");
    assert!(checked_path(&docs, "new/x.md").is_some());
    assert!(checked_path(&docs, "x.md").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_never_writes_outside_docs_folder() {
    let env = Env::new(&one_doc()).await;
    let _manager = env.online().await;
    env.fake.with(|l| {
        l.files.insert("docs/../escape.txt".into(), b"bad".to_vec());
        l.files.insert("docs/note.txt".into(), b"ok".to_vec());
        l.commit_tree();
    });
    eventually("정상 파일은 받음", || env.exists("note.txt")).await;
    assert!(!env.root().join("escape.txt").exists(), "문서 폴더 밖에 쓰지 않는다");
}

// ---------- 이동 ----------

#[tokio::test(flavor = "multi_thread")]
async fn move_onto_local_file_backs_it_up_first() {
    let env = Env::new(&one_doc()).await;
    let _manager = env.online().await;
    fs::create_dir_all(env.doc_path("sub")).unwrap();
    fs::write(env.doc_path("sub/x.md"), doc_bytes("SP-9", "x", "내 로컬 파일")).unwrap();
    env.fake.with(|l| {
        l.move_file("docs/a.md", "docs/sub/x.md");
        l.commit_tree();
    });
    eventually("이동", || env.read("sub/x.md").is_some_and(|b| text_of(&b).contains("id: SP-1"))).await;
    assert!(backup_files(&env.store()).iter().any(|(_, t)| t.contains("내 로컬 파일")), "덮어쓰기 전에 백업");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_recovers_interrupted_move_files() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let first = env.online().await;
    within(first.shutdown()).await;
    drop(first);
    fs::rename(env.doc_path("a.md"), env.doc_path(".spec-move-0-test")).unwrap();
    fs::write(env.doc_path(".spec-move-1-test"), doc_bytes("SP-2", "b", "옮기던 중의 다른 내용")).unwrap();
    env.store().write_settings(&SyncSettings { enabled: false }).unwrap();

    let second = env.manager();
    within(second.start()).await.expect("시작");
    assert!(env.read("a.md").is_some_and(|b| text_of(&b).contains("id: SP-1")), "비어 있는 원래 자리로 되돌림");
    assert!(!env.exists(".spec-move-0-test") && !env.exists(".spec-move-1-test"));
    assert!(env.read("b.md").is_some_and(|b| text_of(&b).contains("라마바")), "있는 파일은 덮지 않는다");
    assert!(backup_files(&env.store()).iter().any(|(_, t)| t.contains("옮기던 중의 다른 내용")));
}

// ---------- 응답 크기 ----------

#[test]
fn batches_stay_under_response_budget() {
    let paths: Vec<String> = (0..3).map(|i| format!("docs/{i}.md")).collect();
    let sizes = paths.iter().map(|p| (p.clone(), 5 * 1024 * 1024)).collect();
    assert_eq!(batches(&paths, &sizes).len(), 3, "base64로 늘어난 크기로 나눈다");
    let many: Vec<String> = (0..250).map(|i| format!("docs/{i}.md")).collect();
    let groups = batches(&many, &HashMap::new());
    assert_eq!(groups.iter().map(Vec::len).collect::<Vec<_>>(), vec![200, 50]);
}

#[tokio::test(flavor = "multi_thread")]
async fn too_large_batch_response_is_split_and_retried() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가")), ("b.md", doc_bytes("SP-2", "b", "나")), ("c.md", doc_bytes("SP-3", "c", "다"))]).await;
    let _manager = env.online().await;
    let (b, c) = (doc_bytes("SP-2", "b", "서버의 새 b"), doc_bytes("SP-3", "c", "서버의 새 c"));
    env.fake.with(|l| {
        l.batch_limit = Some(1);
        l.files.insert("docs/b.md".into(), b.clone());
        l.files.insert("docs/c.md".into(), c.clone());
        l.commit_tree();
    });
    eventually("나눠 받아 씀", || env.read("b.md") == Some(b.clone()) && env.read("c.md") == Some(c.clone())).await;
}

// ---------- 서버 프레임 ----------

#[tokio::test(flavor = "multi_thread")]
async fn second_too_large_stops_waiting_and_resending() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.reject = Some("TOO_LARGE"));
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "큰 변경 1");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("reset", || channel.has(FrameKind::Reset)).await;
    let reset = channel.of(FrameKind::Reset).remove(0);
    let session = json_of(&reset)["session"].as_str().unwrap().to_string();
    let (_, update) = edit(&reset.bin, EDITOR_CLIENT, "큰 변경 2");
    within(manager.push(&session, 2, update)).await.expect("push");
    eventually("읽기 전용", || channel.of(FrameKind::Access).iter().any(|f| json_of(f)["reason"] == json!("tooLarge"))).await;

    within(manager.record_changes("기록")).await.expect("두 번째 TOO_LARGE 뒤 변경은 기록이 기다리지 않는다");
    let sent = env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len());
    env.fake.with(|l| l.close_all(1012));
    eventually("다시 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 3).await;
    pause(400).await;
    assert_eq!(env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len()), sent, "같은 변경을 다시 보내지 않는다");
}

#[test]
fn delete_only_diff_known_to_server_is_not_sent() {
    let server = ydoc::encode_state(&{
        let doc = ydoc::new_doc(Some(1));
        let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
        let mut txn = doc.transact_mut();
        body.push_back(&mut txn, yrs::XmlElementPrelim::empty("paragraph"));
        drop(txn);
        doc
    });
    let (local, _) = delete_first(&server, EDITOR_CLIENT);
    let local_sv = yrs::StateVector::decode_v1(&sv_of(&local)).unwrap();
    let server_sv = yrs::StateVector::decode_v1(&sv_of(&server)).unwrap();
    let diff = diff_of(&local, &sv_of(&server));
    let server_knows = diff_of(&local, &sv_of(&local));
    assert!(!adds_to_server(&local_sv, &server_sv, &diff, &server_knows), "서버가 이미 아는 삭제");
    let server_lacks = diff_of(&server, &sv_of(&local));
    assert!(adds_to_server(&local_sv, &server_sv, &diff, &server_lacks), "서버가 모르는 삭제");
    let (more, _) = edit(&local, EDITOR_CLIENT, "새 문단");
    let more_sv = yrs::StateVector::decode_v1(&sv_of(&more)).unwrap();
    assert!(adds_to_server(&more_sv, &server_sv, &diff_of(&more, &sv_of(&server)), &server_knows), "새 블록");
}

#[tokio::test(flavor = "multi_thread")]
async fn rejoin_does_not_resend_known_deletes() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "지울 문단"))]).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    let (_, update) = delete_first(&opened.update, EDITOR_CLIENT);
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("서버 반영", || !env.fake.with(|l| l.doc_markdown("SP-1")).contains("지울 문단")).await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;
    let sent = env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len());
    env.fake.with(|l| l.close_all(1012));
    eventually("다시 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 2).await;
    pause(400).await;
    assert_eq!(env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len()), sent, "빈 변경을 보내지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_connection_is_dropped_and_reconnected() {
    let mut env = Env::new(&one_doc()).await;
    env.options.ping_interval = Duration::from_millis(200);
    let manager = env.online().await;
    env.fake.with(|l| l.silent = true);
    eventually("응답 없는 연결을 끊고 다시 연결", || env.fake.with(|l| l.live_requests) >= 2).await;
    drop(manager);
}

#[tokio::test(flavor = "multi_thread")]
async fn ended_old_connection_does_not_close_current_one() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    let current = lock(&manager.inner.core).out_conn;
    manager.inner.disconnected(current.wrapping_sub(1));
    assert!(lock(&manager.inner.core).out.is_some(), "다른 연결 번호면 통로를 그대로 둔다");
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "끊김 뒤 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("지금 연결로 보냄", || env.fake.with(|l| l.doc_markdown("SP-1").contains("끊김 뒤 변경"))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_merge_is_silent_unless_sync_was_turned_on() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| {
        l.live = Some(Reply::json(503, r#"{"code":"SERVER_UNREACHABLE","message":"점검"}"#));
        l.close_all(1012);
    });
    eventually("끊김", || manager.status().state != SyncState::On).await;
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "끊긴 동안 내 변경");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    env.fake.with(|l| {
        l.remote_edit("SP-1", "끊긴 동안 남의 변경");
        l.live = None;
    });
    eventually("다시 연결해 합침", || env.fake.with(|l| l.doc_markdown("SP-1").contains("끊긴 동안 내 변경"))).await;
    eventually("남의 변경 받음", || channel.has(FrameKind::Update)).await;
    pause(300).await;
    assert!(!env.has_notice(NoticeKind::Merged, None), "다시 켠 경우가 아니면 merged를 알리지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_forbidden_and_too_large_errors_are_rejections() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.reject = Some("INVALID_INPUT"));
    let (_, update) = edit(&opened.update, EDITOR_CLIENT, "다른 오류");
    within(manager.push(&opened.session, 1, update)).await.expect("push");
    eventually("서버가 오류를 보냄", || env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len()) >= 1).await;
    pause(400).await;
    assert!(!channel.has(FrameKind::Rejected), "거부가 아닌 오류로 편집기에 rejected를 보내지 않는다");
    assert!(!channel.has(FrameKind::Reset));
}

#[tokio::test(flavor = "multi_thread")]
async fn own_delete_closes_session_without_gone() {
    let env = Env::new(&[("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    within(manager.tree_op(TreeOp::Delete { path: "a.md".into() })).await.expect("삭제");
    assert!(!env.exists("a.md"));
    pause(300).await;
    assert!(!channel.has(FrameKind::Gone), "내가 지운 문서는 gone을 보내지 않는다");
    within(manager.close(&opened.session)).await.expect("닫기");
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_to_new_generation_clears_old_saved_sv() {
    let env = Env::new(&one_doc()).await;
    let manager = env.manager();
    let server_state = env.fake.with(|l| l.doc("SP-1").state.clone());
    let (old_state, _) = edit(&server_state, 7000, "옛 계보");
    {
        let mut core = lock(&manager.inner.core);
        let local = LocalDoc { generation: "old".into(), client_id: 7000, state: old_state.clone(), acked_sv: sv_of(&old_state), md_sv: Vec::new() };
        let mut entry = DocEntry::from_local(&local, &DocFlags { unconfirmed: false, mine: vec![7000] }, Some("a.md".into())).unwrap();
        entry.resetting = true;
        entry.reset_from = entry.sv_bytes();
        core.docs.insert("SP-1".into(), entry);
    }
    let joined = Frame::new(FrameKind::Joined, "SP-1")
        .with_json(&json!({ "gen": "new", "editable": true }))
        .with_bin(server_state.clone())
        .with_sv(sv_of(&server_state));
    manager.inner.on_frame(joined);
    let core = lock(&manager.inner.core);
    let entry = &core.docs["SP-1"];
    assert_eq!(entry.generation, "new");
    assert!(entry.acked_sv.is_empty(), "다른 계보의 saved sv를 남기지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn background_joins_leave_room_for_open_docs() {
    let env = Env::new(&[]).await;
    let manager = env.manager();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let empty = ydoc::encode_state(&ydoc::new_doc(None));
    {
        let mut core = lock(&manager.inner.core);
        core.out = Some(tx);
        for i in 0..60u64 {
            let (state, _) = edit(&empty, 7000 + i, "보내지 않은 변경");
            let local = LocalDoc { generation: "g".into(), client_id: 7000 + i, state, acked_sv: Vec::new(), md_sv: Vec::new() };
            let mut entry = DocEntry::from_local(&local, &DocFlags { unconfirmed: false, mine: vec![7000 + i] }, None).unwrap();
            if i < 5 {
                entry.sessions.push(format!("s{i}"));
                entry.join = Join::Joined { background: false };
            }
            core.docs.insert(format!("SP-{i}"), entry);
        }
        core.schedule_background();
    }
    let mut joins = 0;
    while let Ok(out) = rx.try_recv() {
        if let Out::Frame(frame) = out
            && frame.kind == FrameKind::Join
        {
            joins += 1;
        }
    }
    assert_eq!(joins, 45, "열린 문서 5개 + background 45개 = 방 상한 50");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_adds_sync_files_to_git_exclude() {
    let env = Env::new(&one_doc()).await;
    let exclude = env.root().join(".git").join("info").join("exclude");
    fs::write(&exclude, "").unwrap();
    env.store().write_settings(&SyncSettings { enabled: false }).unwrap();
    let manager = env.manager();
    within(manager.start()).await.expect("시작");
    assert!(fs::read_to_string(&exclude).unwrap().lines().any(|l| l.trim() == ".spec/sync/"));
}
