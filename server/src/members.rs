//! `/api/projects/{id}/members*` 끝점과 멤버 규칙(판정 순서 1~9).

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use spec_core::access::{ObjectType, Role};
use spec_core::relpath::RelPath;
use sqlx::PgPool;

use crate::AppState;
use crate::error::{ApiError, ErrorCode, JsonBody};
use crate::projects::{Membership, membership, repo_dir};
use crate::session::CurrentUser;
use crate::store;

const MAX_EMAIL_LEN: usize = 254;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/members", get(list).post(upsert))
        .route("/projects/{id}/members/{member_id}", delete(remove))
}

#[derive(Serialize)]
struct Target {
    #[serde(rename = "type")]
    object_type: String,
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    id: String,
    email: String,
    name: Option<String>,
    role: String,
    target: Target,
    pending: bool,
    is_me: bool,
}

type MemberRow = (
    i64,
    String,
    Option<String>,
    String,
    String,
    String,
    Option<i64>,
);

async fn members_of(pool: &PgPool, project_id: &str, me: i64) -> Result<Vec<Member>, ApiError> {
    let rows: Vec<MemberRow> = sqlx::query_as(
        "SELECT t.id, COALESCE(u.email, t.subject_email), u.name, t.relation, \
                t.object_type, t.object_path, t.subject_user_id \
         FROM tuples t LEFT JOIN users u ON u.id = t.subject_user_id \
         WHERE t.project_id = $1 ORDER BY t.id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, email, name, relation, object_type, path, user)| Member {
                id: id.to_string(),
                email,
                name,
                role: relation,
                target: Target { object_type, path },
                pending: user.is_none(),
                is_me: user == Some(me),
            },
        )
        .collect())
}

fn rule_error(err: RuleError) -> ApiError {
    match err {
        RuleError::NotFound => ApiError::new(ErrorCode::NotFound),
        RuleError::Forbidden => ApiError::new(ErrorCode::Forbidden),
        RuleError::OwnerRequired => ApiError::new(ErrorCode::OwnerRequired),
        RuleError::BadRequest => ApiError::new(ErrorCode::BadRequest),
    }
}

fn requester_facts(me: Option<&Membership>) -> RuleFacts {
    RuleFacts {
        requester_is_member: me.is_some(),
        requester_role: me.and_then(|m| m.role),
        member_in_project: true,
        subject_role: None,
        touches_owner_tuple: false,
        requested_role: None,
        target_type: ObjectType::Project,
        target_exists: true,
    }
}

/// GET → 200 `Member[]` / 403 / 404.
async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<Member>>, ApiError> {
    let me = membership(&state.pool, &id, user.user_id).await?;
    check_rules(&requester_facts(me.as_ref())).map_err(rule_error)?;
    Ok(Json(members_of(&state.pool, &id, user.user_id).await?))
}

#[derive(Deserialize)]
struct TargetIn {
    #[serde(rename = "type")]
    object_type: String,
    path: String,
}

#[derive(Deserialize)]
struct UpsertBody {
    email: String,
    role: String,
    target: TargetIn,
}

/// tuple의 subject: 가입한 사람 또는 초대 대기 이메일.
enum Subject {
    User(i64),
    Email(String),
}

fn normalize_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_lowercase();
    (!email.is_empty() && email.len() <= MAX_EMAIL_LEN && email.contains('@')).then_some(email)
}

fn parse_object_type(s: &str) -> Option<ObjectType> {
    match s {
        "project" => Some(ObjectType::Project),
        "folder" => Some(ObjectType::Folder),
        "doc" => Some(ObjectType::Doc),
        _ => None,
    }
}

fn object_type_str(t: ObjectType) -> &'static str {
    match t {
        ObjectType::Project => "project",
        ObjectType::Folder => "folder",
        ObjectType::Doc => "doc",
    }
}

fn valid_target_path(t: ObjectType, path: &str) -> bool {
    match t {
        ObjectType::Project => path.is_empty(),
        _ => RelPath::parse_non_empty(path).is_ok(),
    }
}

