//! `POST /api/projects/{id}/tree/ops`: 서버 작업 폴더에서 `spec_core` 트리 조작 + commit 1개 + tuple·공유 링크 경로 갱신.

use std::collections::HashSet;

use axum::extract::{Path as UrlPath, State};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use spec_core::access::{Access, Role, access};
use spec_core::author::Author;
use spec_core::docs::{create_doc, create_folder, delete_entry, move_doc, rename_entry};
use spec_core::relpath::RelPath;
use spec_core::vcs::record::record_changes;
use spec_core::{AppError, ErrorCode as CoreCode};
use sqlx::{Postgres, Transaction};

use crate::AppState;
use crate::error::{ApiError, ErrorCode, JsonBody, core_error, internal};
use crate::manifest::{EntryKind, HeadIndex};
use crate::projects::{Membership, member_or_404};
use crate::records::author_of;
use crate::session::CurrentUser;
use crate::worktree::{WriteSession, after_commit, detached};

pub fn routes() -> Router<AppState> {
    Router::new().route("/projects/{id}/tree/ops", post(tree_op))
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Op {
    CreateFolder {
        parent_path: String,
        name: String,
        prefix: String,
    },
    CreateDoc {
        folder_path: String,
        title: String,
    },
    Rename {
        path: String,
        new_name: String,
    },
    Move {
        path: String,
        target_folder_path: String,
    },
    Delete {
        path: String,
    },
}

#[derive(Serialize)]
pub(crate) struct OpResponse {
    head: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

/// git 조작 결과: 새 경로(문서 폴더 기준), 새 문서 id, commit 여부.
struct Done {
    path: String,
    id: Option<String>,
    committed: bool,
}

fn parent_of(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

fn display_name(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name)
}

fn allowed(m: &Membership, path: &str) -> Access {
    access(m.role, &m.grants, path)
}

/// 판정: 대상이 보이지 않으면 404, 대상·부모(·이동 대상 폴더) Edit가 없으면 403. 루트는 project 역할.
pub(crate) fn check(m: &Membership, op: &Op) -> Result<(), ApiError> {
    let not_found = || ApiError::new(ErrorCode::NotFound);
    let forbidden = || ApiError::new(ErrorCode::Forbidden);
    let need_edit = |paths: &[&str]| {
        if paths.iter().all(|p| allowed(m, p) >= Access::Edit) {
            Ok(())
        } else {
            Err(forbidden())
        }
    };
    let visible = |path: &str| {
        if path.is_empty() {
            m.role.is_some() || !m.grants.is_empty()
        } else {
            allowed(m, path) >= Access::View
        }
    };
    let valid = |path: &str, non_empty: bool| {
        let ok = if non_empty {
            RelPath::parse_non_empty(path).is_ok()
        } else {
            RelPath::parse(path).is_ok()
        };
        if ok {
            Ok(())
        } else {
            Err(ApiError::new(ErrorCode::BadRequest))
        }
    };
    match op {
        Op::CreateFolder {
            parent_path: dir, ..
        }
        | Op::CreateDoc {
            folder_path: dir, ..
        } => {
            valid(dir, false)?;
            if !visible(dir) {
                return Err(not_found());
            }
            if dir.is_empty() && m.role.is_none_or(|r| r < Role::Editor) {
                return Err(forbidden());
            }
            need_edit(&[dir])
        }
        Op::Rename { path, .. } | Op::Delete { path } => {
            valid(path, true)?;
            if !visible(path) {
                return Err(not_found());
            }
            need_edit(&[path, &parent_of(path)])
        }
        Op::Move {
            path,
            target_folder_path: target,
        } => {
            valid(path, true)?;
            valid(target, false)?;
            if !visible(path) || !visible(target) {
                return Err(not_found());
            }
            need_edit(&[path, &parent_of(path), target])
        }
    }
}

/// commit 메시지 1줄에 넣을 값. 줄바꿈·제어 문자는 공백으로 바꾼다.
fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

// Why: 이름에 줄바꿈이 있으면 `Co-authored-by:` 같은 trailer 줄을 commit 메시지에 끼워 넣을 수 있다.
fn message(op: &Op) -> String {
    match op {
        Op::CreateFolder { name, .. } => format!("만들기: {}", one_line(name)),
        Op::CreateDoc { title, .. } => format!("만들기: {}", one_line(title)),
        Op::Rename { path, new_name } => {
            format!(
                "이름 변경: {} → {}",
                one_line(display_name(path)),
                one_line(new_name)
            )
        }
        Op::Move {
            path,
            target_folder_path,
        } => {
            let to = if target_folder_path.is_empty() {
                "최상위"
            } else {
                target_folder_path.as_str()
            };
            format!("이동: {} → {}", one_line(path), one_line(to))
        }
        Op::Delete { path } => format!("삭제: {}", one_line(path)),
    }
}

/// 작업 폴더에서 조작 + commit(blocking).
fn run_git(
    ctx: &spec_core::project::ProjectCtx,
    op: &Op,
    msg: &str,
    author: &Author,
) -> Result<Done, AppError> {
    let (path, id) = match op {
        Op::CreateFolder {
            parent_path,
            name,
            prefix,
        } => (create_folder(ctx, parent_path, name, prefix)?.path, None),
        Op::CreateDoc { folder_path, title } => {
            let made = create_doc(ctx, folder_path, title)?;
            (made.path, Some(made.meta.id))
        }
        Op::Rename { path, new_name } => (rename_entry(ctx, path, new_name)?, None),
        Op::Move {
            path,
            target_folder_path,
        } => (move_doc(ctx, path, target_folder_path)?, None),
        Op::Delete { path } => {
            delete_entry(ctx, path)?;
            (path.clone(), None)
        }
    };
    match record_changes(ctx, msg, Some(author)) {
        Ok(_) => Ok(Done {
            path,
            id,
            committed: true,
        }),
        Err(e) if e.code == CoreCode::NoChanges => Ok(Done {
            path,
            id,
            committed: false,
        }),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy)]
enum PathTable {
    Tuples,
    Links,
}

const PATH_TABLES: [PathTable; 2] = [PathTable::Tuples, PathTable::Links];

// Why: LIKE를 쓰면 경로 안의 `_`·`%`가 와일드카드가 된다. 표 이름은 바인딩할 수 없어 SQL을 표마다 둔다.
const DELETE_TUPLES: &str = "DELETE FROM tuples WHERE project_id = $1 \
     AND object_type IN ('folder', 'doc') \
     AND (object_path = $2 OR left(object_path, length($2) + 1) = $2 || '/')";
const DELETE_LINKS: &str = "DELETE FROM links WHERE project_id = $1 \
     AND (object_path = $2 OR left(object_path, length($2) + 1) = $2 || '/')";
const MOVE_TUPLES: &str = "UPDATE tuples SET object_path = $3 || substr(object_path, length($2) + 1) \
     WHERE project_id = $1 AND object_type IN ('folder', 'doc') \
     AND (object_path = $2 OR left(object_path, length($2) + 1) = $2 || '/')";
const MOVE_LINKS: &str = "UPDATE links SET object_path = $3 || substr(object_path, length($2) + 1) \
     WHERE project_id = $1 \
     AND (object_path = $2 OR left(object_path, length($2) + 1) = $2 || '/')";

impl PathTable {
    fn delete_sql(self) -> &'static str {
        match self {
            Self::Tuples => DELETE_TUPLES,
            Self::Links => DELETE_LINKS,
        }
    }

    fn move_sql(self) -> &'static str {
        match self {
            Self::Tuples => MOVE_TUPLES,
            Self::Links => MOVE_LINKS,
        }
    }
}

