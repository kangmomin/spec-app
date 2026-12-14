use std::collections::BTreeSet;
use std::fs;

use git2::{Delta, DiffFile, DiffFindOptions, Oid, Repository, StatusOptions};
use serde::Serialize;

use super::repo;
use crate::author::Author;
use crate::docs::{frontmatter, is_doc_file_name};
use crate::error::{AppError, ErrorCode, Result};
use crate::project::ProjectCtx;
use crate::relpath::RelPath;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusInfo {
    pub changed_docs: Vec<String>,
    pub has_changes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordInfo {
    pub commit_id: String,
    pub file_count: usize,
}

// Why: 상태 범위 = commit 범위(작업 폴더 전체, .gitignore 제외)여야 "기록 안 한 변경"과 기록 결과가 맞는다.
pub fn get_status(ctx: &ProjectCtx) -> Result<StatusInfo> {
    let repo = repo::open_repo(ctx.root())?;
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .renames_head_to_index(true)
        .renames_index_to_workdir(true);
    let statuses = repo.statuses(Some(&mut opts))?;
    let docs_prefix = ctx.docs_repo_prefix();
    let mut changed_docs = BTreeSet::new();
    let mut has_changes = false;
    for entry in statuses.iter() {
        if entry.status().is_empty() || entry.status().is_ignored() {
            continue;
        }
        has_changes = true;
        let (delta, in_workdir) = match (entry.index_to_workdir(), entry.head_to_index()) {
            (Some(d), _) => (d, true),
            (None, Some(d)) => (d, false),
            (None, None) => continue,
        };
        let new_rel = file_path(delta.new_file());
        let new_doc = new_rel.as_deref().and_then(|p| doc_path(p, &docs_prefix));
        if let Some(doc) = &new_doc {
            changed_docs.insert(doc.clone());
        }
        if delta.status() != Delta::Renamed {
            continue;
        }
        let Some(old_doc) = file_path(delta.old_file()).and_then(|p| doc_path(&p, &docs_prefix)) else { continue };
        // Why: front matter 구조가 같은 다른 문서를 libgit2가 이름 변경으로 묶을 수 있다. id가 같아야 같은 문서(이름 변경 1건)이다.
        let old_id = blob_doc_id(&repo, delta.old_file().id());
        let new_id = match (in_workdir, &new_rel) {
            (true, Some(p)) => fs::read(ctx.root().join(p)).ok().and_then(|b| doc_id(&b)),
            _ => blob_doc_id(&repo, delta.new_file().id()),
        };
        if new_doc.is_none() || old_id.is_none() || old_id != new_id {
            changed_docs.insert(old_doc);
        }
    }
    Ok(StatusInfo { changed_docs: changed_docs.into_iter().collect(), has_changes })
}

fn file_path(file: DiffFile<'_>) -> Option<String> {
    std::str::from_utf8(file.path_bytes()?).ok().map(str::to_string)
}

fn doc_id(bytes: &[u8]) -> Option<String> {
    frontmatter::parse(bytes).ok().map(|p| p.meta.id)
}

fn blob_doc_id(repo: &Repository, oid: Oid) -> Option<String> {
    doc_id(repo.find_blob(oid).ok()?.content())
}

// Why: 트리에 보이는 문서와 같은 기준(문서 위치 아래, 숨은 요소 없음, .md)으로 센다.
fn doc_path(repo_path: &str, docs_prefix: &str) -> Option<String> {
    let rel = repo_path.strip_prefix(docs_prefix)?;
    let rel = RelPath::parse_non_empty(rel).ok()?;
    is_doc_file_name(rel.name()).then(|| rel.as_str().to_string())
}

pub fn record_changes(ctx: &ProjectCtx, reason: &str, author: Option<&Author>) -> Result<RecordInfo> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AppError::new(ErrorCode::ReasonEmpty, "변경 사유를 입력하십시오"));
    }
    let repo = repo::open_repo(ctx.root())?;
    let (mut index, tree_id) = repo::stage_all(&repo)?;
    let parent = repo::head_commit(&repo)?;
    let unchanged = match &parent {
        Some(p) => p.tree_id() == tree_id,
        None => repo.find_tree(tree_id)?.is_empty(),
    };
    if unchanged {
        return Err(AppError::new(ErrorCode::NoChanges, "기록할 변경이 없습니다"));
    }
    let author = author.ok_or_else(|| AppError::new(ErrorCode::AuthorMissing, "작성자 이름과 이메일을 입력하십시오"))?;
    let author = Author::normalized(&author.name, &author.email)?;
    let commit_id = repo::commit_index(&repo, &mut index, tree_id, parent.as_ref(), &author, reason)?;
    let old_tree = parent.as_ref().map(|p| p.tree()).transpose()?;
    let mut diff = repo.diff_tree_to_tree(old_tree.as_ref(), Some(&repo.find_tree(tree_id)?), None)?;
    // Why: 유사도 기준은 서로 다른 문서를 묶을 수 있어서, 내용이 같은 이동만 1건으로 센다.
    diff.find_similar(Some(DiffFindOptions::new().renames(true).exact_match_only(true)))?;
    Ok(RecordInfo { commit_id: commit_id.to_string(), file_count: diff.deltas().len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs;
    use crate::error::ErrorCode;
    use crate::project::open_project;
    use crate::testutil::{TestProject, commit_count, head_commit_info, new_project, path_str, test_author, write_doc_file};
    use std::fs;

    const BODY: &str = "# 수강권 관리 정책\n\n## 유예 기간\n수강 종료 후 7일간 유예 기간을 제공한다.\n\n## 환불\n결제 후 7일 안에 환불한다.\n\n## 연장\n연장은 1회만 할 수 있다.\n";

    fn record(t: &TestProject, reason: &str) -> RecordInfo {
        record_changes(&t.ctx, reason, Some(&test_author())).unwrap()
    }

    fn save(t: &TestProject, path: &str, body: &str) {
        let file = docs::read_doc(&t.ctx, path).unwrap();
        docs::write_doc(&t.ctx, path, &file.meta.unwrap(), body, &file.hash).unwrap();
    }

    fn status(t: &TestProject) -> StatusInfo {
        get_status(&t.ctx).unwrap()
    }

    fn base(t: &TestProject) {
        docs::create_folder(&t.ctx, "", "수강", "ENR").unwrap();
        docs::create_folder(&t.ctx, "", "결제", "PAY").unwrap();
        for title in ["a", "b", "c"] {
            let d = docs::create_doc(&t.ctx, "수강", title).unwrap();
            save(t, &d.path, BODY);
        }
        record(t, "기준");
    }

    #[test]
    fn ac08_status_is_clean_after_create_project_and_ignores_spec_files() {
        let t = new_project();
        fs::write(t.root().join(".spec/index.db"), "db").unwrap();
        fs::write(t.docs().join("a.md.spec-tmp"), "tmp").unwrap();

        assert_eq!(status(&t), StatusInfo { changed_docs: vec![], has_changes: false });
    }

    #[test]
    fn ac08_record_changes_commits_all_changes_with_reason() {
        let t = new_project();
        base(&t);
        let before = commit_count(t.root());
        docs::create_doc(&t.ctx, "수강", "d").unwrap();
        save(&t, "수강/a.md", &BODY.replace("7일간", "14일간"));
        docs::delete_entry(&t.ctx, "수강/b.md").unwrap();
        docs::move_doc(&t.ctx, "수강/c.md", "결제").unwrap();

        let info = record(&t, "유예 기간 14일로 변경");

        assert_eq!(commit_count(t.root()), before + 1);
        let head = head_commit_info(t.root());
        assert_eq!(head.message, "유예 기간 14일로 변경");
        assert_eq!(info.commit_id, git2::Repository::open(t.root()).unwrap().head().unwrap().target().unwrap().to_string());
        assert_eq!(
            head.changes,
            vec![
                "A docs/수강/d.md",
                "D docs/수강/b.md",
                "M .spec/config.json",
                "M docs/수강/a.md",
                "R docs/수강/c.md -> docs/결제/c.md",
            ]
        );
        assert_eq!(info.file_count, 5);
        assert_eq!(status(&t), StatusInfo { changed_docs: vec![], has_changes: false });
    }

    #[test]
    fn ac08_record_uses_trimmed_reason_as_message() {
        let t = new_project();
        docs::create_doc(&t.ctx, "", "개요").unwrap();

        record(&t, "  첫 문서 추가\n");

        assert_eq!(head_commit_info(t.root()).message, "첫 문서 추가");
    }

    #[test]
    fn ac08_status_lists_added_modified_and_deleted_docs() {
        let t = new_project();
        base(&t);
        docs::create_doc(&t.ctx, "수강", "새 문서").unwrap();
        save(&t, "수강/a.md", "바뀐 본문\n");
        docs::delete_entry(&t.ctx, "수강/b.md").unwrap();

        let s = status(&t);

        assert_eq!(s.changed_docs, ["수강/a.md", "수강/b.md", "수강/새 문서.md"]);
        assert!(s.has_changes);
    }

    #[test]
    fn ac08_status_counts_renamed_doc_once_with_new_path() {
        let t = new_project();
        base(&t);

        docs::rename_entry(&t.ctx, "수강/a.md", "a 정책").unwrap();
        docs::move_doc(&t.ctx, "수강/b.md", "결제").unwrap();

        assert_eq!(status(&t).changed_docs, ["결제/b.md", "수강/a 정책.md"]);
    }

    #[test]
    fn ac08_status_reports_non_doc_change_without_changed_docs() {
        let t = new_project();

        docs::create_folder(&t.ctx, "", "수강", "ENR").unwrap();

        assert_eq!(status(&t), StatusInfo { changed_docs: vec![], has_changes: true });
    }

    #[test]
    fn ac08_status_paths_are_relative_to_dot_docs_root() {
        let t = new_project();
        let cfg_path = t.root().join(".spec/config.json");
        let text = fs::read_to_string(&cfg_path).unwrap().replace("\"docsRoot\": \"docs\"", "\"docsRoot\": \".\"");
        fs::write(&cfg_path, text).unwrap();
        record(&t, "문서 위치 변경");
        let ctx = open_project(&path_str(t.root())).unwrap();
        write_doc_file(&t, "루트 문서.md", "---\nid: NSI-001\ntitle: 루트 문서\nstatus: draft\n---\n");

        let s = get_status(&ctx).unwrap();

        assert_eq!(s.changed_docs, ["docs/루트 문서.md"]);
    }

    #[test]
    fn ec04_record_without_changes_returns_no_changes() {
        let t = new_project();
        let before = commit_count(t.root());

        let err = record_changes(&t.ctx, "사유", Some(&test_author())).unwrap_err();

        assert_eq!(err.code, ErrorCode::NoChanges);
        assert_eq!(commit_count(t.root()), before);
    }

    #[test]
    fn ec05_record_with_blank_reason_returns_reason_empty() {
        let t = new_project();
        docs::create_doc(&t.ctx, "", "개요").unwrap();
        let before = commit_count(t.root());

        for reason in ["", "   ", "\n\t "] {
            let err = record_changes(&t.ctx, reason, Some(&test_author())).unwrap_err();
            assert_eq!(err.code, ErrorCode::ReasonEmpty, "{reason:?}");
        }

        assert_eq!(commit_count(t.root()), before);
        assert!(status(&t).has_changes);
    }

    #[test]
    fn ec21_record_without_author_returns_author_missing_and_keeps_changes() {
        let t = new_project();
        docs::create_doc(&t.ctx, "", "개요").unwrap();
        let before = commit_count(t.root());
        let status_before = status(&t);

        let err = record_changes(&t.ctx, "사유", None).unwrap_err();

        assert_eq!(err.code, ErrorCode::AuthorMissing);
        assert_eq!(commit_count(t.root()), before);
        assert_eq!(status(&t), status_before);
        record(&t, "사유");
        assert_eq!(commit_count(t.root()), before + 1);
    }

    #[test]
    fn ec21_record_with_invalid_author_returns_author_invalid() {
        let t = new_project();
        docs::create_doc(&t.ctx, "", "개요").unwrap();
        let before = commit_count(t.root());
        let bad = Author { name: "이름 <x>".into(), email: "x@example.com".into() };

        let err = record_changes(&t.ctx, "사유", Some(&bad)).unwrap_err();

        assert_eq!(err.code, ErrorCode::AuthorInvalid);
        assert_eq!(commit_count(t.root()), before);
    }

    #[test]
    fn ac08_record_commit_uses_given_author() {
        let t = new_project();
        docs::create_doc(&t.ctx, "", "개요").unwrap();
        let other = Author { name: "다른 작성자".into(), email: "other@example.com".into() };

        record_changes(&t.ctx, "사유", Some(&other)).unwrap();

        assert_eq!(head_commit_info(t.root()).author, other);
    }

    #[test]
    fn contract_status_and_record_info_serialize_camel_case() {
        assert_eq!(
            serde_json::to_value(StatusInfo { changed_docs: vec!["a.md".into()], has_changes: true }).unwrap(),
            serde_json::json!({ "changedDocs": ["a.md"], "hasChanges": true })
        );
        assert_eq!(
            serde_json::to_value(RecordInfo { commit_id: "abc".into(), file_count: 2 }).unwrap(),
            serde_json::json!({ "commitId": "abc", "fileCount": 2 })
        );
    }
}
