//! 품질 리뷰 지적 회귀 테스트: 저장 순서, 메모리 예산, 연결 정리·상한, 큰 프레임의 seq, 지워진 문서의 방, 시작 복구.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use git2::Oid;
use spec_app_server::LiveLimits;
use spec_app_server::worktree::FaultPoint;
use spec_core::collab::frame::{Frame, FrameKind};
use tokio_tungstenite::tungstenite::Message;
use yrs::updates::decoder::Decode;
use yrs::{ReadTxn, StateVector, Transact};

fn has_text(needle: &'static str) -> impl Fn(&str) -> bool {
    move |m: &str| m.contains(needle)
}

async fn state_row(p: &LiveProj, doc_id: &str) -> (Vec<u8>, i64, String) {
    sqlx::query_as(
        "SELECT state, edit_seq, gen::text FROM doc_states WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(doc_id)
    .fetch_one(&p.app.pool)
    .await
    .expect("doc_states 행")
}

/// `main`을 밖에서 옮겨 파일 1개를 HEAD에서 뺀다(트리 조작을 거치지 않은 변경).
fn drop_from_main(p: &LiveProj, path: &str) -> Oid {
    let repo = p.bare();
    let head = repo.find_commit(p.head()).expect("head commit");
    let mut b = git2::build::TreeUpdateBuilder::new();
    b.remove(path);
    let tree_id = b
        .create_updated(&repo, &head.tree().expect("tree"))
        .expect("새 tree");
    let tree = repo.find_tree(tree_id).expect("tree");
    let sig = git2::Signature::now("테스트", "t@example.com").expect("서명");
    repo.commit(
        Some("refs/heads/main"),
        &sig,
        &sig,
        "밖에서 지움",
        &tree,
        &[&head],
    )
    .expect("commit")
}

/// join을 보내고 그 문서의 첫 응답(joined·gone·error) 종류를 돌려준다.
async fn join_reply(peer: &mut Peer, doc_id: &str) -> Option<FrameKind> {
    let from = peer.mark();
    let frame = Frame::new(FrameKind::Join, doc_id).with_sv(sv_of(&new_doc()));
    peer.send(frame).await;
    peer.wait_for(from, WAIT, |f| {
        f.doc_id == doc_id
            && matches!(
                f.kind,
                FrameKind::Joined | FrameKind::Gone | FrameKind::Error
            )
    })
    .await
    .map(|f| f.kind)
}

fn gone_with(doc_id: &'static str, reason: &'static str) -> impl Fn(&Frame) -> bool {
    move |f: &Frame| is_kind(f, FrameKind::Gone, doc_id) && json_of(f)["reason"] == reason
}

// --- 저장 순서 (H1, M1) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn save_never_overwrites_newer_db_state_and_closes_room_1012() {
    let p = live_setup(|_| {}).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "먼저 저장").await;
    // Why: 다른 저장이 더 새 상태를 먼저 쓴 것처럼 만든다.
    sqlx::query(
        "UPDATE doc_states SET edit_seq = edit_seq + 100 WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(REFUND_ID)
    .execute(&p.app.pool)
    .await
    .expect("edit_seq 올림");
    let (before, seq_before, _) = state_row(&p, REFUND_ID).await;

    a.edit(REFUND_ID, "옛 저장").await;

    assert_eq!(
        a.wait_close(WAIT).await,
        Some(Some(1012)),
        "덮지 못한 방은 닫고 다시 붙게 함"
    );
    let (after, seq_after, _) = state_row(&p, REFUND_ID).await;
    assert_eq!(seq_after, seq_before, "더 새 edit_seq 유지");
    assert_eq!(after, before, "옛 스냅숏이 더 새 상태를 덮지 않음");

    let mut again = connect(&server, &p.id, &p.owner).await;
    again.join(REFUND_ID).await;
    assert!(again.markdown(REFUND_ID).contains("먼저 저장"));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn missing_state_row_closes_room_1012_and_rejoin_gets_new_gen() {
    let p = live_setup(|_| {}).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let first = json_of(&a.join(REFUND_ID).await)["gen"].clone();
    a.edit_saved(REFUND_ID, "행 지우기 전").await;
    sqlx::query("DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2")
        .bind(&p.id)
        .bind(REFUND_ID)
        .execute(&p.app.pool)
        .await
        .expect("행 삭제");

    a.edit(REFUND_ID, "갈 곳 없는 저장").await;

    assert_eq!(a.wait_close(WAIT).await, Some(Some(1012)));
    assert_eq!(p.doc_state_rows(REFUND_ID).await, 0, "행을 되살리지 않음");
    let mut again = connect(&server, &p.id, &p.owner).await;
    let fresh = json_of(&again.join(REFUND_ID).await)["gen"].clone();
    assert_ne!(fresh, first, "다시 만든 상태는 새 gen");
}

/// sv `b`가 `a`보다 뒤처진 client clock이 없는지.
fn not_behind(a: &StateVector, b: &StateVector) -> bool {
    a.iter().all(|(client, clock)| b.get(client) >= *clock)
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn saved_sv_never_goes_backward_while_recording() {
    let p = live_setup(|_| {}).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    let from = a.mark();

    let typing = async {
        for i in 0..30 {
            a.edit(REFUND_ID, &format!("입력 {i}")).await;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        a.drain(Duration::from_millis(2500)).await;
    };
    let recording = async {
        for i in 0..5 {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let rec = p.records(&p.owner, &format!("기록 {i}")).await;
            assert!(
                rec.status == StatusCode::CREATED || rec.status == StatusCode::CONFLICT,
                "{}",
                rec.text()
            );
        }
    };
    tokio::join!(typing, recording);

    let saved: Vec<StateVector> = a.frames[from..]
        .iter()
        .filter(|f| is_kind(f, FrameKind::Saved, REFUND_ID))
        .map(|f| StateVector::decode_v1(&f.sv).expect("sv"))
        .collect();
    assert!(saved.len() >= 2, "saved {}개", saved.len());
    for pair in saved.windows(2) {
        assert!(
            not_behind(&pair[0], &pair[1]),
            "saved sv가 거꾸로 감: {:?} → {:?}",
            pair[0],
            pair[1]
        );
    }
    let last = saved.last().unwrap();
    let local = a.doc(REFUND_ID).transact().state_vector();
    assert!(not_behind(&local, last), "마지막 saved = 모든 편집");
}

// --- 메모리 예산 (H2) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn hub_byte_budget_rejects_update_with_too_large_seq() {
    let base = live_setup(|_| {}).await;
    let bee = base.member("bee", "벌", &[("project", "", "editor")]).await;
    let p = base.restart_with_limits(
        LiveLimits {
            max_rooms: 500,
            max_bytes: 32 * 1024,
        },
        |_| {},
    );
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut b = connect(&server, &p.id, &bee).await;
    a.join(REFUND_ID).await;
    b.join(REFUND_ID).await;

    let from = a.mark();
    let seq = a.edit(REFUND_ID, &"m".repeat(40 * 1024)).await;
    let err = a
        .wait_for(from, WAIT, |f| f.kind == FrameKind::Error)
        .await
        .expect("error 프레임");
    let j = json_of(&err);
    assert_eq!(j["code"], "TOO_LARGE", "{j}");
    assert_eq!(j["seq"], seq, "{j}");
    b.drain(Duration::from_millis(800)).await;
    assert!(!b.markdown(REFUND_ID).contains("mmmm"), "적용하지 않음");
    assert!(
        p.app.state.hub.live_bytes() <= 32 * 1024,
        "예산 {}",
        p.app.state.hub.live_bytes()
    );

    let mut fresh_peer = connect(&server, &p.id, &p.owner).await;
    fresh_peer.join(REFUND_ID).await;
    let from = fresh_peer.mark();
    let seq = fresh_peer.edit(REFUND_ID, "작은 변경").await;
    assert!(
        fresh_peer.wait_ack(from, REFUND_ID, seq).await,
        "예산 안의 변경은 적용"
    );
    assert!(b.wait_doc(REFUND_ID, WAIT, has_text("작은 변경")).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn room_limit_holds_under_concurrent_opens() {
    let base = live_setup(|_| {}).await;
    let p = base.restart_with_limits(
        LiveLimits {
            max_rooms: 1,
            max_bytes: 512 * 1024 * 1024,
        },
        |_| {},
    );
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut b = connect(&server, &p.id, &p.owner).await;

    let (ra, rb) = tokio::join!(join_reply(&mut a, REFUND_ID), join_reply(&mut b, GUIDE_ID));

    let joined = [ra, rb]
        .iter()
        .filter(|r| **r == Some(FrameKind::Joined))
        .count();
    assert_eq!(joined, 1, "방 1개만 열림: {ra:?} {rb:?}");
    assert!(
        [ra, rb].contains(&Some(FrameKind::Error)),
        "다른 쪽은 RATE_LIMITED: {ra:?} {rb:?}"
    );
    assert_eq!(p.app.state.hub.room_count(), 1);
}

// --- 큰 프레임의 seq (M8) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn oversized_update_frame_gets_too_large_with_seq() {
    let p = live_setup(|c| c.doc_max_bytes = 64 * 1024).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    let frame = Frame::new(FrameKind::Update, REFUND_ID)
        .with_json(&serde_json::json!({ "seq": 77 }))
        .with_bin(vec![1u8; 200 * 1024]);

    let from = a.mark();
    a.send(frame).await;

    let err = a
        .wait_for(from, WAIT, |f| f.kind == FrameKind::Error)
        .await
        .expect("error 프레임");
    let j = json_of(&err);
    assert_eq!(j["code"], "TOO_LARGE", "{j}");
    assert_eq!(j["seq"], 77, "{j}");
    assert_eq!(err.doc_id, REFUND_ID);
    assert!(a.closed.is_none(), "연결은 유지");
}

// --- 지워진 문서의 방 (M2) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn recheck_sends_gone_deleted_when_doc_left_head() {
    let p = live_setup(|_| {}).await;
    let pat = p.member("pat", "팻", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &pat).await;
    m.join(REFUND_ID).await;
    let from = m.mark();

    drop_from_main(&p, "docs/결제/환불.md");
    p.app.state.hub.recheck_project(&p.id);

    assert!(
        m.wait_for(from, WAIT, gone_with(REFUND_ID, "deleted"))
            .await
            .is_some(),
        "재판정에서 HEAD에 없는 문서는 gone deleted"
    );
    assert!(m.closed.is_none());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn autorecord_removing_missing_doc_row_closes_its_room() {
    let p = live_setup(|c| {
        c.auto_record_idle_secs = 1;
        c.auto_record_scan_secs = 1;
    })
    .await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "지워질 문서의 편집").await;
    let from = a.mark();
    drop_from_main(&p, "docs/결제/환불.md");
    let _auto = spec_app_server::autorecord::spawn(p.app.state.clone());

    assert!(
        a.wait_for(
            from,
            Duration::from_secs(8),
            gone_with(REFUND_ID, "deleted")
        )
        .await
        .is_some(),
        "자동 기록이 행을 지우면 방도 닫음"
    );
    let pr = &p;
    assert!(
        eventually(
            WAIT,
            || async move { pr.doc_state_rows(REFUND_ID).await == 0 }
        )
        .await,
        "행이 되살아나지 않음"
    );
}

// --- 연결 상한·정리 (L, M5) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn concurrent_connections_never_exceed_ten_per_user() {
    let p = live_setup(|_| {}).await;
    let server = p.serve().await;
    let attempts = (0..16).map(|_| try_connect(&server, &p.id, Auth::Bearer(&p.owner)));
    let results = futures_util::future::join_all(attempts).await;

    let ok = results.iter().filter(|r| r.is_ok()).count();
    let limited = results
        .iter()
        .filter(|r| matches!(r, Err((429, _))))
        .count();
    assert_eq!(ok, 10, "동시에 붙어도 사용자당 10개");
    assert_eq!(limited, 6);
    let uid = p.uid("owner").await;
    assert_eq!(p.app.state.hub.user_conn_count(uid), 10);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn text_frames_count_toward_message_rate() {
    let p = live_setup(|_| {}).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;

    for i in 0..200 {
        if !a
            .send_message(Message::Text(format!("글자 {i}").into()))
            .await
        {
            break;
        }
    }

    assert_eq!(a.wait_close(WAIT).await, Some(Some(4429)));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn dropped_connection_is_unregistered_and_room_budget_released() {
    let p = live_setup(|c| c.live_room_idle_secs = 1).await;
    let server = p.serve().await;
    let uid = p.uid("owner").await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    let hub = p.app.state.hub.clone();
    assert_eq!(hub.user_conn_count(uid), 1);
    assert!(hub.live_bytes() > 0);

    drop(a);

    let h = &hub;
    assert!(
        eventually(WAIT, || async move { h.user_conn_count(uid) == 0 }).await,
        "끊긴 연결의 등록을 지움"
    );
    assert!(
        eventually(WAIT, || async move {
            h.room_count() == 0 && h.live_bytes() == 0
        })
        .await,
        "방을 내리면 예산을 돌려줌: 방 {} 바이트 {}",
        hub.room_count(),
        hub.live_bytes()
    );
}

// --- 시작 복구 (L) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn startup_recovery_continues_after_a_broken_project() {
    let base = live_setup(|_| {}).await;
    let p = base.restart(|c| c.fault_point = Some(FaultPoint::BeforeDbCommit));
    let old = p.head();
    let resp = p
        .tree_op(&p.owner, &op_create_doc("수업", "중단 문서"))
        .await;
    assert!(!resp.status.is_success(), "{}", resp.text());
    assert!(p.marker().exists(), "전제: 표시 파일이 남음");
    // Why: 이름순으로 먼저 오는 프로젝트 폴더가 저장소가 아니라 복구가 실패하게 만든다.
    let broken = p
        .app
        .data_dir
        .join("projects")
        .join(format!("{}.git", "-".repeat(22)));
    std::fs::create_dir_all(&broken).expect("깨진 폴더");
    std::fs::write(
        broken.join("spec-op.json"),
        format!(
            r#"{{"old_head":"{}","op_id":"{}"}}"#,
            old, "00000000-0000-4000-8000-000000000000"
        ),
    )
    .expect("표시 파일");

    let result = spec_app_server::worktree::recover_markers(&p.app.pool, &p.app.data_dir).await;

    assert!(result.is_err(), "깨진 프로젝트의 오류를 알림");
    assert_eq!(p.head(), old, "다음 프로젝트도 복구");
    assert!(!p.marker().exists());
}

// --- 자동 기록과 id 중복 문서 (L) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn autorecord_skips_duplicate_id_doc_without_write_lock() {
    let files = with(
        live_files(),
        file(
            "docs/수업/복제.md",
            "---\nid: PAY-1\ntitle: 복제\nstatus: draft\n---\n\n복제 본문\n",
        ),
    );
    let p = live_setup_files(files, |c| {
        c.auto_record_idle_secs = 1;
        c.auto_record_scan_secs = 1;
    })
    .await;
    let state = spec_core::collab::initial_state("복제 본문\n", None, None).expect("상태");
    sqlx::query(
        "INSERT INTO doc_states (project_id, doc_id, gen, state, edit_seq, recorded_seq, last_edit_at) \
         VALUES ($1, $2, gen_random_uuid(), $3, 5, 0, now() - interval '1 hour')",
    )
    .bind(&p.id)
    .bind(REFUND_ID)
    .bind(&state)
    .execute(&p.app.pool)
    .await
    .expect("dirty 행");
    let work = p.app.data_dir.join("work").join(&p.id);
    assert!(!work.exists(), "전제: 작업 폴더 없음");
    let head = p.head();

    let _auto = spec_app_server::autorecord::spawn(p.app.state.clone());
    tokio::time::sleep(Duration::from_secs(3)).await;

    assert!(!work.exists(), "id 중복 문서 때문에 쓰기 잠금을 잡지 않음");
    assert_eq!(p.head(), head);
    assert_eq!(p.doc_state_rows(REFUND_ID).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn presence_id_is_not_a_plain_hash() {
    let p = live_setup(|_| {}).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut b = connect(&server, &p.id, &bee).await;
    a.join(REFUND_ID).await;
    b.join(REFUND_ID).await;
    let presence = a
        .wait_for(0, WAIT, |f| {
            is_kind(f, FrameKind::Presence, REFUND_ID)
                && json_of(f)["users"]
                    .as_array()
                    .is_some_and(|u| !u.is_empty())
        })
        .await
        .expect("presence");
    let id = json_of(&presence)["users"][0]["id"]
        .as_str()
        .expect("id")
        .to_string();
    let bee_uid = p.uid("bee").await;
    let plain = sha256(&format!("{}:{bee_uid}", p.id));
    let plain_hex: String = plain.iter().take(8).map(|b| format!("{b:02x}")).collect();
    assert_ne!(
        id,
        format!("u_{plain_hex}"),
        "비밀값 없는 해시로 다시 계산할 수 없음"
    );
}