async fn delete_paths(
    tx: &mut Transaction<'static, Postgres>,
    project_id: &str,
    path: &str,
) -> Result<(), sqlx::Error> {
    for table in PATH_TABLES {
        sqlx::query(table.delete_sql())
            .bind(project_id)
            .bind(path)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn move_paths(
    tx: &mut Transaction<'static, Postgres>,
    project_id: &str,
    old: &str,
    new: &str,
) -> Result<(), sqlx::Error> {
    delete_paths(tx, project_id, new).await?;
    for table in PATH_TABLES {
        sqlx::query(table.move_sql())
            .bind(project_id)
            .bind(old)
            .bind(new)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// 지울 경로와 그 아래 문서의 docId(HEAD 기준).
fn doc_ids_under(index: &HeadIndex, path: &str) -> Vec<String> {
    let prefix = format!("{path}/");
    let mut ids: HashSet<String> = HashSet::new();
    for e in &index.entries {
        if e.kind != EntryKind::Doc {
            continue;
        }
        let Some(rel) = crate::store::docs_relative(&e.path, &index.config.docs_root) else {
            continue;
        };
        if (rel == path || rel.starts_with(&prefix))
            && let Some(id) = &e.doc_id
        {
            ids.insert(id.clone());
        }
    }
    ids.into_iter().collect()
}

/// POST `{op, …}` → 200 `{head, path, id?}` / 400 / 403 / 404 / 409 / 409 `QUOTA` / 503.
async fn tree_op(
    State(state): State<AppState>,
    user: Result<CurrentUser, ApiError>,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<Op>, ApiError>,
) -> Result<Json<OpResponse>, ApiError> {
    if !state.config.live_enabled {
        return Err(ApiError::new(ErrorCode::Unavailable));
    }
    let user = user?;
    let m = member_or_404(&state, &id, user.user_id).await?;
    let JsonBody(op) = body?;
    check(&m, &op)?;
    let author = author_of(&user.name, &user.email)?;
    detached(tree_op_write(state, id, op, author))
        .await
        .map(Json)
}

/// 쓰기 잠금 아래의 트리 조작(요청과 떼어 실행된다).
pub(crate) async fn tree_op_write(
    state: AppState,
    id: String,
    op: Op,
    author: Author,
) -> Result<OpResponse, ApiError> {
    let mut session = WriteSession::begin(&state, &id).await?;
    let index = match state.heads.get(&state.config, &id).await {
        Ok(i) => i,
        Err(e) => {
            session.abort().await;
            return Err(e);
        }
    };
    let gone_ids = match &op {
        Op::Delete { path } => doc_ids_under(&index, path),
        _ => Vec::new(),
    };
    let msg = message(&op);
    let op = std::sync::Arc::new(op);
    let git_op = op.clone();
    let done = session
        .git(move |ctx| run_git(ctx, &git_op, &msg, &author).map_err(core_error))
        .await;
    let done = match done {
        Ok(d) => d,
        Err(e) => {
            session.abort().await;
            return Err(e);
        }
    };
    if !done.committed {
        let head = session.old_head();
        session.finish_without_commit().await?;
        return Ok(OpResponse {
            head: head.to_string(),
            path: done.path,
            id: done.id,
        });
    }

    let tx = session.tx();
    let db = async {
        match op.as_ref() {
            Op::CreateFolder { .. } | Op::CreateDoc { .. } => {
                delete_paths(tx, &id, &done.path).await
            }
            Op::Rename { path, .. } | Op::Move { path, .. } => {
                if path != &done.path {
                    move_paths(tx, &id, path, &done.path).await
                } else {
                    Ok(())
                }
            }
            Op::Delete { path } => {
                delete_paths(tx, &id, path).await?;
                sqlx::query("DELETE FROM doc_states WHERE project_id = $1 AND doc_id = ANY($2)")
                    .bind(&id)
                    .bind(&gone_ids)
                    .execute(&mut **tx)
                    .await
                    .map(|_| ())
            }
        }
    }
    .await;
    if let Err(e) = db {
        session.abort().await;
        return Err(internal("트리 조작 tuple·링크 갱신 실패", e));
    }

    let is_delete = matches!(op.as_ref(), Op::Delete { .. });
    let head = session.finish(!is_delete).await?;
    after_commit(&state, &id, head).await;
    Ok(OpResponse {
        head: head.to_string(),
        path: done.path,
        id: done.id,
    })
}

#[cfg(test)]
mod tests {
    use super::{Op, message};

    #[test]
    fn commit_message_is_one_line_without_injected_trailers() {
        let ops = [
            Op::CreateDoc {
                folder_path: "결제".into(),
                title: "제목\nCo-authored-by: 남 <x@example.com>".into(),
            },
            Op::CreateFolder {
                parent_path: String::new(),
                name: "폴더\r\n\n끝".into(),
                prefix: "ETC".into(),
            },
            Op::Rename {
                path: "결제/환불.md".into(),
                new_name: "새\n이름".into(),
            },
            Op::Move {
                path: "결제/환\n불.md".into(),
                target_folder_path: "수\t업".into(),
            },
            Op::Delete {
                path: "결제/\n환불.md".into(),
            },
        ];
        for op in &ops {
            let msg = message(op);
            assert!(!msg.contains(['\n', '\r', '\t']), "{msg:?}");
        }
        assert_eq!(
            message(&ops[0]),
            "만들기: 제목 Co-authored-by: 남 <x@example.com>"
        );
    }
}
