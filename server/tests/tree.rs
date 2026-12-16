mod common;

use axum::http::StatusCode;
use common::live::*;
use common::*;
use serde_json::Value;
use spec_core::collab::frame::FrameKind;
use spec_core::docs::frontmatter;

const TREE: &str = include_str!("../../contract/http/tree.json");

const PART_REFUND: &str =
    "---\nid: PAY-2\ntitle: 부분 환불\nstatus: review\nversion: v1.2\n---\n\n부분 환불 규칙\n";
const DUP: &str = "---\nid: DUP-1\ntitle: 중복\nstatus: draft\n---\n\n중복\n";
const BAD_ID: &str = "---\nid: PAY 9\ntitle: 잘못된 번호\nstatus: draft\n---\n\n잘못\n";
const BROKEN: &str = "front matter 없음\n";

fn tree_files() -> Files {
    let mut files = live_files();
    files.push(file("docs/결제/세부/부분 환불.md", PART_REFUND));
    files.push(file("docs/결제/중복.md", DUP));
    files.push(file("docs/수업/중복.md", DUP));
    files.push(file("docs/결제/잘못된 번호.md", BAD_ID));
    files.push(file("docs/결제/깨진.md", BROKEN));
    files
}

async fn tree(p: &LiveProj, token: &str) -> Resp {
    get_as(&p.app, &p.uri("tree"), token).await
}

fn rows(body: &Value) -> Vec<(String, String, String, String)> {
    body["docs"]
        .as_array()
        .unwrap_or_else(|| panic!("docs 배열 아님: {body}"))
        .iter()
        .map(|d| {
            let s = |k: &str| d[k].as_str().unwrap_or_default().to_string();
            (s("docId"), s("path"), s("title"), s("status"))
        })
        .collect()
}

fn row(id: &str, path: &str, title: &str, status: &str) -> (String, String, String, String) {
    (id.into(), path.into(), title.into(), status.into())
}

fn paths(body: &Value) -> Vec<String> {
    rows(body).into_iter().map(|r| r.1).collect()
}

