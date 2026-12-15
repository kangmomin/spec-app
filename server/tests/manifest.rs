//! `GET /manifest`·`POST /files/batch` 통합 테스트: HEAD 기준, 권한 필터, blob oid, head 캐시.

mod common;

use std::path::Path;

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::live::*;
use common::*;
use serde_json::Value;

fn entries(manifest: &Resp) -> Vec<Value> {
    assert_eq!(manifest.status, StatusCode::OK, "{}", manifest.text());
    manifest.json()["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("entries 배열 아님: {}", manifest.text()))
        .clone()
}

fn find<'a>(entries: &'a [Value], suffix: &str) -> Option<&'a Value> {
    entries
        .iter()
        .find(|e| e["path"].as_str().is_some_and(|p| p.ends_with(suffix)))
}

fn blob_oid(p: &LiveProj, repo_path: &str) -> String {
    let repo = p.bare();
    let tree = repo.find_commit(p.head()).unwrap().tree().unwrap();
    tree.get_path(Path::new(repo_path))
        .unwrap()
        .id()
        .to_string()
}

/// 폴더 `결제`만 editor인 멤버("김").
async fn folder_member(p: &LiveProj) -> String {
    p.member("kim", "김", &[("folder", "결제", "editor")]).await
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct08_manifest_lists_only_visible_entries_with_blob_oids() {
    let p = live_setup(|_| {}).await;
    let kim = folder_member(&p).await;

    let resp = p.manifest(&kim).await;
    let list = entries(&resp);

    assert_eq!(resp.json()["head"], p.head().to_string());
    assert!(resp.json()["config"].is_object(), "{}", resp.text());
    let refund = find(&list, "결제/환불.md").unwrap_or_else(|| panic!("환불 없음: {list:?}"));
    assert_eq!(refund["kind"], "doc", "{refund}");
    assert_eq!(refund["docId"], REFUND_ID, "{refund}");
    assert_eq!(refund["oid"], blob_oid(&p, "docs/결제/환불.md"), "{refund}");
    assert_eq!(refund["size"], REFUND_LIVE.len(), "{refund}");
    let folder = find(&list, "결제").unwrap_or_else(|| panic!("결제 폴더 없음: {list:?}"));
    assert_eq!(folder["kind"], "dir", "{folder}");
    for hidden in ["수업/안내.md", "비공개/메모.md", "개요.md"] {
        assert!(
            find(&list, hidden).is_none(),
            "{hidden}는 보이면 안 됨: {list:?}"
        );
    }

    let all = entries(&p.manifest(&p.owner).await);
    for id in [OVERVIEW_ID, REFUND_ID, GUIDE_ID, MEMO_ID] {
        assert!(all.iter().any(|e| e["docId"] == id), "owner는 {id}를 봄");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct08_manifest_follows_new_head_and_filters_per_user() {
    let p = live_setup(|_| {}).await;
    let kim = folder_member(&p).await;
    entries(&p.manifest(&p.owner).await);
    entries(&p.manifest(&kim).await);

    let renamed = p
        .tree_op(&p.owner, &op_rename("결제/환불.md", "새 환불"))
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());

    let resp = p.manifest(&kim).await;
    let list = entries(&resp);
    assert_eq!(resp.json()["head"], p.head().to_string(), "새 head 기준");
    let moved = find(&list, "결제/새 환불.md").unwrap_or_else(|| panic!("새 경로 없음: {list:?}"));
    assert_eq!(moved["docId"], REFUND_ID);
    assert_eq!(moved["oid"], blob_oid(&p, "docs/결제/새 환불.md"));
    assert!(
        find(&list, "결제/환불.md").is_none(),
        "옛 head의 캐시를 쓰지 않음"
    );
    assert!(
        find(&list, "비공개/메모.md").is_none(),
        "owner가 먼저 읽은 결과를 그대로 주지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct08_files_batch_returns_only_visible_head_files() {
    let p = live_setup(|_| {}).await;
    let kim = folder_member(&p).await;
    let mut paths: Vec<String> = entries(&p.manifest(&p.owner).await)
        .iter()
        .filter(|e| e["kind"] == "doc")
        .map(|e| e["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(paths.len(), 4, "{paths:?}");
    paths.push("docs/없는/문서.md".into());

    let resp = p.files_batch(&kim, &paths).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let files = resp.json()["files"].as_array().cloned().unwrap_or_default();
    assert_eq!(files.len(), 1, "보이는 문서만: {}", resp.text());
    assert!(files[0]["path"].as_str().unwrap().ends_with("결제/환불.md"));
    let content = STANDARD
        .decode(files[0]["contentBase64"].as_str().unwrap())
        .unwrap();
    assert_eq!(content, REFUND_LIVE.as_bytes());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct08_files_batch_rejects_too_many_paths_and_non_member() {
    let p = live_setup(|_| {}).await;
    let stranger = login_as(&p.app, "stranger", "남").await;
    let one = vec!["docs/결제/환불.md".to_string()];
    let ok = p.files_batch(&p.owner, &one).await;
    assert_eq!(ok.status, StatusCode::OK, "끝점이 있음: {}", ok.text());

    let many: Vec<String> = (0..201).map(|i| format!("docs/결제/{i}.md")).collect();
    let resp = p.files_batch(&p.owner, &many).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{}", resp.text());

    let resp = p.files_batch(&stranger, &one).await;
    assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
    let resp = p.manifest(&stranger).await;
    assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
}