// Why: 같은 이메일의 users 행이 여러 개면 누구인지 정할 수 없으므로 이메일 tuple로 두고 로그인 때 적용한다.
// access key의 내부 사용자(kind 'key')는 초대 대상이 아니다.
async fn subject_for(pool: &PgPool, email: &str) -> Result<Subject, ApiError> {
    let rows: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM users WHERE email = $1 AND kind = 'google' LIMIT 2")
            .bind(email)
            .fetch_all(pool)
            .await?;
    Ok(match rows.as_slice() {
        [(id,)] => Subject::User(*id),
        _ => Subject::Email(email.to_string()),
    })
}

/// subject의 tuple 1개(대상 지정)의 relation.
async fn subject_relation(
    pool: &PgPool,
    project_id: &str,
    subject: &Subject,
    object_type: &str,
    path: &str,
) -> Result<Option<String>, ApiError> {
    let row: Option<(String,)> = match subject {
        Subject::User(uid) => {
            sqlx::query_as(
                "SELECT relation FROM tuples WHERE project_id = $1 AND object_type = $2 \
                 AND object_path = $3 AND subject_user_id = $4",
            )
            .bind(project_id)
            .bind(object_type)
            .bind(path)
            .bind(uid)
            .fetch_optional(pool)
            .await?
        }
        Subject::Email(email) => {
            sqlx::query_as(
                "SELECT relation FROM tuples WHERE project_id = $1 AND object_type = $2 \
                 AND object_path = $3 AND subject_email = $4",
            )
            .bind(project_id)
            .bind(object_type)
            .bind(path)
            .bind(email)
            .fetch_optional(pool)
            .await?
        }
    };
    Ok(row.map(|(r,)| r))
}

async fn subject_project_role(
    pool: &PgPool,
    project_id: &str,
    subject: &Subject,
) -> Result<Option<Role>, ApiError> {
    Ok(subject_relation(pool, project_id, subject, "project", "")
        .await?
        .and_then(|r| Role::parse(&r)))
}

/// 새로 넣었으면 `Some(true)`, 바꿨으면 `Some(false)`, owner tuple이라 바꾸지 않았으면 `None`.
async fn upsert_tuple(
    pool: &PgPool,
    project_id: &str,
    subject: &Subject,
    object_type: &str,
    path: &str,
    relation: &str,
) -> Result<Option<bool>, ApiError> {
    let row: Option<(bool,)> = match subject {
        Subject::User(uid) => sqlx::query_as(
            "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_user_id) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (project_id, object_type, object_path, subject_user_id) \
                   WHERE subject_user_id IS NOT NULL \
                 DO UPDATE SET relation = EXCLUDED.relation WHERE tuples.relation <> 'owner' \
                 RETURNING (xmax = 0)",
        )
        .bind(project_id)
        .bind(object_type)
        .bind(path)
        .bind(relation)
        .bind(uid)
        .fetch_optional(pool)
        .await?,
        Subject::Email(email) => sqlx::query_as(
            "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_email) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (project_id, object_type, object_path, subject_email) \
                   WHERE subject_email IS NOT NULL \
                 DO UPDATE SET relation = EXCLUDED.relation WHERE tuples.relation <> 'owner' \
                 RETURNING (xmax = 0)",
        )
        .bind(project_id)
        .bind(object_type)
        .bind(path)
        .bind(relation)
        .bind(email)
        .fetch_optional(pool)
        .await?,
    };
    Ok(row.map(|(inserted,)| inserted))
}