// Why: 계약 사례와 문서 수가 달라도 키·값 종류만 비교하도록 docs를 첫 항목 1개로 줄인다.
fn assert_tree_shape(body: &Value) {
    let mut contract: Value = serde_json::from_str(TREE).expect("계약 사례");
    contract["docs"] = Value::Array(vec![contract["docs"][0].clone()]);
    let mut actual = body.clone();
    actual["docs"] = Value::Array(vec![body["docs"][0].clone()]);
    assert_eq!(json_shape(&actual), json_shape(&contract), "응답: {body}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_member_gets_docs_sorted_with_status_in_contract_shape() {
    let p = live_setup_files(tree_files(), |_| {}).await;

    let resp = tree(&p, &p.owner).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_eq!(resp.header("cache-control").as_deref(), Some("no-store"));
    let body = resp.json();
    assert_tree_shape(&body);
    assert_eq!(body["head"], p.head().to_string());
    assert_eq!(
        rows(&body),
        vec![
            row("SP-1", "개요.md", "개요", "draft"),
            row("PAY-2", "결제/세부/부분 환불.md", "부분 환불", "review"),
            row("PAY-1", "결제/환불.md", "환불", "draft"),
            row("SEC-1", "비공개/메모.md", "메모", "draft"),
            row("CLS-1", "수업/안내.md", "안내", "draft"),
        ],
        "경로 사전순, 겹친·잘못된 id·front matter 오류 제외, 폴더 없음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_folder_and_doc_grants_match_live_join() {
    let p = live_setup_files(tree_files(), |_| {}).await;
    let pat = p
        .member(
            "pat",
            "팻",
            &[
                ("folder", "결제", "viewer"),
                ("doc", "수업/안내.md", "editor"),
            ],
        )
        .await;

    let resp = tree(&p, &pat).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    assert_eq!(
        paths(&body),
        vec!["결제/세부/부분 환불.md", "결제/환불.md", "수업/안내.md"]
    );

    let listed: Vec<String> = rows(&body).into_iter().map(|r| r.0).collect();
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &pat).await;
    for id in [OVERVIEW_ID, "PAY-2", REFUND_ID, MEMO_ID, GUIDE_ID] {
        let got = m.join_with(id, None).await.expect("joined 또는 gone");
        let joined = got.kind == FrameKind::Joined;
        assert_eq!(
            joined,
            listed.contains(&id.to_string()),
            "{id}: 트리와 join 판정이 같아야 함 ({})",
            json_of(&got)
        );
        if !joined {
            assert_eq!(json_of(&got)["reason"], "hidden", "{id}");
        }
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_project_viewer_sees_all_listed_docs_and_joins_read_only() {
    let p = live_setup_files(tree_files(), |_| {}).await;
    let vic = p.member("vic", "빅", &[("project", "", "viewer")]).await;

    let resp = tree(&p, &vic).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    assert_eq!(
        paths(&body),
        vec![
            "개요.md",
            "결제/세부/부분 환불.md",
            "결제/환불.md",
            "비공개/메모.md",
            "수업/안내.md"
        ]
    );
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &vic).await;
    for (id, _, _, _) in rows(&body) {
        let got = m.join_with(&id, None).await.expect("joined 또는 gone");
        assert_eq!(got.kind, FrameKind::Joined, "{id}: {}", json_of(&got));
        assert_eq!(json_of(&got)["editable"], false, "{id}");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_member_without_visible_docs_gets_empty_list_and_hidden_joins() {
    let p = live_setup_files(tree_files(), |_| {}).await;
    let zed = p
        .member("zed", "젯", &[("folder", "없는폴더", "viewer")])
        .await;

    let resp = tree(&p, &zed).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    assert_eq!(body["docs"], Value::Array(vec![]), "{body}");
    assert_eq!(body["head"], p.head().to_string());
    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &zed).await;
    for id in [OVERVIEW_ID, REFUND_ID, MEMO_ID, GUIDE_ID] {
        let got = m.join_with(id, None).await.expect("joined 또는 gone");
        assert_ne!(got.kind, FrameKind::Joined, "{id}: {}", json_of(&got));
        assert_eq!(json_of(&got)["reason"], "hidden", "{id}");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_duplicate_id_docs_are_absent_from_tree_and_not_joinable() {
    let p = live_setup_files(tree_files(), |_| {}).await;

    let body = tree(&p, &p.owner).await.json();
    let listed: Vec<String> = rows(&body).into_iter().map(|r| r.0).collect();
    assert!(!listed.contains(&"DUP-1".to_string()), "{body}");

    let server = p.serve().await;
    let mut m = connect(&server, &p.id, &p.owner).await;
    let got = m.join_with("DUP-1", None).await.expect("joined 또는 gone");
    assert_ne!(got.kind, FrameKind::Joined, "{}", json_of(&got));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_index_entry_limit_returns_quota_not_503() {
    // Why: 올릴 때도 같은 상한을 검사하므로, 올린 뒤 상한을 낮춘 서버로 다시 띄워 색인만 실패시킨다.
    let p = live_setup_files(tree_files(), |_| {})
        .await
        .restart(|c| c.tree_max_entries = 3);

    assert_api_error(&tree(&p, &p.owner).await, StatusCode::CONFLICT, "QUOTA");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_non_member_404_and_unauthenticated_401() {
    let p = live_setup(|_| {}).await;
    let stranger = login_as(&p.app, "stranger", "남").await;

    assert_api_error(
        &tree(&p, &stranger).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    let unknown = get_as(
        &p.app,
        &format!("/api/projects/{}/tree", fake_project_id(7)),
        &p.owner,
    )
    .await;
    assert_api_error(&unknown, StatusCode::NOT_FOUND, "NOT_FOUND");

    let anonymous = send(&p.app.router, get(&p.uri("tree"))).await;
    assert_api_error(&anonymous, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_web_cookie_session_reads_tree() {
    let p = live_setup(|_| {}).await;
    let sid = web_login(&p.app, "sub-owner", "owner@example.com").await;

    let resp = send(
        &p.app.router,
        get_with_cookie(&p.uri("tree"), &sid_cookie(&sid)),
    )
    .await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_eq!(
        paths(&resp.json()),
        vec!["개요.md", "결제/환불.md", "비공개/메모.md", "수업/안내.md"]
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_tree_reflects_tree_ops() {
    let p = live_setup(|_| {}).await;
    let before = tree(&p, &p.owner).await.json();

    let renamed = p
        .tree_op(&p.owner, &op_rename("결제/환불.md", "환불 정책"))
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());
    let created = p.tree_op(&p.owner, &op_create_doc("수업", "새 문서")).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());
    let new_id = created.json()["id"].as_str().expect("id").to_string();

    let after = tree(&p, &p.owner).await.json();
    assert_ne!(after["head"], before["head"]);
    assert_eq!(after["head"], p.head().to_string());
    let head = p.head();
    let title_at = |path: &str| {
        let text = p.text_at(head, &format!("docs/{path}")).expect("파일");
        frontmatter::parse(text.as_bytes())
            .expect("front matter")
            .meta
            .title
    };
    let got = rows(&after);
    let refund = got.iter().find(|r| r.0 == REFUND_ID).expect("PAY-1");
    assert_eq!(refund.1, "결제/환불 정책.md");
    assert_eq!(refund.2, title_at("결제/환불 정책.md"), "제목은 HEAD 값");
    let new_doc = got.iter().find(|r| r.0 == new_id).expect("새 문서");
    assert_eq!(new_doc.1, "수업/새 문서.md");
    assert_eq!(new_doc.2, title_at("수업/새 문서.md"));
    let mut sorted = paths(&after);
    sorted.sort();
    assert_eq!(paths(&after), sorted, "경로 사전순");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_missing_repository_returns_503() {
    let p = live_setup(|_| {}).await;
    assert_eq!(tree(&p, &p.owner).await.status, StatusCode::OK);

    std::fs::remove_dir_all(p.repo_dir()).expect("저장소 지우기");

    assert_api_error(
        &tree(&p, &p.owner).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "UNAVAILABLE",
    );
}
