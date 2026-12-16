//! 멤버 끝점 통합 테스트.
//! 근거: CT-06 (AC-12, AC-13, AC-14, AC-15, EC-04, EC-06, EC-17), Plan "멤버 규칙 (판정 순서)", 끝점 표, "초대 적용".

mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use common::*;
use serde_json::{Value, json};

const OWNER_EMAIL: &str = "owner@example.com";

struct Proj {
    app: TestApp,
    owner: String,
    id: String,
}

async fn setup() -> Proj {
    let app = project_app(|_| {}).await;
    let owner = login(&app, "owner").await;
    let (id, _) = upload_ok(&app, &owner, &idem_key(1)).await;
    Proj { app, owner, id }
}

impl Proj {
    async fn invite(&self, token: &str, email: &str, role: &str, ty: &str, path: &str) -> Resp {
        let body = json!({ "email": email, "role": role, "target": { "type": ty, "path": path } });
        send(
            &self.app.router,
            bearer(
                Method::POST,
                &format!("/api/projects/{}/members", self.id),
                token,
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        )
        .await
    }

    async fn members(&self, token: &str) -> Resp {
        get_as(
            &self.app,
            &format!("/api/projects/{}/members", self.id),
            token,
        )
        .await
    }

    async fn remove(&self, token: &str, member_id: &str) -> Resp {
        send(
            &self.app.router,
            bearer(
                Method::DELETE,
                &format!("/api/projects/{}/members/{member_id}", self.id),
                token,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
    }

    async fn access(&self, token: &str) -> Resp {
        get_as(
            &self.app,
            &format!("/api/projects/{}/access", self.id),
            token,
        )
        .await
    }

    async fn uid(&self, name: &str) -> i64 {
        user_id(&self.app, &format!("{name}@example.com")).await
    }

    /// DB로 project 관계를 준다(멤버 끝점과 무관하게 준비할 때).
    async fn grant_project(&self, name: &str, relation: &str) {
        grant(
            &self.app,
            &self.id,
            self.uid(name).await,
            "project",
            "",
            relation,
        )
        .await;
    }

    /// 사람의 project tuple id(= memberId).
    async fn tuple_id(&self, name: &str) -> String {
        let (id,): (i64,) = sqlx::query_as(
            "SELECT id FROM tuples WHERE project_id = $1 AND subject_user_id = $2 AND object_type = 'project'",
        )
        .bind(&self.id)
        .bind(self.uid(name).await)
        .fetch_one(&self.app.pool)
        .await
        .expect("tuple");
        id.to_string()
    }

    async fn email_tuples(&self, email: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tuples WHERE subject_email = $1")
            .bind(email)
            .fetch_one(&self.app.pool)
            .await
            .unwrap();
        n
    }
}

fn row<'a>(list: &'a Value, email: &str) -> &'a Value {
    list.as_array()
        .unwrap_or_else(|| panic!("Member[] 아님: {list}"))
        .iter()
        .find(|m| m["email"] == email)
        .unwrap_or_else(|| panic!("{email} 행 없음: {list}"))
}

fn has_row(list: &Value, email: &str) -> bool {
    list.as_array()
        .is_some_and(|a| a.iter().any(|m| m["email"] == email))
}

fn contract_member(index: usize) -> String {
    let v: Value = serde_json::from_str(include_str!("../../contract/http/members.json")).unwrap();
    v[index].to_string()
}

// --- 초대 (AC-12) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_invite_registered_user_returns_201_active_member() {
    let p = setup().await;
    let bee = login(&p.app, "bee").await;

    let resp = p
        .invite(&p.owner, "  Bee@Example.COM ", "editor", "project", "")
        .await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let list = resp.json();
    let me = row(&list, OWNER_EMAIL);
    assert_same_shape(me, &contract_member(0));
    assert_eq!(me["role"], "owner");
    assert_eq!(me["isMe"], true);
    assert_eq!(me["target"], json!({ "type": "project", "path": "" }));

    let b = row(&list, "bee@example.com");
    assert_same_shape(b, &contract_member(0));
    assert_eq!(b["role"], "editor");
    assert_eq!(b["pending"], false);
    assert_eq!(b["isMe"], false);
    assert_eq!(b["name"], "App User");
    assert_eq!(b["target"], json!({ "type": "project", "path": "" }));
    assert_eq!(
        p.email_tuples("bee@example.com").await,
        0,
        "가입한 사람은 바로 user tuple"
    );

