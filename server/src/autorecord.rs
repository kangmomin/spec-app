//! 자동 기록: 주기마다 오래 쉰 dirty 문서를 찾아 문서마다 commit 1개(작성자 = 마지막 편집자).
//! 변환·크기·용량 실패는 `record_error_at`을 남기고 한동안 다시 시도하지 않는다.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use spec_core::author::Author;
use tokio::task::JoinHandle;

use crate::AppState;
use crate::error::ApiError;
use crate::live::room::now_epoch;
use crate::manifest::{DocLookup, HeadIndex};
use crate::records::{
    Outcome, author_of, commit_files, mark_recorded_db, mark_recorded_mem, render_all, snapshot,
    users_by_id,
};
use crate::worktree::{WriteSession, after_commit};

/// 기록 실패 뒤 다시 시도하기까지의 시간.
pub const RETRY_AFTER_SECS: f64 = 30.0 * 60.0;

pub fn spawn(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let every = Duration::from_secs(state.config.auto_record_scan_secs.max(1));
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let cancel = state.hub.cancel_token();
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tick.tick() => {}
            }
            // Why: 변환기 문제로 실시간 편집을 끈 동안에는 그 변환기로 기록하지 않는다.
            if !state.config.live_enabled {
                continue;
            }
            if let Err(e) = scan(&state).await {
                eprintln!("자동 기록 검사 실패: {}", e.message);
            }
        }
    })
}

#[derive(Default)]
struct Candidate {
    last_edit_at: Option<f64>,
    record_error_at: Option<f64>,
}

type DirtyRow = (String, String, Option<f64>, Option<f64>);

async fn scan(state: &AppState) -> Result<(), ApiError> {
    let rows: Vec<DirtyRow> = sqlx::query_as(
        "SELECT project_id, doc_id, extract(epoch FROM last_edit_at)::float8, \
                extract(epoch FROM record_error_at)::float8 \
         FROM doc_states WHERE edit_seq > recorded_seq",
    )
    .fetch_all(&state.pool)
    .await?;
    let mut found: HashMap<(String, String), Candidate> = rows
        .into_iter()
        .map(|(p, d, last, err)| {
            (
                (p, d),
                Candidate {
                    last_edit_at: last,
                    record_error_at: err,
                },
            )
        })
        .collect();
    // Why: 메모리 방이 출처다. 아직 DB에 저장하지 않은 편집도 보고, 기록된 방은 뺀다.
    for r in state.hub.all_rooms() {
        let key = (r.project_id.clone(), r.doc_id.clone());
        let info = r.dirty_info();
        if info.edit_seq <= info.recorded_seq {
            found.remove(&key);
            continue;
        }
        if !found.contains_key(&key) {
            let err: Option<(Option<f64>,)> = sqlx::query_as(
                "SELECT extract(epoch FROM record_error_at)::float8 FROM doc_states \
                 WHERE project_id = $1 AND doc_id = $2",
            )
            .bind(&key.0)
            .bind(&key.1)
            .fetch_optional(&state.pool)
            .await?;
            found.insert(
                key.clone(),
                Candidate {
                    record_error_at: err.and_then(|(e,)| e),
                    ..Default::default()
                },
            );
        }
        if let Some(c) = found.get_mut(&key) {
            c.last_edit_at = info.last_edit_at;
        }
    }
    let now = now_epoch();
    let idle = state.config.auto_record_idle_secs as f64;
    let mut due: Vec<(String, String)> = found
        .into_iter()
        .filter(|(_, c)| c.last_edit_at.is_none_or(|t| now - t >= idle))
        .filter(|(_, c)| {
            c.record_error_at
                .is_none_or(|t| now - t >= RETRY_AFTER_SECS)
        })
        .map(|(k, _)| k)
        .collect();
    due.sort();
    let mut indexes: HashMap<String, Option<Arc<HeadIndex>>> = HashMap::new();
    for (project_id, doc_id) in due {
        if !indexes.contains_key(&project_id) {
            let index = state.heads.get(&state.config, &project_id).await.ok();
            indexes.insert(project_id.clone(), index);
        }
        // Why: id가 겹친 문서는 기록할 수 없다. 주기마다 쓰기 잠금을 잡지 않도록 잠금 전에 거른다.
        let duplicate = indexes[&project_id]
            .as_deref()
            .is_some_and(|i| matches!(i.doc(&doc_id), DocLookup::Duplicate(_)));
        if duplicate {
            continue;
        }
        if let Err(e) = record_one(state, &project_id, &doc_id).await {
            eprintln!("자동 기록 실패({project_id}/{doc_id}): {}", e.message);
        }
    }
    Ok(())
}

