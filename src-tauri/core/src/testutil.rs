use std::fs;
use std::path::Path;
use std::sync::Once;

use git2::{ConfigLevel, Repository};

use crate::author::{Author, AuthorSources};
use crate::project::{ProjectCtx, create_project};

pub(crate) struct TestProject {
    _dir: tempfile::TempDir,
    pub ctx: ProjectCtx,
}

impl TestProject {
    pub fn root(&self) -> &Path {
        self.ctx.root()
    }

    pub fn docs(&self) -> &Path {
        self.ctx.docs_dir()
    }
}

// Why: 프로젝트 폴더 옆에 앱 설정 폴더와 "문서 위치 밖" 폴더를 둘 수 있도록 하위 폴더에 만든다.
pub(crate) fn new_project() -> TestProject {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    fs::create_dir(&proj).unwrap();
    let sources = sources_in(dir.path());
    let ctx = create_project(&path_str(&proj), "내신인강", "NSI", Some(test_author()), &sources).unwrap();
    TestProject { _dir: dir, ctx }
}

pub(crate) fn write_doc_file(t: &TestProject, rel: &str, text: &str) {
    let path = t.docs().join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

pub(crate) fn read_text(t: &TestProject, rel: &str) -> String {
    fs::read_to_string(t.docs().join(rel)).unwrap()
}

// Why: 테스트가 PC의 전역 Git 설정을 읽지 않게 한다. git2를 쓰는 테스트는 먼저 부른다.
pub(crate) fn isolate_git() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let none = std::env::temp_dir().join("spec-core-tests-no-git-config");
        for level in [ConfigLevel::ProgramData, ConfigLevel::System, ConfigLevel::XDG, ConfigLevel::Global] {
            // Why: Once 안에서 1번만 바꾼다. git2를 쓰는 테스트는 모두 이 함수가 끝난 뒤에 시작하므로 안전하다.
            unsafe { git2::opts::set_search_path(level, none.as_path()) }.expect("libgit2 검색 경로 설정");
        }
    });
}

pub(crate) fn test_author() -> Author {
    Author { name: "테스트 작성자".into(), email: "tester@example.com".into() }
}

pub(crate) fn sources_in(dir: &Path) -> AuthorSources {
    isolate_git();
    AuthorSources { app_config_dir: dir.join("app-config"), global_git_configs: Vec::new() }
}

pub(crate) fn path_str(p: &Path) -> String {
    p.to_str().expect("UTF-8 경로").to_string()
}

pub(crate) fn commit_count(root: &Path) -> usize {
    let repo = Repository::open(root).unwrap();
    let mut walk = repo.revwalk().unwrap();
    if walk.push_head().is_err() {
        return 0;
    }
    walk.count()
}

pub(crate) struct HeadInfo {
    pub branch: String,
    pub message: String,
    pub author: Author,
    pub changes: Vec<String>,
}

pub(crate) fn head_commit_info(root: &Path) -> HeadInfo {
    let repo = Repository::open(root).unwrap();
    let head = repo.head().unwrap();
    let commit = head.peel_to_commit().unwrap();
    let parent_tree = commit.parents().next().map(|p| p.tree().unwrap());
    let mut diff = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&commit.tree().unwrap()), None).unwrap();
    diff.find_similar(Some(git2::DiffFindOptions::new().renames(true).exact_match_only(true))).unwrap();
    let mut changes: Vec<String> = diff
        .deltas()
        .map(|d| {
            let old = d.old_file().path().unwrap().to_str().unwrap().replace('\\', "/");
            let new = d.new_file().path().unwrap().to_str().unwrap().replace('\\', "/");
            match d.status() {
                git2::Delta::Added => format!("A {new}"),
                git2::Delta::Deleted => format!("D {old}"),
                git2::Delta::Renamed => format!("R {old} -> {new}"),
                _ => format!("M {new}"),
            }
        })
        .collect();
    changes.sort();
    let sig = commit.author();
    HeadInfo {
        branch: head.name().unwrap().to_string(),
        message: commit.message().unwrap().to_string(),
        author: Author { name: sig.name().unwrap().into(), email: sig.email().unwrap().into() },
        changes,
    }
}

pub(crate) fn set_git_user(project: &Path, name: Option<&str>, email: Option<&str>) {
    let mut cfg = git2::Config::open(&project.join(".git").join("config")).unwrap();
    if let Some(n) = name {
        cfg.set_str("user.name", n).unwrap();
    }
    if let Some(e) = email {
        cfg.set_str("user.email", e).unwrap();
    }
}

#[cfg(windows)]
pub(crate) fn make_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "정션을 만들지 못했습니다");
}