/// POST `{email, role, target:{type,path}}` → 201 새로 / 200 변경, 본문 `Member[]` / 400 / 403 / 404 / 409.
async fn upsert(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<UpsertBody>, ApiError>,
) -> Result<Response, ApiError> {
    let pool = &state.pool;
    let me = membership(pool, &id, user.user_id).await?;
    // Why: 판정 순서 1(404)·2(403)가 본문 형식 오류(400)보다 먼저다. 본문 거부도 이 뒤에 돌려준다.
    check_rules(&requester_facts(me.as_ref())).map_err(rule_error)?;
    let JsonBody(body) = body?;

    let bad = || ApiError::new(ErrorCode::BadRequest);
    let email = normalize_email(&body.email).ok_or_else(bad)?;
    let role = Role::parse(&body.role).ok_or_else(bad)?;
    let target_type = parse_object_type(&body.target.object_type).ok_or_else(bad)?;
    let path = body.target.path;
    if !valid_target_path(target_type, &path) {
        return Err(bad());
    }
    let type_str = object_type_str(target_type);

    let mut facts = requester_facts(me.as_ref());
    facts.requested_role = Some(role);
    facts.target_type = target_type;
    let subject = if facts.requester_is_member {
        let subject = subject_for(pool, &email).await?;
        facts.subject_role = subject_project_role(pool, &id, &subject).await?;
        facts.touches_owner_tuple = subject_relation(pool, &id, &subject, type_str, &path)
            .await?
            .is_some_and(|r| r == Role::Owner.as_str());
        Some(subject)
    } else {
        None
    };
    check_rules(&facts).map_err(rule_error)?;
    let Some(subject) = subject else {
        return Err(ApiError::new(ErrorCode::NotFound));
    };
    if target_type != ObjectType::Project {
        let dir = repo_dir(&state.config, &id);
        let want_dir = target_type == ObjectType::Folder;
        let lookup = path.clone();
        let exists =
            tokio::task::spawn_blocking(move || store::target_exists(&dir, &lookup, want_dir))
                .await
                .map_err(|e| {
                    eprintln!("대상 경로 확인 실패: {e}");
                    ApiError::new(ErrorCode::Unavailable)
                })?
                .map_err(|e| {
                    eprintln!("대상 경로 확인 실패: {e:?}");
                    ApiError::new(ErrorCode::Unavailable)
                })?;
        facts.target_exists = exists;
        check_rules(&facts).map_err(rule_error)?;
    }

    let status = match upsert_tuple(pool, &id, &subject, type_str, &path, role.as_str()).await? {
        Some(true) => StatusCode::CREATED,
        Some(false) => StatusCode::OK,
        None => return Err(ApiError::new(ErrorCode::OwnerRequired)),
    };
    state.hub.recheck_project(&id);
    let list = members_of(pool, &id, user.user_id).await?;
    Ok((status, Json(list)).into_response())
}

/// DELETE → 200 `Member[]` / 403 / 404 / 409. memberId 파싱 실패도 404.
async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath((id, member_id)): UrlPath<(String, String)>,
) -> Result<Json<Vec<Member>>, ApiError> {
    let pool = &state.pool;
    let me = membership(pool, &id, user.user_id).await?;
    let mut facts = requester_facts(me.as_ref());
    let tuple_id = member_id.parse::<i64>().ok();
    let row: Option<(String, String, Option<i64>, Option<String>)> = match (&me, tuple_id) {
        (Some(_), Some(tid)) => {
            sqlx::query_as(
                "SELECT relation, object_type, subject_user_id, subject_email FROM tuples \
                 WHERE id = $1 AND project_id = $2",
            )
            .bind(tid)
            .bind(&id)
            .fetch_optional(pool)
            .await?
        }
        _ => None,
    };
    facts.member_in_project = row.is_some();
    if let Some((relation, object_type, uid, email)) = &row {
        let subject = match (uid, email) {
            (Some(uid), _) => Subject::User(*uid),
            (None, Some(email)) => Subject::Email(email.clone()),
            (None, None) => return Err(ApiError::new(ErrorCode::NotFound)),
        };
        facts.subject_role = subject_project_role(pool, &id, &subject).await?;
        facts.touches_owner_tuple = relation == Role::Owner.as_str();
        facts.target_type = parse_object_type(object_type).unwrap_or(ObjectType::Project);
    }
    check_rules(&facts).map_err(rule_error)?;
    let Some(tid) = tuple_id else {
        return Err(ApiError::new(ErrorCode::NotFound));
    };
    sqlx::query("DELETE FROM tuples WHERE id = $1 AND project_id = $2 AND relation <> 'owner'")
        .bind(tid)
        .bind(&id)
        .execute(pool)
        .await?;
    state.hub.recheck_project(&id);
    Ok(Json(members_of(pool, &id, user.user_id).await?))
}

