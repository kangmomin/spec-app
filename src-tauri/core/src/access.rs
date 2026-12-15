//! 서버 프로젝트의 권한 판정(OpenFGA 형식의 부분 구현). 서버와 앱이 같은 함수를 쓴다.

use serde::{Deserialize, Serialize};

use crate::relpath::RelPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Editor,
    Admin,
    Owner,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Editor => "editor",
            Role::Admin => "admin",
            Role::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "viewer" => Some(Role::Viewer),
            "editor" => Some(Role::Editor),
            "admin" => Some(Role::Admin),
            "owner" => Some(Role::Owner),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectType {
    Project,
    Folder,
    Doc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    Viewer,
    Editor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    #[serde(rename = "type")]
    pub object_type: ObjectType,
    pub path: String,
    pub relation: Relation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    None,
    View,
    Edit,
}

fn relation_access(relation: Relation) -> Access {
    match relation {
        Relation::Viewer => Access::View,
        Relation::Editor => Access::Edit,
    }
}

fn role_access(role: Option<Role>) -> Access {
    match role {
        None => Access::None,
        Some(Role::Viewer) => Access::View,
        Some(_) => Access::Edit,
    }
}

// Why: 권한은 더하기만 한다. 프로젝트 역할과, 대상 자신·조상 폴더의 grant 중 가장 높은 것을 쓴다.
pub fn access(role: Option<Role>, grants: &[Grant], path: &str) -> Access {
    let Ok(target) = RelPath::parse(path) else {
        return Access::None;
    };
    let from_grants = grants
        .iter()
        .filter(|g| g.object_type != ObjectType::Project)
        .filter_map(|g| {
            let granted = RelPath::parse_non_empty(&g.path).ok()?;
            target.is_same_or_under(&granted).then(|| relation_access(g.relation))
        })
        .max()
        .unwrap_or(Access::None);
    role_access(role).max(from_grants)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        name: String,
        role: Option<Role>,
        grants: Vec<Grant>,
        path: String,
        expected: Access,
    }

    #[test]
    fn contract_access_cases_match_shared_table() {
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../../contract/access-cases.json")).unwrap();
        assert!(cases.len() >= 10);
        for c in cases {
            assert_eq!(access(c.role, &c.grants, &c.path), c.expected, "{}", c.name);
        }
    }

    #[test]
    fn contract_access_serializes_lowercase() {
        assert_eq!(serde_json::to_value(Access::Edit).unwrap(), serde_json::json!("edit"));
        assert_eq!(serde_json::to_value(Role::Owner).unwrap(), serde_json::json!("owner"));
        let g = Grant { object_type: ObjectType::Folder, path: "결제".into(), relation: Relation::Editor };
        assert_eq!(serde_json::to_value(g).unwrap(), serde_json::json!({"type":"folder","path":"결제","relation":"editor"}));
    }

    #[test]
    fn contract_role_parse_round_trips() {
        for r in [Role::Viewer, Role::Editor, Role::Admin, Role::Owner] {
            assert_eq!(Role::parse(r.as_str()), Some(r));
        }
        assert_eq!(Role::parse("root"), None);
    }
}
