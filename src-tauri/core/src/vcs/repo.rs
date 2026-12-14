use std::ffi::OsStr;
use std::path::Path;

use git2::{Commit, ErrorCode as GitErrorCode, Index, IndexAddOption, Oid, Repository, RepositoryInitOptions, RepositoryOpenFlags, Signature};

use crate::author::Author;
use crate::error::{AppError, Result};

pub const DEFAULT_BRANCH: &str = "main";

pub fn init_repo(root: &Path) -> Result<Repository> {
    let mut opts = RepositoryInitOptions::new();
    // Why: PC의 템플릿 폴더나 init.defaultBranch 설정이 새 프로젝트를 바꾸지 않게 한다.
    opts.initial_head(DEFAULT_BRANCH).external_template(false);
    Ok(Repository::init_opts(root, &opts)?)
}

pub fn open_repo(root: &Path) -> Result<Repository> {
    // Why: 상위 폴더의 다른 저장소를 이 프로젝트의 저장소로 잘못 쓰지 않는다.
    let repo = Repository::open_ext(root, RepositoryOpenFlags::NO_SEARCH, &[] as &[&OsStr])
        .map_err(|e| AppError::config_invalid(format!("Git 저장소를 열 수 없습니다 ({})", e.message())))?;
    if repo.workdir().is_none() {
        return Err(AppError::config_invalid("작업 폴더가 없는 Git 저장소입니다"));
    }
    Ok(repo)
}

// Why: index 파일은 commit 직전에만 쓴다. 변경이 없거나 작성자가 없으면 디스크의 index를 바꾸지 않는다.
pub fn stage_all(repo: &Repository) -> Result<(Index, Oid)> {
    let mut index = repo.index()?;
    index.add_all(["*"], IndexAddOption::DEFAULT, None)?;
    index.update_all(["*"], None)?;
    let tree_id = index.write_tree()?;
    Ok((index, tree_id))
}

pub fn head_commit(repo: &Repository) -> Result<Option<Commit<'_>>> {
    match repo.head() {
        Ok(head) => Ok(Some(head.peel_to_commit()?)),
        Err(e) if matches!(e.code(), GitErrorCode::UnbornBranch | GitErrorCode::NotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn commit_index(
    repo: &Repository,
    index: &mut Index,
    tree_id: Oid,
    parent: Option<&Commit<'_>>,
    author: &Author,
    message: &str,
) -> Result<Oid> {
    let sig = Signature::now(&author.name, &author.email)?;
    let tree = repo.find_tree(tree_id)?;
    index.write()?;
    let parents: Vec<&Commit<'_>> = parent.into_iter().collect();
    Ok(repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)?)
}