/// 멤버 규칙 위반. 응답: NotFound 404, Forbidden 403, OwnerRequired 409 `OWNER_REQUIRED`, BadRequest 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleError {
    NotFound,
    Forbidden,
    OwnerRequired,
    BadRequest,
}

/// 판정에 필요한 사실. 핸들러가 DB·HEAD 트리에서 읽어 채운다.
#[derive(Debug, Clone, Copy)]
pub struct RuleFacts {
    /// 1. 요청자의 tuple이 이 프로젝트에 1개 이상 있다.
    pub requester_is_member: bool,
    /// 2·4·7. 요청자의 project 관계(없으면 None).
    pub requester_role: Option<Role>,
    /// 3. DELETE의 memberId가 이 프로젝트의 tuple이다(POST·GET은 true).
    pub member_in_project: bool,
    /// 4. 대상 사람의 project 관계(없으면 None).
    pub subject_role: Option<Role>,
    /// 5. 바꾸거나 지울 tuple이 owner tuple이다.
    pub touches_owner_tuple: bool,
    /// 6·7·8. 요청한 역할(DELETE·GET은 None).
    pub requested_role: Option<Role>,
    /// 8·9. 대상 종류.
    pub target_type: ObjectType,
    /// 9. 대상 경로가 HEAD 트리에 있다(project 대상은 true).
    pub target_exists: bool,
}

