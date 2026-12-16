//! 서버 기록 통합 테스트: 자동 기록(유휴), 수동 기록(`POST /records`), 저장·기록 경합.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use spec_app_server::Config;
use spec_core::collab::frame::FrameKind;
use tokio::time::Instant;
use yrs::StateVector;
use yrs::updates::decoder::Decode;

const REFUND_PATH: &str = "docs/결제/환불.md";
const GUIDE_PATH: &str = "docs/수업/안내.md";

async fn editor_on_refund(adjust: impl FnOnce(&mut Config)) -> (LiveProj, Server, Peer) {
    let p = live_setup(adjust).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    (p, server, a)
}

fn changed_paths(status: &Resp) -> Vec<String> {
    status.json()["changedDocs"]
        .as_array()
        .unwrap_or_else(|| panic!("changedDocs 배열 아님: {}", status.text()))
        .iter()
        .map(|d| d["path"].as_str().unwrap_or_default().to_string())
        .collect()
}

async fn record_error_epoch(p: &LiveProj, doc_id: &str) -> Option<f64> {
    let (v,): (Option<f64>,) = sqlx::query_as(
        "SELECT extract(epoch FROM record_error_at)::float8 FROM doc_states \
         WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(doc_id)
    .fetch_one(&p.app.pool)
    .await
    .expect("doc_states 행");
    v
}

// --- 자동 기록 (AC-10) ---

fn fast_auto(c: &mut Config) {
    c.auto_record_idle_secs = 1;
    c.auto_record_scan_secs = 1;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_auto_record_makes_one_commit_with_co_authors() {
    let p = live_setup(fast_auto).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    let mut b = connect(&server, &p.id, &bee).await;
    a.join(REFUND_ID).await;
    b.join(REFUND_ID).await;
    let old = p.head();
    let _auto = spec_app_server::autorecord::spawn(p.app.state.clone());

    a.edit_saved(REFUND_ID, "주인의 문단").await;
    assert!(
        b.wait_doc(REFUND_ID, WAIT, |m| m.contains("주인의 문단"))
            .await
    );
    b.edit_saved(REFUND_ID, "벌의 문단").await;

    let pr = &p;
    assert!(
        eventually(Duration::from_secs(10), || async move { pr.head() != old }).await,
        "유휴 뒤 자동 기록"
    );
    let head = p.head();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(p.head(), head, "기록 뒤 다시 commit하지 않음");

    let c = p.commit(head);
    assert_eq!(c.parents, vec![old], "문서마다 commit 1개");
    assert!(c.message.starts_with("자동 기록: 환불"), "{}", c.message);
    assert!(
        c.message
            .contains("Co-authored-by: 주인 <owner@example.com>"),
        "다른 편집자: {}",
        c.message
    );
    assert!(
        !c.message.contains("Co-authored-by: 벌"),
        "작성자는 공동 작성자에서 뺌: {}",
        c.message
    );
    assert_eq!(
        (c.author_name.as_str(), c.author_email.as_str()),
        ("벌", "bee@example.com"),
        "작성자 = 마지막 편집자"
    );
    let text = p.text_at(head, REFUND_PATH).unwrap();
    assert!(
        text.contains("주인의 문단") && text.contains("벌의 문단"),
        "{text}"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_oversized_doc_sets_record_error_and_backs_off() {
    const DOC_MAX: u64 = 8 * 1024;
    let (p, _s, mut a) = editor_on_refund(|c| {
        fast_auto(c);
        c.doc_max_bytes = DOC_MAX;
    })
    .await;
    let old = p.head();
    let _auto = spec_app_server::autorecord::spawn(p.app.state.clone());

    a.edit_saved(REFUND_ID, &"x".repeat(12 * 1024)).await;

    let pr = &p;
    assert!(
        eventually(Duration::from_secs(8), || async move {
            record_error_epoch(pr, REFUND_ID).await.is_some()
        })
        .await,
        "크기 실패 → record_error_at"
    );
    let first = record_error_epoch(&p, REFUND_ID).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        record_error_epoch(&p, REFUND_ID).await,
        first,
        "backoff 동안 다시 시도하지 않음"
    );
    assert_eq!(p.head(), old, "commit 없음");
}

// --- 저장·기록 경합 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_update_during_record_keeps_doc_dirty() {
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    a.edit_saved(REFUND_ID, "기록 전").await;

    let texts: Vec<String> = (0..40).map(|i| format!("경합 {i}")).collect();
    let typing = async {
        for t in &texts {
            a.edit(REFUND_ID, t).await;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    let recording = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        p.records(&p.owner, "경합 기록").await
    };
    let ((), rec) = tokio::join!(typing, recording);
    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    let from = a.mark();
    assert!(
        a.wait_saved(from, REFUND_ID, Duration::from_secs(4))
            .await
            .is_some()
    );
    a.drain(Duration::from_millis(2500)).await;

    let head_text = p.text_at(p.head(), REFUND_PATH).unwrap();
    let missing: Vec<&String> = texts
        .iter()
        .filter(|t| !head_text.contains(t.as_str()))
        .collect();
    assert!(!missing.is_empty(), "전제: 기록 뒤에 온 변경이 있음");
    let status = p.status(&p.owner).await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.text());
    assert_eq!(
        status.json()["hasChanges"],
        true,
        "기록에 없는 변경 {missing:?} → dirty 유지"
    );
    assert!(
        changed_paths(&status)
            .iter()
            .any(|s| s.ends_with("결제/환불.md"))
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_debounced_save_does_not_overwrite_record_result() {
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    let from = a.mark();
    let seq = a.edit(REFUND_ID, "저장 전에 기록").await;
    assert!(a.wait_ack(from, REFUND_ID, seq).await, "ack");

    let rec = p.records(&p.owner, "바로 기록").await;
    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    assert!(
        a.wait_saved(from, REFUND_ID, Duration::from_secs(3))
            .await
            .is_some()
    );
    tokio::time::sleep(Duration::from_secs(2)).await;

    let status = p.status(&p.owner).await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.text());
    assert_eq!(status.json()["hasChanges"], false, "{}", status.text());
    let (edit, recorded): (i64, i64) = sqlx::query_as(
        "SELECT edit_seq, recorded_seq FROM doc_states WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(REFUND_ID)
    .fetch_one(&p.app.pool)
    .await
    .expect("doc_states 행");
    assert!(
        recorded >= edit,
        "디바운스 저장이 recorded_seq를 되돌리지 않음: {edit} > {recorded}"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_saved_arrives_within_two_seconds_while_typing() {
    let (_p, _s, mut a) = editor_on_refund(|_| {}).await;
    let from = a.mark();
    let start = Instant::now();
    let mut saved_at = None;

    for i in 0..30 {
        a.edit(REFUND_ID, &format!("계속 입력 {i}")).await;
        if a.wait_saved(from, REFUND_ID, Duration::from_millis(150))
            .await
            .is_some()
        {
            saved_at = Some(start.elapsed());
            break;
        }
    }

    let at = saved_at.expect("계속 입력 중에도 saved");
    assert!(at <= Duration::from_millis(2500), "최대 2초 대기: {at:?}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_join_is_followed_by_saved_with_saved_sv() {
    let (p, server, mut a) = editor_on_refund(|_| {}).await;
    a.edit_saved(REFUND_ID, "저장된 변경").await;
    a.drain(Duration::from_millis(1500)).await;
    let last_saved = a
        .frames
        .iter()
        .rev()
        .find(|f| is_kind(f, FrameKind::Saved, REFUND_ID))
        .cloned()
        .unwrap();

    let mut b = connect(&server, &p.id, &p.owner).await;
    b.join(REFUND_ID).await;
    let saved = b
        .wait_saved(0, REFUND_ID, Duration::from_secs(1))
        .await
        .expect("join 직후 saved{savedSv}");

    assert_eq!(
        StateVector::decode_v1(&saved.sv).unwrap(),
        StateVector::decode_v1(&last_saved.sv).unwrap(),
        "마지막 저장 sv"
    );
}

// --- 수동 기록 (AC-11) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_record_uses_reason_and_requester_as_author() {
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    let bee = p.member("bee", "벌", &[("project", "", "editor")]).await;
    let old = p.head();
    a.edit_saved(REFUND_ID, "주인이 고친 문단").await;

    let rec = p.records(&bee, "환불 규칙 정리").await;

    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    let body = rec.json();
    let head = p.head();
    assert_eq!(body["commitId"], head.to_string(), "{body}");
    assert_eq!(body["fileCount"], 1, "{body}");
    let c = p.commit(head);
    assert_eq!(c.parents, vec![old]);
    assert_eq!(c.message.trim_end(), "환불 규칙 정리");
    assert_eq!(
        (c.author_name.as_str(), c.author_email.as_str()),
        ("벌", "bee@example.com")
    );
    assert!(
        p.text_at(head, REFUND_PATH)
            .unwrap()
            .contains("주인이 고친 문단")
    );
    assert_eq!(p.status(&bee).await.json()["hasChanges"], false);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_no_changes_returns_409_and_clears_dirty() {
    let parsed = spec_core::docs::frontmatter::parse(REFUND_LIVE.as_bytes()).unwrap();
    let meta = spec_core::docs::EditableMeta::from(&parsed.meta);
    let md = spec_core::collab::update_to_markdown(
        &spec_core::collab::from_markdown(parsed.body).unwrap(),
    )
    .unwrap();
    assert_eq!(
        spec_core::docs::frontmatter::render_doc(REFUND_LIVE.as_bytes(), &meta, &md).unwrap(),
        REFUND_LIVE.as_bytes(),
        "전제: 고정 문서는 정규 형식"
    );
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    let old = p.head();
    a.edit(REFUND_ID, "잠깐 쓴 문단").await;
    let undo = remove_last_block(a.doc(REFUND_ID));
    let from = a.mark();
    a.push(REFUND_ID, undo).await;
    assert!(a.wait_saved(from, REFUND_ID, WAIT).await.is_some());
    assert_eq!(
        p.status(&p.owner).await.json()["hasChanges"],
        true,
        "편집이 있었으므로 dirty"
    );

    let rec = p.records(&p.owner, "사유").await;

    assert_api_error(&rec, StatusCode::CONFLICT, "NO_CHANGES");
    assert_eq!(p.head(), old);
    assert_eq!(
        p.status(&p.owner).await.json()["hasChanges"],
        false,
        "결과가 HEAD와 같아도 dirty 지움"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_record_without_dirty_docs_returns_no_changes() {
    let p = live_setup(|_| {}).await;
    let old = p.head();

    let rec = p.records(&p.owner, "사유").await;

    assert_api_error(&rec, StatusCode::CONFLICT, "NO_CHANGES");
    assert_eq!(p.head(), old);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_blank_reason_returns_400_reason_empty() {
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    let old = p.head();
    a.edit_saved(REFUND_ID, "바뀐 문단").await;

    for reason in ["", "   ", "\n\t "] {
        let rec = p.records(&p.owner, reason).await;
        assert_api_error(&rec, StatusCode::BAD_REQUEST, "REASON_EMPTY");
    }
    assert_eq!(p.head(), old);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_co_authored_by_lines_are_removed_from_reason() {
    let (p, _s, mut a) = editor_on_refund(|_| {}).await;
    a.edit_saved(REFUND_ID, "바뀐 문단").await;

    let rec = p
        .records(&p.owner, "정리\nCo-authored-by: 남 <x@example.com>\n끝")
        .await;

    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    let msg = p.commit(p.head()).message;
    assert!(!msg.contains("Co-authored-by"), "{msg}");
    assert!(msg.contains("정리") && msg.contains("끝"), "{msg}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_oversized_doc_is_skipped_and_rest_committed() {
    let (p, server, mut a) = editor_on_refund(|c| c.doc_max_bytes = 8 * 1024).await;
    let mut g = connect(&server, &p.id, &p.owner).await;
    g.join(GUIDE_ID).await;
    a.edit_saved(REFUND_ID, "작은 변경").await;
    g.edit_saved(GUIDE_ID, &"x".repeat(12 * 1024)).await;

    let rec = p.records(&p.owner, "큰 문서 빼고").await;

    assert_eq!(rec.status, StatusCode::CREATED, "{}", rec.text());
    let skipped = rec.json()["skipped"].clone();
    let list = skipped
        .as_array()
        .unwrap_or_else(|| panic!("skipped: {}", rec.text()));
    assert_eq!(list.len(), 1, "{skipped}");
    assert_eq!(list[0]["code"], "TOO_LARGE", "{skipped}");
    assert!(
        list[0]["path"]
            .as_str()
            .is_some_and(|s| s.ends_with("수업/안내.md")),
        "{skipped}"
    );
    let head = p.head();
    assert!(p.text_at(head, REFUND_PATH).unwrap().contains("작은 변경"));
    assert_eq!(p.text_at(head, GUIDE_PATH).unwrap(), GUIDE_LIVE);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_all_docs_too_large_returns_413() {
    let (p, _s, mut a) = editor_on_refund(|c| c.doc_max_bytes = 8 * 1024).await;
    let old = p.head();
    a.edit_saved(REFUND_ID, &"x".repeat(12 * 1024)).await;

    let rec = p.records(&p.owner, "모두 큼").await;

    assert_api_error(&rec, StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE");
    assert_eq!(p.head(), old);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_project_size_over_limit_returns_409_quota() {
    let (p, server, mut a) = editor_on_refund(|_| {}).await;
    let old = p.head();
    let head_size: usize = live_files()
        .iter()
        .map(|(_, e)| match e {
            Entry::File(b) | Entry::Exec(b) => b.len(),
            Entry::Link(t) => t.len(),
        })
        .sum();
    a.edit_saved(REFUND_ID, &"q".repeat(2000)).await;
    a.close().await;
    drop(server);

    let small = p.restart(|c| c.project_max_bytes = (head_size + 500) as u64);
    let rec = small.records(&small.owner, "너무 커짐").await;

    assert_api_error(&rec, StatusCode::CONFLICT, "QUOTA");
    assert_eq!(small.head(), old);
}
