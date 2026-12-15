//! `/api/projects/{id}/members*` 끝점과 멤버 규칙(판정 순서 1~9).
//!
//! Phase 6.1(Red) 스텁: 라우트와 시그니처만 있다. 핸들러는 501을 돌려준다. 구현은 Phase 6.2.

use axum::Router;
use axum::body::Body;
use axum::extract::Path as UrlPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use spec_core::access::{ObjectType, Role};

use crate::AppState;
use crate::session::CurrentUser;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/members", get(list).post(upsert))
        .route("/projects/{id}/members/{member_id}", delete(remove))
}

fn not_implemented() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}

/// GET → 200 `Member[]` / 403 / 404.
async fn list(_user: CurrentUser, UrlPath(_id): UrlPath<String>) -> Response {
    not_implemented()
}

/// POST `{email, role, target:{type,path}}` → 201 새로 / 200 변경, 본문 `Member[]` / 400 / 403 / 404 / 409.
async fn upsert(_user: CurrentUser, UrlPath(_id): UrlPath<String>, _body: Body) -> Response {
    not_implemented()
}

/// DELETE → 200 `Member[]` / 403 / 404 / 409. memberId 파싱 실패도 404.
async fn remove(_user: CurrentUser, UrlPath((_id, _member_id)): UrlPath<(String, String)>) -> Response {
    not_implemented()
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
pub fn check_rules(_facts: &RuleFacts) -> Result<(), RuleError> {
    todo!("Phase 6.2: 멤버 규칙")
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
        let admin_invites_editor = RuleFacts { requester_role: Some(Role::Admin), ..ok_facts() };
        assert_eq!(check_rules(&admin_invites_editor), Ok(()));
        let owner_grants_admin = RuleFacts { requested_role: Some(Role::Admin), ..ok_facts() };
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
            let f = RuleFacts { requester_role: role, member_in_project: false, ..ok_facts() };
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