/// Plan "멤버 규칙 (판정 순서)" 1~9를 순서대로 적용한다.
pub fn check_rules(facts: &RuleFacts) -> Result<(), RuleError> {
    let admin_requester = facts.requester_role == Some(Role::Admin);
    if !facts.requester_is_member {
        return Err(RuleError::NotFound);
    }
    if facts.requester_role < Some(Role::Admin) {
        return Err(RuleError::Forbidden);
    }
    if !facts.member_in_project {
        return Err(RuleError::NotFound);
    }
    if admin_requester && matches!(facts.subject_role, Some(Role::Owner | Role::Admin)) {
        return Err(RuleError::Forbidden);
    }
    if facts.touches_owner_tuple {
        return Err(RuleError::OwnerRequired);
    }
    if facts.requested_role == Some(Role::Owner) {
        return Err(RuleError::BadRequest);
    }
    if admin_requester && facts.requested_role == Some(Role::Admin) {
        return Err(RuleError::Forbidden);
    }
    if facts.target_type != ObjectType::Project
        && matches!(facts.requested_role, Some(Role::Owner | Role::Admin))
    {
        return Err(RuleError::BadRequest);
    }
    if !facts.target_exists {
        return Err(RuleError::NotFound);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 근거: Plan "멤버 규칙 (판정 순서)" 1~9, CT-06 (EC-04, EC-06)
    fn ok_facts() -> RuleFacts {
        RuleFacts {
            requester_is_member: true,
            requester_role: Some(Role::Owner),
            member_in_project: true,
            subject_role: None,
            touches_owner_tuple: false,
            requested_role: Some(Role::Editor),
            target_type: ObjectType::Project,
            target_exists: true,
        }
    }

    #[test]
    fn ct06_rules_allow_valid_requests() {
        assert_eq!(check_rules(&ok_facts()), Ok(()));
        let admin_invites_editor = RuleFacts {
            requester_role: Some(Role::Admin),
            ..ok_facts()
        };
        assert_eq!(check_rules(&admin_invites_editor), Ok(()));
        let owner_grants_admin = RuleFacts {
            requested_role: Some(Role::Admin),
            ..ok_facts()
        };
        assert_eq!(check_rules(&owner_grants_admin), Ok(()));
        let admin_removes_editor = RuleFacts {
            requester_role: Some(Role::Admin),
            subject_role: Some(Role::Editor),
            requested_role: None,
            ..ok_facts()
        };
        assert_eq!(check_rules(&admin_removes_editor), Ok(()));
        let folder_viewer = RuleFacts {
            requested_role: Some(Role::Viewer),
            target_type: ObjectType::Folder,
            ..ok_facts()
        };
        assert_eq!(check_rules(&folder_viewer), Ok(()));
    }

    #[test]
    fn ct06_rule1_no_tuple_is_not_found_before_everything() {
        let f = RuleFacts {
            requester_is_member: false,
            requester_role: None,
            member_in_project: false,
            touches_owner_tuple: true,
            requested_role: Some(Role::Owner),
            target_exists: false,
            ..ok_facts()
        };
        assert_eq!(check_rules(&f), Err(RuleError::NotFound));
    }

    #[test]
    fn ct06_rule2_role_below_admin_is_forbidden_before_member_lookup() {
        for role in [None, Some(Role::Viewer), Some(Role::Editor)] {
            let f = RuleFacts {
                requester_role: role,
                member_in_project: false,
                ..ok_facts()
            };
            assert_eq!(check_rules(&f), Err(RuleError::Forbidden), "{role:?}");
        }
    }

    #[test]
    fn ct06_rule3_member_of_other_project_is_not_found_before_rule4() {
        let f = RuleFacts {
            requester_role: Some(Role::Admin),
            member_in_project: false,
            subject_role: Some(Role::Owner),
            ..ok_facts()
        };
        assert_eq!(check_rules(&f), Err(RuleError::NotFound));
    }

    #[test]
    fn ct06_rule4_admin_cannot_touch_owner_or_admin_before_rule5() {
        let admin_on_admin = RuleFacts {
            requester_role: Some(Role::Admin),
            subject_role: Some(Role::Admin),
            ..ok_facts()
        };
        assert_eq!(check_rules(&admin_on_admin), Err(RuleError::Forbidden));
        let admin_removes_owner = RuleFacts {
            requester_role: Some(Role::Admin),
            subject_role: Some(Role::Owner),
            touches_owner_tuple: true,
            requested_role: None,
            ..ok_facts()
        };
        assert_eq!(check_rules(&admin_removes_owner), Err(RuleError::Forbidden));
    }

    #[test]
    fn ct06_rule5_owner_tuple_change_is_owner_required_before_rule6() {
        let change_to_owner = RuleFacts {
            subject_role: Some(Role::Owner),
            touches_owner_tuple: true,
            requested_role: Some(Role::Owner),
            ..ok_facts()
        };
        assert_eq!(check_rules(&change_to_owner), Err(RuleError::OwnerRequired));
        let remove_owner = RuleFacts {
            subject_role: Some(Role::Owner),
            touches_owner_tuple: true,
            requested_role: None,
            ..ok_facts()
        };
        assert_eq!(check_rules(&remove_owner), Err(RuleError::OwnerRequired));
    }

    #[test]
    fn ct06_rule6_owner_role_request_is_bad_request_before_rule7() {
        let f = RuleFacts {
            requester_role: Some(Role::Admin),
            requested_role: Some(Role::Owner),
            ..ok_facts()
        };
        assert_eq!(check_rules(&f), Err(RuleError::BadRequest));
    }

    #[test]
    fn ct06_rule7_admin_granting_admin_is_forbidden_before_rule8() {
        let f = RuleFacts {
            requester_role: Some(Role::Admin),
            requested_role: Some(Role::Admin),
            target_type: ObjectType::Folder,
            target_exists: false,
            ..ok_facts()
        };
        assert_eq!(check_rules(&f), Err(RuleError::Forbidden));
    }

    #[test]
    fn ct06_rule8_admin_on_folder_or_doc_is_bad_request_before_rule9() {
        for t in [ObjectType::Folder, ObjectType::Doc] {
            let f = RuleFacts {
                requested_role: Some(Role::Admin),
                target_type: t,
                target_exists: false,
                ..ok_facts()
            };
            assert_eq!(check_rules(&f), Err(RuleError::BadRequest), "{t:?}");
        }
    }

    #[test]
    fn ct06_rule9_missing_target_path_is_not_found() {
        let f = RuleFacts {
            requested_role: Some(Role::Viewer),
            target_type: ObjectType::Doc,
            target_exists: false,
            ..ok_facts()
        };
        assert_eq!(check_rules(&f), Err(RuleError::NotFound));
    }
}
