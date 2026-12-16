//! 실시간 공동 편집 WebSocket 통합 테스트(실제 TCP 서버 + WebSocket 클라이언트).

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use serde_json::Value;
use spec_app_server::Config;
use spec_core::collab::frame::{Frame, FrameKind};
use yrs::{ReadTxn, Text, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim};

fn has_text(needle: &'static str) -> impl Fn(&str) -> bool {
    move |m: &str| m.contains(needle)
}

/// owner("주인")와 project editor("벌")가 같은 서버에 붙고 환불 문서에 들어간 상태.
async fn two_editors(adjust: impl FnOnce(&mut Config)) -> (LiveProj, Server, Peer, Peer) {
    let p = live_setup(adjust).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut b = connect(&server, &p.id, &bee).await;
    a.join(REFUND_ID).await;
    b.join(REFUND_ID).await;
    (p, server, a, b)
}

// --- 전파·합치기·presence (AC-06, AC-09) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_update_reaches_other_client_within_two_seconds() {
    let (_p, _s, mut a, mut b) = two_editors(|_| {}).await;
    assert!(
        a.markdown(REFUND_ID).contains("환불 규칙"),
        "joined가 HEAD 본문을 줌"
    );

    a.edit(REFUND_ID, "A가 쓴 문단").await;

    assert!(
        b.wait_doc(REFUND_ID, Duration::from_secs(2), has_text("A가 쓴 문단"))
            .await,
        "B가 2초 안에 받아야 함: {}",
        b.markdown(REFUND_ID)
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_concurrent_edits_both_survive() {
    let (_p, _s, mut a, mut b) = two_editors(|_| {}).await;

    // Why: 서로의 update를 받기 전에 둘 다 보내야 동시 입력이다.
    a.edit(REFUND_ID, "동시 A").await;
    b.edit(REFUND_ID, "동시 B").await;

    let both = |m: &str| m.contains("동시 A") && m.contains("동시 B");
    assert!(
        a.wait_doc(REFUND_ID, WAIT, both).await,
        "{}",
        a.markdown(REFUND_ID)
    );
    assert!(
        b.wait_doc(REFUND_ID, WAIT, both).await,
        "{}",
        b.markdown(REFUND_ID)
    );
    assert_eq!(a.markdown(REFUND_ID), b.markdown(REFUND_ID));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_presence_lists_other_names_without_email() {
    let (_p, _s, mut a, mut b) = two_editors(|_| {}).await;

    let names = |f: &Frame| -> Vec<String> {
        json_of(f)["users"]
            .as_array()
            .map(|u| {
                u.iter()
                    .filter_map(|x| x["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let pa = a
        .wait_for(0, WAIT, |f| {
            is_kind(f, FrameKind::Presence, REFUND_ID) && names(f).contains(&"벌".to_string())
        })
        .await
        .expect("A가 B의 presence를 받음");
    let pb = b
        .wait_for(0, WAIT, |f| {
            is_kind(f, FrameKind::Presence, REFUND_ID) && names(f).contains(&"주인".to_string())
        })
        .await
        .expect("B가 A의 presence를 받음");
    for f in [&pa, &pb] {
        let text = String::from_utf8_lossy(&f.json).into_owned();
        assert!(!text.contains('@'), "presence에 이메일 없음: {text}");
        for u in json_of(f)["users"].as_array().unwrap() {
            assert!(u["id"].is_string(), "{u}");
        }
    }
}

// --- 인증·출처 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_non_member_upgrade_gets_404_json() {
    let p = live_setup(|_| {}).await;
    let stranger = login_as(&p.app, "stranger", "남").await;
    let server = p.serve().await;
    // Why: 끝점이 없어서 나는 404와 구분하려고 멤버는 붙는지 먼저 본다.
    assert!(
        try_connect(&server, &p.id, Auth::Bearer(&p.owner))
            .await
            .is_ok(),
        "멤버는 업그레이드"
    );

    let err = try_connect(&server, &p.id, Auth::Bearer(&stranger))
        .await
        .err()
        .expect("업그레이드되면 안 됨");

    assert_eq!(err.0, 404, "{}", err.1);
    let body: Value = serde_json::from_str(&err.1).expect("404 본문은 JSON");
    assert_eq!(body["code"], "NOT_FOUND", "{body}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_cookie_session_requires_public_origin() {
    let p = live_setup(|_| {}).await;
    let sid = web_login(&p.app, "sub-owner", "owner@example.com").await;
    let server = p.serve().await;

    for origin in [Some("https://evil.example.test"), None] {
        let err = try_connect(&server, &p.id, Auth::Cookie { sid: &sid, origin })
            .await
            .err()
            .unwrap_or_else(|| panic!("Origin {origin:?}: 업그레이드되면 안 됨"));
        assert_eq!(err.0, 403, "Origin {origin:?}: {}", err.1);
    }
    let ok = try_connect(
        &server,
        &p.id,
        Auth::Cookie {
            sid: &sid,
            origin: Some(PUBLIC_URL),
        },
    )
    .await;
    assert!(ok.is_ok(), "PUBLIC_URL Origin은 업그레이드: {:?}", ok.err());
}

// --- 크기·속도 상한 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_three_mib_update_passes() {
    let (_p, _s, mut a, mut b) = two_editors(|_| {}).await;
    let big = "x".repeat(3 * 1024 * 1024);

    let from = a.mark();
    let seq = a.edit(REFUND_ID, &big).await;

    assert!(a.wait_ack(from, REFUND_ID, seq).await, "3 MiB update ack");
    assert!(
        b.wait_doc(REFUND_ID, Duration::from_secs(10), |m| m.len()
            > 3 * 1024 * 1024)
            .await,
        "B가 3 MiB 변경을 받음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_update_over_state_limit_is_rejected_and_states_match() {
    let (p, server, mut a, mut b) = two_editors(|c| c.doc_max_bytes = 64 * 1024).await;
    let big = "y".repeat(150 * 1024);

    let from = a.mark();
    let seq = a.edit(REFUND_ID, &big).await;

    let err = a
        .wait_for(from, WAIT, |f| f.kind == FrameKind::Error)
        .await
        .expect("error 프레임");
    let j = json_of(&err);
    assert_eq!(j["code"], "TOO_LARGE", "{j}");
    assert_eq!(j["seq"], seq, "{j}");
    b.drain(Duration::from_millis(1500)).await;
    assert!(!b.markdown(REFUND_ID).contains("yyyy"), "적용하지 않음");

    let mut fresh = connect(&server, &p.id, &p.owner).await;
    fresh.join(REFUND_ID).await;
    assert_eq!(
        fresh.markdown(REFUND_ID),
        b.markdown(REFUND_ID),
        "서버 상태 = B 상태"
    );
    assert!(!fresh.markdown(REFUND_ID).contains("yyyy"));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_rate_limit_closes_4429_and_reconnect_converges() {
    let (p, server, mut a, mut b) = two_editors(|_| {}).await;

    for i in 0..200 {
        a.edit(REFUND_ID, &format!("빠른 입력 {i}")).await;
    }
    let closed = a.wait_close(WAIT).await;
    assert_eq!(closed, Some(Some(4429)), "초당 메시지 상한을 넘으면 4429");

    let local = a.docs.remove(REFUND_ID).expect("로컬 문서");
    let mut again = connect(&server, &p.id, &p.owner).await;
    again.docs.insert(REFUND_ID.to_string(), local);
    let joined = again.join(REFUND_ID).await;
    let missing = diff_since(again.doc(REFUND_ID), &joined.sv);
    again.push(REFUND_ID, missing).await;

    let want = again.markdown(REFUND_ID);
    assert!(want.contains("빠른 입력 199"));
    assert!(
        b.wait_doc(REFUND_ID, Duration::from_secs(10), |m| m == want)
            .await,
        "재연결 뒤 B가 같은 상태로 수렴: {}",
        b.markdown(REFUND_ID).len()
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_live_disabled_returns_503_for_live_records_tree_ops() {
    let p = live_setup(|c| c.live_enabled = false).await;

    let live = get_as(&p.app, &p.uri("live"), &p.owner).await;
    assert_api_error(&live, StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE");
    let records = p.records(&p.owner, "사유").await;
    assert_api_error(&records, StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE");
    let op = p.tree_op(&p.owner, &op_create_doc("결제", "새 문서")).await;
    assert_api_error(&op, StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE");
}

// --- 권한 (AC-15, AC-17, EC-09) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_viewer_update_gets_forbidden_with_seq() {
    let p = live_setup(|_| {}).await;
    let viewer = p.member("vic", "보기", &[("project", "", "viewer")]).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut v = connect(&server, &p.id, &viewer).await;
    a.join(REFUND_ID).await;
    let joined = v.join(REFUND_ID).await;
    assert_eq!(json_of(&joined)["editable"], false);

    let from = v.mark();
    let seq = v.edit(REFUND_ID, "보기 전용의 입력").await;

    let err = v
        .wait_for(from, WAIT, |f| f.kind == FrameKind::Error)
        .await
        .expect("error 프레임");
    let j = json_of(&err);
    assert_eq!(j["code"], "FORBIDDEN", "{j}");
    assert_eq!(j["seq"], seq, "{j}");
    a.drain(Duration::from_secs(1)).await;
    assert!(!a.markdown(REFUND_ID).contains("보기 전용의 입력"));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_viewer_tree_ops_and_records_get_403() {
    let p = live_setup(|_| {}).await;
    let viewer = p.member("vic", "보기", &[("project", "", "viewer")]).await;
    let head = p.head();

    let op = p.tree_op(&viewer, &op_create_doc("결제", "새 문서")).await;
    assert_api_error(&op, StatusCode::FORBIDDEN, "FORBIDDEN");
    let rec = p.records(&viewer, "사유").await;
    assert_api_error(&rec, StatusCode::FORBIDDEN, "FORBIDDEN");
    assert_eq!(p.head(), head);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_removed_member_is_closed_4404_and_next_request_404() {
    let p = live_setup(|_| {}).await;
    let pat = p.member("pat", "팻", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &pat).await;
    m.join(REFUND_ID).await;

    let tuple = p.tuple_id("pat", "project", "").await;
    let removed = p.remove_tuple(tuple).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text());

    assert_eq!(m.wait_close(WAIT).await, Some(Some(4404)));
    assert_api_error(&p.access(&pat).await, StatusCode::NOT_FOUND, "NOT_FOUND");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_downgrade_to_viewer_sends_access_false() {
    let p = live_setup(|_| {}).await;
    let pat = p.member("pat", "팻", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &pat).await;
    assert_eq!(json_of(&m.join(REFUND_ID).await)["editable"], true);
    let from = m.mark();

    let changed = p.set_role("pat@example.com", "viewer", "project", "").await;
    assert!(changed.status.is_success(), "{}", changed.text());

    let access = m
        .wait_for(from, WAIT, |f| is_kind(f, FrameKind::Access, REFUND_ID))
        .await
        .expect("access 프레임");
    assert_eq!(json_of(&access)["editable"], false);
}

/// 폴더 `결제` editor + 폴더 `수업` viewer인 멤버("팻")가 환불 문서에 들어간 상태.
async fn folder_member() -> (LiveProj, Server, Peer) {
    let p = live_setup(|_| {}).await;
    let pat = p
        .member(
            "pat",
            "팻",
            &[("folder", "결제", "editor"), ("folder", "수업", "viewer")],
        )
        .await;
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &pat).await;
    assert_eq!(json_of(&m.join(REFUND_ID).await)["editable"], true);
    (p, server, m)
}

fn is_gone(reason: &'static str) -> impl Fn(&Frame) -> bool {
    move |f: &Frame| is_kind(f, FrameKind::Gone, REFUND_ID) && json_of(f)["reason"] == reason
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_folder_grant_removed_sends_gone_hidden() {
    let (p, _s, mut m) = folder_member().await;
    let from = m.mark();

    let tuple = p.tuple_id("pat", "folder", "결제").await;
    let removed = p.remove_tuple(tuple).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text());

    assert!(
        m.wait_for(from, WAIT, is_gone("hidden")).await.is_some(),
        "gone hidden"
    );
    assert!(m.closed.is_none(), "다른 권한이 남아 있으면 연결은 유지");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_doc_moved_out_of_reach_sends_gone_hidden() {
    let (p, _s, mut m) = folder_member().await;
    let from = m.mark();

    let moved = p
        .tree_op(&p.owner, &op_move("결제/환불.md", "비공개"))
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());

    assert!(
        m.wait_for(from, WAIT, is_gone("hidden")).await.is_some(),
        "gone hidden"
    );
}

// --- 상태 출처·복구 (EC-18) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_restart_restores_state_and_reconnect_recovers_offline_edit() {
    let p = live_setup(|_| {}).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let s1 = p.serve().await;
    let mut a = connect(&s1, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "재시작 전").await;
    let local = a.docs.remove(REFUND_ID).unwrap();
    a.close().await;
    drop(s1);

    let p2 = p.restart(|_| {});
    let s2 = p2.serve().await;
    append_paragraph(&local, "끊긴 사이");
    let mut b = connect(&s2, &p2.id, &bee).await;
    b.join(REFUND_ID).await;
    assert!(
        b.markdown(REFUND_ID).contains("재시작 전"),
        "doc_states에서 복원"
    );

    let mut a2 = connect(&s2, &p2.id, &p2.owner).await;
    a2.docs.insert(REFUND_ID.to_string(), local);
    let joined = a2.join(REFUND_ID).await;
    let missing = diff_since(a2.doc(REFUND_ID), &joined.sv);
    assert!(missing.len() > 2, "끊긴 사이 변경이 서버에 없음");
    a2.push(REFUND_ID, missing).await;

    assert!(
        b.wait_doc(REFUND_ID, WAIT, has_text("끊긴 사이")).await,
        "끊긴 사이 변경 복구: {}",
        b.markdown(REFUND_ID)
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_recreating_deleted_doc_state_changes_gen() {
    let p = live_setup(|_| {}).await;
    let gen_after_join = |p: &LiveProj| {
        let p = p.restart(|_| {});
        async move {
            let s = p.serve().await;
            let mut a = connect(&s, &p.id, &p.owner).await;
            let generation = json_of(&a.join(REFUND_ID).await)["gen"].clone();
            a.close().await;
            generation
        }
    };

    let first = gen_after_join(&p).await;
    let again = gen_after_join(&p).await;
    assert!(!first.is_null());
    assert_eq!(first, again, "행이 있으면 gen 유지");

    sqlx::query("DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2")
        .bind(&p.id)
        .bind(REFUND_ID)
        .execute(&p.app.pool)
        .await
        .expect("doc_states 삭제");
    let fresh = gen_after_join(&p).await;
    assert!(!fresh.is_null());
    assert_ne!(fresh, first, "다시 만들면 새 gen");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_concurrent_room_creation_keeps_one_source() {
    let p = live_setup(|_| {}).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let other = p.restart(|_| {});
    let s1 = p.serve().await;
    let s2 = other.serve().await;
    let mut a = connect(&s1, &p.id, &p.owner).await;
    let mut b = connect(&s2, &p.id, &bee).await;

    let (ja, jb) = tokio::join!(a.join(REFUND_ID), b.join(REFUND_ID));

    assert_eq!(
        json_of(&ja)["gen"],
        json_of(&jb)["gen"],
        "두 서버가 같은 gen"
    );
    assert_eq!(p.doc_state_rows(REFUND_ID).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_unloading_big_clean_room_deletes_state_row() {
    const DOC_MAX: usize = 4096;
    let p = live_setup(|c| {
        c.doc_max_bytes = DOC_MAX as u64;
        c.live_room_idle_secs = 1;
    })
    .await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;

    // Why: 지운 글자의 흔적으로 상태만 커지고 본문은 작은 문서를 만든다(기록은 되고 상태는 DOC_MAX보다 큼).
    let update = {
        let doc = a.doc(REFUND_ID);
        let before = doc.transact().state_vector();
        let body = doc.get_or_insert_xml_fragment(spec_core::collab::ydoc::BODY);
        let text = {
            let mut txn = doc.transact_mut();
            let at = body.len(&txn);
            let para = body.insert(&mut txn, at, XmlElementPrelim::empty("paragraph"));
            para.push_back(&mut txn, XmlTextPrelim::new("남김"))
        };
        let mut n = 0;
        while state_len(doc) < DOC_MAX + 1400 {
            text.insert(&mut doc.transact_mut(), 0, "z");
            n += 1;
        }
        text.remove_range(&mut doc.transact_mut(), 0, n);
        let len = state_len(doc);
        assert!(
            len > DOC_MAX + 256 && len < 2 * DOC_MAX - 1024,
            "전제: 상태 {len}"
        );
        doc.transact().encode_state_as_update_v1(&before)
    };
    let from = a.mark();
    a.push(REFUND_ID, update).await;
    assert!(a.wait_saved(from, REFUND_ID, WAIT).await.is_some(), "saved");
    let rec = p.records(&p.owner, "정리 전 기록").await;
    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    assert_eq!(p.doc_state_rows(REFUND_ID).await, 1);

    a.close().await;
    let p = &p;
    assert!(
        eventually(Duration::from_secs(8), || async move {
            p.doc_state_rows(REFUND_ID).await == 0
        })
        .await,
        "연결 없는 큰 방을 내릴 때 행을 지움"
    );
}

async fn connect_web(server: &Server, project: &str, sid: &str) -> Peer {
    match try_connect(
        server,
        project,
        Auth::Cookie {
            sid,
            origin: Some(PUBLIC_URL),
        },
    )
    .await
    {
        Ok(p) => p,
        Err((status, body)) => panic!("웹 방식 업그레이드 실패: {status} {body}"),
    }
}

fn set_status(doc: &yrs::Doc, status: &str) -> Vec<u8> {
    use spec_core::collab::ydoc;
    use yrs::Map;
    let before = doc.transact().state_vector();
    let map = doc.get_or_insert_map(ydoc::META);
    map.insert(
        &mut doc.transact_mut(),
        ydoc::META_STATUS,
        yrs::Any::String(status.into()),
    );
    doc.transact().encode_state_as_update_v1(&before)
}

fn status_of(peer: &Peer, doc_id: &str) -> Option<String> {
    use spec_core::collab::ydoc;
    use yrs::Map;
    let doc = peer.docs.get(doc_id)?;
    let map = doc.get_or_insert_map(ydoc::META);
    match map.get(&doc.transact(), ydoc::META_STATUS) {
        Some(yrs::Out::Any(yrs::Any::String(s))) => Some(s.to_string()),
        _ => None,
    }
}

async fn wait_status(peer: &mut Peer, doc_id: &str, want: &str) -> bool {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if status_of(peer, doc_id).as_deref() == Some(want) {
            return true;
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        let from = peer.mark();
        if peer
            .wait_for(from, left, |f| is_kind(f, FrameKind::Update, doc_id))
            .await
            .is_none()
        {
            return status_of(peer, doc_id).as_deref() == Some(want);
        }
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_web_cookie_peers_and_app_peer_see_each_others_edits() {
    let p = live_setup(|_| {}).await;
    p.member("bee", "벌", &[("folder", "결제", "editor")]).await;
    let owner_sid = web_login(&p.app, "sub-owner", "owner@example.com").await;
    let bee_sid = web_login(&p.app, "sub-bee", "bee@example.com").await;
    let server = p.serve().await;
    let mut web_a = connect_web(&server, &p.id, &owner_sid).await;
    let mut web_b = connect_web(&server, &p.id, &bee_sid).await;
    let mut app = connect(&server, &p.id, &p.owner).await;
    assert_eq!(json_of(&web_a.join(REFUND_ID).await)["editable"], true);
    assert_eq!(json_of(&web_b.join(REFUND_ID).await)["editable"], true);
    app.join(REFUND_ID).await;

    web_b.edit(REFUND_ID, "웹 B 본문").await;
    for peer in [&mut web_a, &mut app] {
        assert!(
            peer.wait_doc(REFUND_ID, WAIT, has_text("웹 B 본문")).await,
            "{}",
            peer.markdown(REFUND_ID)
        );
    }

    web_a.edit(REFUND_ID, "웹 A 본문").await;
    for peer in [&mut web_b, &mut app] {
        assert!(
            peer.wait_doc(REFUND_ID, WAIT, has_text("웹 A 본문")).await,
            "{}",
            peer.markdown(REFUND_ID)
        );
    }

    let update = set_status(web_b.doc(REFUND_ID), "review");
    let from = web_b.mark();
    let seq = web_b.push(REFUND_ID, update).await;
    assert!(
        web_b.wait_ack(from, REFUND_ID, seq).await,
        "속성 update ack"
    );
    assert!(
        wait_status(&mut web_a, REFUND_ID, "review").await,
        "웹 A가 속성 받음"
    );
    assert!(
        wait_status(&mut app, REFUND_ID, "review").await,
        "앱이 속성 받음"
    );
}

async fn mcp_tool(p: &LiveProj, secret: &str, name: &str, args: Value) -> Value {
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let resp = send(
        &p.app.router,
        req(axum::http::Method::POST, &format!("/mcp/{}", p.id))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {secret}"))
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let result = &resp.json()["result"];
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ac22_key_update_reaches_app_and_web_peers_and_auto_record_uses_key_name() {
    let p = live_setup(|c| {
        c.auto_record_idle_secs = 1;
        c.auto_record_scan_secs = 1;
    })
    .await;
    let created = post_as(
        &p.app,
        &p.uri("keys"),
        &p.owner,
        &serde_json::json!({ "name": "검토 봇", "scope": "full", "expires": "never" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let secret = created.json()["secret"].as_str().unwrap().to_string();
    let owner_sid = web_login(&p.app, "sub-owner", "owner@example.com").await;
    let server = p.serve().await;
    let mut app = connect(&server, &p.id, &p.owner).await;
    let mut web = connect_web(&server, &p.id, &owner_sid).await;
    app.join(REFUND_ID).await;
    web.join(REFUND_ID).await;
    let old = p.head();
    let _auto = spec_app_server::autorecord::spawn(p.app.state.clone());

    let doc = mcp_tool(
        &p,
        &secret,
        "read_doc",
        serde_json::json!({ "path": "결제/환불.md" }),
    )
    .await;
    let mut meta = doc["meta"].clone();
    meta["status"] = Value::from("review");
    let args = serde_json::json!({
        "path": "결제/환불.md", "baseHash": doc["hash"],
        "body": "환불 규칙\n\nAI가 더한 문단\n", "meta": meta
    });
    let done = mcp_tool(&p, &secret, "update_doc", args).await;
    assert_eq!(done["written"], true, "{done}");

    for peer in [&mut app, &mut web] {
        assert!(
            peer.wait_doc(REFUND_ID, WAIT, has_text("AI가 더한 문단"))
                .await,
            "{}",
            peer.markdown(REFUND_ID)
        );
        assert_eq!(peer.markdown(REFUND_ID).matches("환불 규칙").count(), 1);
        assert!(wait_status(peer, REFUND_ID, "review").await, "속성 반영");
    }

    let pr = &p;
    assert!(
        eventually(Duration::from_secs(10), || async move { pr.head() != old }).await,
        "유휴 뒤 자동 기록"
    );
    let c = p.commit(p.head());
    assert_eq!(c.author_name, "검토 봇 (AI)", "작성자 = key 사용자");
    assert!(
        c.author_email.ends_with("@keys.invalid"),
        "{}",
        c.author_email
    );
    let text = p.text_at(p.head(), "docs/결제/환불.md").unwrap();
    assert!(
        text.contains("AI가 더한 문단") && text.contains("status: review"),
        "{text}"
    );
}