    let projects = get_as(&p.app, "/api/projects", &bee).await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.text());
    assert_eq!(
        projects.json(),
        json!([{ "id": p.id, "name": PROJECT_NAME, "role": "editor", "access": "full" }])
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_invite_unregistered_is_pending_then_applied_on_login() {
    let p = setup().await;
    let resp = p
        .invite(&p.owner, "carol@example.com", "viewer", "folder", "결제")
        .await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let c = row(&resp.json(), "carol@example.com").clone();
    assert_same_shape(&c, &contract_member(1));
    assert_eq!(c["pending"], true);
    assert_eq!(c["name"], Value::Null);
    assert_eq!(c["role"], "viewer");
    assert_eq!(c["target"], json!({ "type": "folder", "path": "결제" }));
    assert_eq!(p.email_tuples("carol@example.com").await, 1);

    let carol = login(&p.app, "carol").await;
    assert_eq!(
        p.email_tuples("carol@example.com").await,
        0,
        "로그인 때 초대 적용"
    );

    let projects = get_as(&p.app, "/api/projects", &carol).await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.text());
    assert_eq!(
        projects.json(),
        json!([{ "id": p.id, "name": PROJECT_NAME, "role": null, "access": "partial" }])
    );
    let after = p.members(&p.owner).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.text());
    let c = row(&after.json(), "carol@example.com").clone();
    assert_eq!(c["pending"], false);
    assert_eq!(c["name"], "App User");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_project_list_applies_pending_email_tuple() {
    let p = setup().await;
    let dave = login(&p.app, "dave").await;
    // 로그인 뒤에 생긴 이메일 tuple(예: 이메일이 같은 users 행이 여러 개일 때)
    sqlx::query(
        "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_email) \
         VALUES ($1, 'project', '', 'viewer', 'dave@example.com')",
    )
    .bind(&p.id)
    .execute(&p.app.pool)
    .await
    .unwrap();

    let projects = get_as(&p.app, "/api/projects", &dave).await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.text());
    assert_eq!(
        projects.json(),
        json!([{ "id": p.id, "name": PROJECT_NAME, "role": "viewer", "access": "full" }])
    );
    assert_eq!(
        p.email_tuples("dave@example.com").await,
        0,
        "목록 때 초대 적용"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_invite_is_not_applied_to_other_email() {
    let p = setup().await;
    let resp = p
        .invite(&p.owner, "erin@example.com", "editor", "project", "")
        .await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());

    let frank = login(&p.app, "frank").await;
    let projects = get_as(&p.app, "/api/projects", &frank).await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.text());
    assert_eq!(projects.json(), json!([]));
    assert_api_error(&p.access(&frank).await, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_eq!(
        p.email_tuples("erin@example.com").await,
        1,
        "다른 이메일의 초대는 그대로"
    );
}

// --- 역할 변경 (AC-13) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_role_change_returns_200_and_applies_on_next_request() {
    let p = setup().await;
    let gina = login(&p.app, "gina").await;
    let first = p
        .invite(&p.owner, "gina@example.com", "viewer", "project", "")
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    let before = p.access(&gina).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.text());
    assert_eq!(before.json()["role"], "viewer");

    let changed = p
        .invite(&p.owner, "gina@example.com", "editor", "project", "")
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text());
    assert_eq!(row(&changed.json(), "gina@example.com")["role"], "editor");

    let after = p.access(&gina).await;
    assert_eq!(after.json()["role"], "editor", "다음 요청에 바로 반영");
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tuples WHERE subject_user_id = $1")
        .bind(p.uid("gina").await)
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "같은 대상은 tuple 1개");
}

