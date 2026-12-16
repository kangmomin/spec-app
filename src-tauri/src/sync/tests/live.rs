//! 연결·세션·pending·거부·재연결.

use std::time::Instant;

use serde_json::{Value, json};
use spec_core::ErrorCode;
use spec_core::collab::frame::{Frame, FrameKind};

use super::*;
use crate::sync::store::{LocalDoc, SyncSettings};
use crate::sync::{NoticeKind, SyncState};

fn one_doc() -> Vec<(&'static str, Vec<u8>)> {
    vec![("a.md", doc_bytes("SP-1", "a", "가나다"))]
}

fn two_docs() -> Vec<(&'static str, Vec<u8>)> {
    vec![("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]
}

fn json_of(frame: &Frame) -> Value {
    frame.json::<Value>().ok().flatten().unwrap_or(Value::Null)
}

/// 편집기 편집 1개를 만들어 보낸다. 돌려주는 값 = 편집 뒤 상태.
async fn push_edit(manager: &SyncManager, opened: &CollabOpened, state: &[u8], seq: u64, text: &str) -> Vec<u8> {
    let (next, update) = edit(state, EDITOR_CLIENT, text);
    within(manager.push(&opened.session, seq, update)).await.expect("collab_push");
    next
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_sync_off_makes_no_connection_until_turned_on() {
    let env = Env::new(&one_doc()).await;
    env.store().write_settings(&SyncSettings { enabled: false }).expect("sync.json 쓰기");
    let manager = env.manager();
    within(manager.start()).await.expect("sync 시작");
    pause(500).await;
    assert_eq!(env.fake.with(|l| l.live_requests), 0, "sync 꺼짐이면 연결하지 않는다");
    let status = manager.status();
    assert!(!status.enabled);
    assert_eq!(status.state, SyncState::Off);

    let status = within(manager.set_enabled(true)).await.expect("set_sync(true)");
    assert!(status.enabled);
    eventually("켜면 연결", || env.fake.with(|l| l.live_requests) >= 1).await;
    assert_eq!(env.store().read_settings().expect("설정"), SyncSettings { enabled: true });
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reenable_merges_offline_edits_and_notifies_merged() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    assert!(opened.editable);

    within(manager.set_enabled(false)).await.expect("set_sync(false)");
    eventually("꺼짐", || manager.status().state == SyncState::Off).await;
    push_edit(&manager, &opened, &opened.update, 1, "꺼진 동안 내 변경").await;
    env.fake.with(|l| l.remote_edit("SP-1", "꺼진 동안 남의 변경"));

    within(manager.set_enabled(true)).await.expect("set_sync(true)");
    eventually("서버에 내 변경이 합쳐짐", || env.fake.with(|l| l.doc_markdown("SP-1").contains("꺼진 동안 내 변경"))).await;
    eventually("merged 알림", || env.has_notice(NoticeKind::Merged, None)).await;
    eventually("편집기에 남의 변경이 감", || {
        channel.of(FrameKind::Update).iter().any(|f| markdown_of(&merged(&opened.update, &f.bin)).contains("꺼진 동안 남의 변경"))
    })
    .await;
    eventually(".md에 둘 다 남음", || {
        env.read("a.md").map(|b| text_of(&b)).is_some_and(|t| t.contains("꺼진 동안 내 변경") && t.contains("꺼진 동안 남의 변경"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reenable_with_60_pending_docs_stays_under_server_rate_limit() {
    let docs: Vec<(String, Vec<u8>)> =
        (0..60).map(|i| (format!("d{i:02}.md"), doc_bytes(&format!("SP-{}", i + 1), &format!("d{i:02}"), "본문"))).collect();
    let refs: Vec<(&str, Vec<u8>)> = docs.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    let mut env = Env::new(&refs).await;
    // Why: 시험 시간을 줄이려고 앱·서버 상한을 같은 비율로 키운다(앱이 서버보다 낮게).
    env.options.joins_per_sec = 20;
    env.options.messages_per_sec = 200;
    env.fake.with(|l| {
        l.join_limit = 25;
        l.message_limit = 250;
    });
    let manager = env.online().await;
    within(manager.set_enabled(false)).await.expect("set_sync(false)");
    eventually("꺼짐", || manager.status().state == SyncState::Off).await;

    let store = env.store();
    for i in 0..60 {
        let id = format!("SP-{}", i + 1);
        let (generation, server_state) = env.fake.with(|l| (l.doc(&id).generation.clone(), l.doc(&id).state.clone()));
        let (state, _) = edit(&server_state, 7000 + i, &format!("오프라인 {i}"));
        let doc = LocalDoc { generation, client_id: 7000 + i, acked_sv: sv_of(&server_state), md_sv: sv_of(&state), state };
        store.save_doc(&id, &doc).expect("pending 로컬 Y");
    }

    within(manager.set_enabled(true)).await.expect("set_sync(true)");
    eventually("60개 문서의 변경이 모두 서버에 감", || {
        env.fake.with(|l| (0..60).all(|i| l.doc_markdown(&format!("SP-{}", i + 1)).contains(&format!("오프라인 {i}"))))
    })
    .await;
    assert_eq!(env.fake.with(|l| l.rate_closed), 0, "다시 켤 때 서버 제한(4429)에 걸리지 않는다");
    let joins = env.fake.with(|l| l.received.iter().filter(|f| f.kind == FrameKind::Join).cloned().collect::<Vec<_>>());
    assert!(
        joins.iter().all(|f| json_of(f)["background"] == json!(true)),
        "pending 문서는 background join"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_unsaved_doc_keeps_local_y_and_restart_restores_pending_until_background_saved() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| l.auto_save = false);
    let first = env.online().await;
    let channel = Captured::default();
    let opened = open(&first, "a.md", &channel).await;
    push_edit(&first, &opened, &opened.update, 1, "저장 전 변경").await;
    eventually("서버가 받음(ack)", || channel.has(FrameKind::Ack)).await;
    within(first.close(&opened.session)).await.expect("collab_close");
    let kept = env.local_doc("SP-1").expect("saved 전에 닫은 문서는 로컬 Y를 남긴다");
    assert!(kept.is_pending());
    within(first.shutdown()).await;
    drop(first);

    let second = env.manager();
    within(second.start()).await.expect("다시 시작");
    eventually("재시작 뒤 pending 복원", || second.status().pending_paths == vec!["a.md".to_string()]).await;
    eventually("background join", || {
        env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").iter().skip(1).any(|f| json_of(f)["background"] == json!(true)))
    })
    .await;
    pause(300).await;
    assert_eq!(second.status().pending_paths, vec!["a.md".to_string()], "join 직후의 saved{{savedSv}}로는 풀리지 않는다");

    env.fake.with(|l| l.save_now("SP-1"));
    eventually("saved 뒤 pending 해제", || second.status().pending_paths.is_empty()).await;
    eventually("열지 않은 문서의 로컬 Y 삭제", || env.local_doc("SP-1").is_none()).await;
    eventually("saved 뒤 leave", || env.fake.with(|l| !l.received_of(FrameKind::Leave, "SP-1").is_empty())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_doc_with_only_remote_updates_is_not_pending() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.remote_edit("SP-1", "남의 변경"));
    eventually("남의 update 받음", || channel.has(FrameKind::Update)).await;
    pause(500).await;
    assert!(manager.status().pending_paths.is_empty(), "남의 update만 받은 문서는 pending 아님");
    within(manager.close(&opened.session)).await.expect("collab_close");
    eventually("pending 아니면 닫을 때 로컬 Y 삭제", || env.local_doc("SP-1").is_none()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_pending_follows_saved_sv_across_reconnect() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| l.auto_save = false);
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    push_edit(&manager, &opened, &opened.update, 1, "재연결 전 변경").await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;
    eventually("saved 없이 시간이 지나면 pending 표시", || manager.status().pending_paths == vec!["a.md".to_string()]).await;

    env.fake.with(|l| l.close_all(1012));
    eventually("재연결", || env.fake.with(|l| l.live_requests) >= 2 && manager.status().state == SyncState::On).await;
    eventually("다시 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 2).await;
    pause(400).await;
    // Why: 서버 메모리에는 변경이 있어도(joined sv) 저장 sv에는 없다.
    assert_eq!(manager.status().pending_paths, vec!["a.md".to_string()], "joined sv가 아니라 saved sv 기준");

    env.fake.with(|l| l.save_now("SP-1"));
    eventually("saved 뒤 pending 해제", || manager.status().pending_paths.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_push_with_stale_session_is_dropped() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    let state = push_edit(&manager, &opened, &opened.update, 1, "맞는 세션").await;
    eventually("맞는 세션의 변경은 서버로", || env.fake.with(|l| l.doc_markdown("SP-1").contains("맞는 세션"))).await;

    let (_, stray) = edit(&state, EDITOR_CLIENT, "틀린 세션");
    let _ = within(manager.push("stale-session", 2, stray)).await;
    pause(400).await;
    assert!(!env.fake.with(|l| l.doc_markdown("SP-1")).contains("틀린 세션"), "세션이 안 맞는 push는 버린다");
    assert_eq!(env.fake.with(|l| l.received_of(FrameKind::Update, "SP-1").len()), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_forbidden_update_backs_up_and_resets_editor() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.reject = Some("FORBIDDEN"));
    push_edit(&manager, &opened, &opened.update, 1, "거부될 변경").await;

    eventually("편집기 reset", || channel.has(FrameKind::Reset)).await;
    let reset = channel.of(FrameKind::Reset).remove(0);
    assert!(!markdown_of(&reset.bin).contains("거부될 변경"), "reset은 서버 상태로 다시 만든 Y");
    eventually("backedUp 알림", || env.has_notice(NoticeKind::BackedUp, None)).await;
    let backups = backup_files(&env.store());
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert!(backups[0].1.contains("거부될 변경"), "백업 = 그 순간 로컬 Y의 render_doc");
    assert!(backups[0].1.contains("id: SP-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_access_false_with_pending_backs_up_and_resets() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| l.auto_save = false);
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    push_edit(&manager, &opened, &opened.update, 1, "강등 전 변경").await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;

    env.fake.with(|l| {
        l.docs.get_mut("SP-1").unwrap().editable = false;
        l.send_all(&Frame::new(FrameKind::Access, "SP-1").with_json(&json!({ "editable": false })));
    });
    eventually("편집기에 access false", || channel.of(FrameKind::Access).iter().any(|f| json_of(f)["editable"] == json!(false))).await;
    eventually("편집기 reset", || channel.has(FrameKind::Reset)).await;
    eventually("백업", || backup_files(&env.store()).iter().any(|(_, text)| text.contains("강등 전 변경"))).await;
    assert!(env.has_notice(NoticeKind::BackedUp, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_too_large_backs_up_and_resets_only_once() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.reject = Some("TOO_LARGE"));
    push_edit(&manager, &opened, &opened.update, 1, "너무 큰 변경 1").await;
    eventually("첫 TOO_LARGE → reset", || channel.has(FrameKind::Reset)).await;
    eventually("첫 TOO_LARGE → 백업", || backup_files(&env.store()).len() == 1).await;

    let reset = channel.of(FrameKind::Reset).remove(0);
    let session = json_of(&reset)["session"].as_str().expect("reset에 새 세션").to_string();
    let (_, update) = edit(&reset.bin, EDITOR_CLIENT, "너무 큰 변경 2");
    within(manager.push(&session, 2, update)).await.expect("새 세션 push");
    eventually("두 번째부터는 tooLarge 읽기 전용", || {
        channel
            .of(FrameKind::Access)
            .iter()
            .any(|f| json_of(f)["editable"] == json!(false) && json_of(f)["reason"] == json!("tooLarge"))
    })
    .await;
    pause(300).await;
    assert_eq!(backup_files(&env.store()).len(), 1, "TOO_LARGE 백업은 1번만");
    assert_eq!(channel.of(FrameKind::Reset).len(), 1, "TOO_LARGE reset은 1번만");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_gen_mismatch_backs_up_pending_and_resets() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| l.auto_save = false);
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    push_edit(&manager, &opened, &opened.update, 1, "옛 계보의 변경").await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;

    let new_gen = env.fake.with(|l| {
        l.regen("SP-1");
        l.close_all(1012);
        l.doc("SP-1").generation.clone()
    });
    eventually("gen 불일치 → reset", || channel.has(FrameKind::Reset)).await;
    let reset = channel.of(FrameKind::Reset).remove(0);
    assert!(!markdown_of(&reset.bin).contains("옛 계보의 변경"), "로컬 Y를 버리고 서버 상태를 받는다");
    eventually("백업", || backup_files(&env.store()).iter().any(|(_, text)| text.contains("옛 계보의 변경"))).await;
    assert!(env.has_notice(NoticeKind::BackedUp, None));
    eventually("새 generation 저장", || env.local_doc("SP-1").is_some_and(|d| d.generation == new_gen)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_reconnects_after_server_restart_close() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| l.close_all(1012));
    eventually("다시 연결", || env.fake.with(|l| l.live_requests) >= 2 && manager.status().state == SyncState::On).await;
    eventually("다시 join", || env.fake.with(|l| l.received_of(FrameKind::Join, "SP-1").len()) >= 2).await;
    env.fake.with(|l| l.remote_edit("SP-1", "재연결 뒤 남의 변경"));
    eventually("재연결 뒤에도 편집기가 받음", || {
        channel.of(FrameKind::Update).iter().any(|f| markdown_of(&merged(&opened.update, &f.bin)).contains("재연결 뒤 남의 변경"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_offline_keeps_local_save_and_reports_offline() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    env.fake.with(|l| {
        l.live = Some(Reply::text(502, "bad gateway"));
        l.close_all(1012);
    });
    eventually("offline", || manager.status().state == SyncState::Offline).await;
    push_edit(&manager, &opened, &opened.update, 1, "끊긴 동안 변경").await;
    within(manager.flush(&opened.session)).await.expect("offline에서도 flush는 로컬 저장까지만 기다린다");
    assert!(env.local_doc("SP-1").is_some_and(|d| markdown_of(&d.state).contains("끊긴 동안 변경")), "로컬 저장 계속");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_close_4401_forgets_token_and_notifies() {
    let env = Env::new(&one_doc()).await;
    let manager = env.online().await;
    env.fake.with(|l| l.close_all(4401));
    eventually("토큰 삭제", || env.token().is_none()).await;
    eventually("account-changed", || env.account_notified.load(Ordering::SeqCst) >= 1).await;
    eventually("signedOut", || manager.status().state == SyncState::SignedOut).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_record_waits_for_pending_saved_then_posts() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| {
        l.auto_save = false;
        l.records = Reply::json(
            201,
            r#"{"commitId":"2222222222222222222222222222222222222222","fileCount":1,"skipped":[{"path":"docs/big.md","code":"TOO_LARGE"}]}"#,
        );
    });
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    push_edit(&manager, &opened, &opened.update, 1, "기록할 변경").await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;

    let live = env.fake.live.clone();
    tokio::spawn(async move {
        pause(300).await;
        lock(&live).save_now("SP-1");
    });
    let info = within(manager.record_changes("환불 규칙 정리")).await.expect("기록");
    assert_eq!(env.fake.with(|l| l.records_all_saved.clone()), vec![true], "pending 문서가 saved된 뒤에 POST");
    assert_eq!(env.fake.with(|l| l.record_bodies.clone()), vec![json!({ "reason": "환불 규칙 정리" })]);
    assert_eq!(info.commit_id, "2222222222222222222222222222222222222222");
    assert_eq!(info.skipped.len(), 1);
    assert_eq!(info.skipped[0].code, ErrorCode::TooLarge);
    assert!(info.skipped[0].path.ends_with("big.md"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_record_times_out_with_server_unreachable_when_not_saved() {
    let env = Env::new(&one_doc()).await;
    env.fake.with(|l| l.auto_save = false);
    let manager = env.online().await;
    let channel = Captured::default();
    let opened = open(&manager, "a.md", &channel).await;
    push_edit(&manager, &opened, &opened.update, 1, "저장 안 될 변경").await;
    eventually("ack", || channel.has(FrameKind::Ack)).await;

    let started = Instant::now();
    let result = within(manager.record_changes("사유")).await;
    assert_eq!(result.map(|_| ()).map_err(|e| e.code), Err(ErrorCode::ServerUnreachable));
    assert!(started.elapsed() >= env.options.record_wait, "기다림 상한까지는 기다린다");
    assert!(env.fake.with(|l| l.record_bodies.is_empty()), "saved 전에는 POST하지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_start_rewrites_md_when_local_y_differs_from_md_sv() {
    let env = Env::new(&one_doc()).await;
    let first = env.online().await;
    within(first.shutdown()).await;
    drop(first);

    let (generation, server_state) = env.fake.with(|l| (l.doc("SP-1").generation.clone(), l.doc("SP-1").state.clone()));
    let (state, _) = edit(&server_state, 500, "디스크에 없던 변경");
    let store = env.store();
    store.save_base("SP-1", &env.read("a.md").unwrap()).expect("base");
    let doc = LocalDoc { generation, client_id: 500, acked_sv: sv_of(&state), md_sv: sv_of(&server_state), state };
    store.save_doc("SP-1", &doc).expect("로컬 Y");
    store.write_settings(&SyncSettings { enabled: false }).expect("sync 끔");

    let second = env.manager();
    within(second.start()).await.expect("다시 시작");
    eventually("시작 때 .md 다시 만듦", || env.read("a.md").is_some_and(|b| text_of(&b).contains("디스크에 없던 변경"))).await;
    let text = text_of(&env.read("a.md").unwrap());
    assert!(text.starts_with("---\nid: SP-1\n"), "front matter는 base를 따른다: {text}");
}