async fn set_record_error(state: &AppState, project_id: &str, doc_id: &str) {
    if let Err(e) = sqlx::query(
        "UPDATE doc_states SET record_error_at = now() WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(project_id)
    .bind(doc_id)
    .execute(&state.pool)
    .await
    {
        eprintln!("record_error_at 기록 실패: {e}");
    }
}

/// 문서 1개 자동 기록. 쓰기 잠금 아래에서 dirty·유휴를 다시 확인한다.
async fn record_one(state: &AppState, project_id: &str, doc_id: &str) -> Result<(), ApiError> {
    let mut session = WriteSession::begin(state, project_id).await?;
    let result = record_locked(state, &mut session, project_id, doc_id).await;
    match result {
        Ok(Step::Nothing) => session.finish_without_commit().await,
        Ok(Step::Deleted) => {
            session.finish_without_commit().await?;
            state.hub.doc_deleted(project_id, doc_id);
            Ok(())
        }
        Ok(Step::Failed) => {
            session.finish_without_commit().await?;
            set_record_error(state, project_id, doc_id).await;
            Ok(())
        }
        Ok(Step::NoChanges(seq)) => {
            session.finish_without_commit().await?;
            mark_recorded_mem(state, project_id, doc_id, seq);
            Ok(())
        }
        Ok(Step::Committed(seq)) => match session.finish(true).await {
            Ok(head) => {
                mark_recorded_mem(state, project_id, doc_id, seq);
                after_commit(state, project_id, head).await;
                Ok(())
            }
            Err(e) => {
                set_record_error(state, project_id, doc_id).await;
                Err(e)
            }
        },
        Err(e) => {
            session.abort().await;
            Err(e)
        }
    }
}

enum Step {
    Nothing,
    /// HEAD에 없는 문서의 상태 행을 지웠다.
    Deleted,
    Failed,
    NoChanges(i64),
    Committed(i64),
}

async fn record_locked(
    state: &AppState,
    session: &mut WriteSession,
    project_id: &str,
    doc_id: &str,
) -> Result<Step, ApiError> {
    let index = state.heads.get(&state.config, project_id).await?;
    let doc = match index.doc(doc_id) {
        DocLookup::Found(d) => d.clone(),
        DocLookup::Duplicate(_) => return Ok(Step::Nothing),
        // Why: HEAD에 없는 문서의 상태는 다시 쓸 곳이 없다(다른 경로로 지워진 문서).
        DocLookup::Missing => {
            sqlx::query("DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2")
                .bind(project_id)
                .bind(doc_id)
                .execute(&mut **session.tx())
                .await?;
            return Ok(Step::Deleted);
        }
    };
    let Some(snap) = snapshot(state, project_id, doc_id).await? else {
        return Ok(Step::Nothing);
    };
    let idle = state.config.auto_record_idle_secs as f64;
    let rested = snap.last_edit_at.is_none_or(|t| now_epoch() - t >= idle);
    if !snap.dirty() || !rested {
        return Ok(Step::Nothing);
    }
    let Some(last_editor) = snap.last_editor_id else {
        return Ok(Step::Failed);
    };
    let co_ids: Vec<i64> = snap
        .editors
        .iter()
        .filter(|(user, seq)| *user != last_editor && *seq > snap.recorded_seq)
        .map(|(user, _)| *user)
        .collect();
    let mut ids = co_ids.clone();
    ids.push(last_editor);
    let users = users_by_id(state, &ids).await?;
    let Some(author) = users
        .get(&last_editor)
        .and_then(|(name, email)| author_of(name, email).ok())
    else {
        return Ok(Step::Failed);
    };
    let co_authors: Vec<Author> = co_ids
        .iter()
        .filter_map(|id| users.get(id))
        .filter_map(|(name, email)| author_of(name, email).ok())
        .collect();
    let title = doc.title.clone();
    let snap_seq = snap.edit_seq;
    let (rendered, skipped) = render_all(state, project_id, vec![(doc, snap)]).await?;
    let Some(r) = rendered.into_iter().next() else {
        if let Some((path, why)) = skipped.first() {
            eprintln!("자동 기록 건너뜀({path}): {}", why.code());
        }
        return Ok(Step::Failed);
    };
    let mut message = format!("자동 기록: {title}");
    if !co_authors.is_empty() {
        message.push('\n');
        for a in co_authors {
            message.push_str(&format!("\nCo-authored-by: {} <{}>", a.name, a.email));
        }
    }
    let outcome = commit_files(session, vec![(r.path, r.bytes)], message, author).await?;
    mark_recorded_db(session.tx(), project_id, doc_id, snap_seq).await?;
    Ok(match outcome {
        Outcome::NoChanges => Step::NoChanges(snap_seq),
        Outcome::Committed(_) => Step::Committed(snap_seq),
    })
}