// --- 판정 순서 1~9 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule1_non_member_gets_404() {
    let p = setup().await;
    let henry = login(&p.app, "henry").await;
    let owner_tuple = p.tuple_id("owner").await;
    assert_api_error(&p.members(&henry).await, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_api_error(
        &p.invite(&henry, "x@example.com", "viewer", "project", "")
            .await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &p.remove(&henry, &owner_tuple).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule2_member_below_admin_gets_403() {
    let p = setup().await;
    let ivy = login(&p.app, "ivy").await;
    p.grant_project("ivy", "editor").await;
    let jack = login(&p.app, "jack").await;
    grant(
        &p.app,
        &p.id,
        p.uid("jack").await,
        "folder",
        "결제",
        "editor",
    )
    .await;
    let owner_tuple = p.tuple_id("owner").await;

    for t in [&ivy, &jack] {
        assert_api_error(&p.members(t).await, StatusCode::FORBIDDEN, "FORBIDDEN");
        assert_api_error(
            &p.invite(t, "x@example.com", "viewer", "project", "").await,
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
        );
        assert_api_error(
            &p.remove(t, &owner_tuple).await,
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
        );
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule3_other_project_tuple_or_bad_member_id_gets_404() {
    let p = setup().await;
    let owner2 = login(&p.app, "owner2").await;
    let (other_id, _) = upload_ok(&p.app, &owner2, &idem_key(2)).await;
    let _kim = login(&p.app, "kim").await;
    grant(
        &p.app,
        &other_id,
        p.uid("kim").await,
        "project",
        "",
        "editor",
    )
    .await;
    let (other_tuple,): (i64,) =
        sqlx::query_as("SELECT id FROM tuples WHERE project_id = $1 AND subject_user_id = $2")
            .bind(&other_id)
            .bind(p.uid("kim").await)
            .fetch_one(&p.app.pool)
            .await
            .unwrap();

    for mid in [
        other_tuple.to_string(),
        "abc".into(),
        "99999999".into(),
        "-1".into(),
    ] {
        let resp = p.remove(&p.owner, &mid).await;
        assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
    }
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tuples WHERE id = $1")
        .bind(other_tuple)
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "다른 프로젝트의 tuple은 지우지 않음");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule4_admin_cannot_change_or_remove_admin_or_owner() {
    let p = setup().await;
    let a1 = login(&p.app, "a1").await;
    let _a2 = login(&p.app, "a2").await;
    p.grant_project("a1", "admin").await;
    p.grant_project("a2", "admin").await;

    assert_api_error(
        &p.invite(&a1, "a2@example.com", "editor", "project", "")
            .await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    assert_api_error(
        &p.remove(&a1, &p.tuple_id("a2").await).await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    // 4번이 5번(owner 409)보다 먼저
    assert_api_error(
        &p.remove(&a1, &p.tuple_id("owner").await).await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    assert_api_error(
        &p.invite(&a1, OWNER_EMAIL, "viewer", "project", "").await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );

    // owner는 admin의 역할을 바꿀 수 있다.
    let resp = p
        .invite(&p.owner, "a2@example.com", "editor", "project", "")
        .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule5_owner_tuple_cannot_be_changed_or_removed() {
    let p = setup().await;
    let owner_tuple = p.tuple_id("owner").await;

    let removed = p.remove(&p.owner, &owner_tuple).await;
    assert_api_error(&removed, StatusCode::CONFLICT, "OWNER_REQUIRED");
    assert_eq!(removed.json()["message"], "소유자는 1명 이상이어야 합니다");

    let changed = p
        .invite(&p.owner, OWNER_EMAIL, "admin", "project", "")
        .await;
    assert_api_error(&changed, StatusCode::CONFLICT, "OWNER_REQUIRED");
    assert_eq!(owner_count(&p.app, p.uid("owner").await).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule6_owner_role_request_returns_400() {
    let p = setup().await;
    let _leo = login(&p.app, "leo").await;
    let resp = p
        .invite(&p.owner, "leo@example.com", "owner", "project", "")
        .await;
    assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    assert_eq!(owner_count(&p.app, p.uid("leo").await).await, 0);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule7_admin_cannot_grant_admin() {
    let p = setup().await;
    let a1 = login(&p.app, "a1").await;
    p.grant_project("a1", "admin").await;
    let _mia = login(&p.app, "mia").await;

    assert_api_error(
        &p.invite(&a1, "mia@example.com", "admin", "project", "")
            .await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    // admin도 editor·viewer 초대와 목록은 된다.
    let ok = p
        .invite(&a1, "mia@example.com", "editor", "project", "")
        .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{}", ok.text());
    let list = p.members(&a1).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    assert_eq!(row(&list.json(), "a1@example.com")["isMe"], true);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule8_folder_or_doc_target_with_owner_or_admin_returns_400() {
    let p = setup().await;
    let _nina = login(&p.app, "nina").await;
    for (role, ty, path) in [
        ("admin", "folder", "결제"),
        ("admin", "doc", "결제/환불.md"),
        ("owner", "folder", "결제"),
    ] {
        let resp = p.invite(&p.owner, "nina@example.com", role, ty, path).await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "{role} {ty} {path}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rule9_target_path_missing_in_head_returns_404() {
    let p = setup().await;
    let _oscar = login(&p.app, "oscar").await;
    for (ty, path) in [("folder", "없는폴더"), ("doc", "결제/없음.md")] {
        let resp = p
            .invite(&p.owner, "oscar@example.com", "viewer", ty, path)
            .await;
        assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
    }
    for (ty, path) in [("folder", "결제"), ("doc", "수업/안내.md")] {
        let resp = p
            .invite(&p.owner, "oscar@example.com", "viewer", ty, path)
            .await;
        assert_eq!(
            resp.status,
            StatusCode::CREATED,
            "{ty} {path}: {}",
            resp.text()
        );
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_invalid_email_role_or_target_returns_400() {
    let p = setup().await;
    let long = format!("{}@example.com", "a".repeat(250));
    let cases: Vec<(&str, &str, &str, &str)> = vec![
        ("no-at-sign", "viewer", "project", ""),
        ("", "viewer", "project", ""),
        ("   ", "viewer", "project", ""),
        (long.as_str(), "viewer", "project", ""),
        ("p@example.com", "root", "project", ""),
        ("p@example.com", "viewer", "repo", ""),
    ];
    for (email, role, ty, path) in cases {
        let resp = p.invite(&p.owner, email, role, ty, path).await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "{email} {role} {ty}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }
}

// --- 제거 (AC-15) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_removing_last_tuple_returns_200_and_next_request_404() {
    let p = setup().await;
    let pat = login(&p.app, "pat").await;
    let invited = p
        .invite(&p.owner, "pat@example.com", "editor", "project", "")
        .await;
    assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.text());
    let member_id = row(&invited.json(), "pat@example.com")["id"]
        .as_str()
        .expect("Member.id는 문자열")
        .to_string();
    assert_eq!(p.access(&pat).await.status, StatusCode::OK);

    let removed = p.remove(&p.owner, &member_id).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text());
    let list = removed.json();
    assert!(list.is_array(), "{list}");
    assert!(!has_row(&list, "pat@example.com"), "{list}");
    assert!(has_row(&list, OWNER_EMAIL), "{list}");

    for ep in ["access", "pack", "files"] {
        let resp = get_as(&p.app, &format!("/api/projects/{}/{ep}", p.id), &pat).await;
        assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
    }
    let projects = get_as(&p.app, "/api/projects", &pat).await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.text());
    assert_eq!(projects.json(), json!([]));
}

// --- 판정 순서 1·2는 본문 형식 검사보다 먼저 ---

async fn raw_invite(p: &Proj, token: &str, content_type: &str, body: &str) -> Resp {
    send(
        &p.app.router,
        bearer(
            Method::POST,
            &format!("/api/projects/{}/members", p.id),
            token,
        )
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body.to_string()))
        .unwrap(),
    )
    .await
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_rules_1_and_2_come_before_body_format_400() {
    let p = setup().await;
    let henry = login(&p.app, "henry").await;
    let ivy = login(&p.app, "ivy").await;
    p.grant_project("ivy", "editor").await;
    let bad_bodies = [
        ("application/json", "{bad"),
        ("application/json", "{}"),
        ("text/plain", r#"{"email":"a@example.com"}"#),
    ];
    for (ct, body) in bad_bodies {
        let resp = raw_invite(&p, &henry, ct, body).await;
        assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
        let resp = raw_invite(&p, &ivy, ct, body).await;
        assert_api_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
        let resp = raw_invite(&p, &p.owner, ct, body).await;
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }
}

// --- 계약 사례: 폴더 대상 초대 본문 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct06_contract_folder_invite_body_returns_201_and_bad_email_matches_error_case() {
    let p = setup().await;
    let body = include_str!("../../contract/http/members_invite_folder.json");
    let request: Value = serde_json::from_str(body).unwrap();

    let resp = raw_invite(&p, &p.owner, "application/json", body).await;

    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let email = request["email"].as_str().unwrap();
    let invited = row(&resp.json(), email).clone();
    assert_same_shape(&invited, &contract_member(1));
    assert_eq!(invited["role"], request["role"]);
    assert_eq!(invited["target"], request["target"]);

    let mut bad = request.clone();
    bad["email"] = json!("no-at-sign");
    let resp = raw_invite(&p, &p.owner, "application/json", &bad.to_string()).await;
    let expected: Value =
        serde_json::from_str(include_str!("../../contract/http/error_bad_request.json")).unwrap();
    assert_api_error(
        &resp,
        StatusCode::BAD_REQUEST,
        expected["code"].as_str().unwrap(),
    );
}
