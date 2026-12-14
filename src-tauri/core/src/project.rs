use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::author::{Author, AuthorSources, lookup_author, save_author};
use crate::error::{AppError, ErrorCode, Result};
use crate::fsio;
use crate::relpath::{self, RelPath};
use crate::vcs::repo;

pub const CONFIG_VERSION: u32 = 1;
pub const SPEC_DIR: &str = ".spec";
pub const CONFIG_FILE: &str = "config.json";
pub const DEFAULT_DOCS_ROOT: &str = "docs";
pub const GITKEEP: &str = ".gitkeep";
pub const FIRST_COMMIT_MESSAGE: &str = "프로젝트 생성";
// Why: `.spec/index.db` 같은 재생성 가능한 파일과 쓰기 중 임시 파일을 기록하지 않는다.
pub const GITIGNORE: &str = ".spec/*\n!.spec/config.json\n*.spec-tmp\n";
pub const GITATTRIBUTES: &str = "* text=auto eol=lf\n";

// Why: 필드 순서가 파일의 키 순서이다. 맵은 BTreeMap이라 키 순서가 고정되어 diff가 작다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    pub name: String,
    pub prefix: String,
    pub docs_root: String,
    #[serde(default)]
    pub folder_prefixes: BTreeMap<String, String>,
    #[serde(default)]
    pub last_numbers: BTreeMap<String, u32>,
    #[serde(default)]
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    pub prefix: String,
    pub docs_root: String,
}

#[derive(Debug, Clone)]
pub struct ProjectCtx {
    info: ProjectInfo,
    root: PathBuf,
    docs_dir: PathBuf,
    docs_canon: PathBuf,
}

impl ProjectCtx {
    pub fn info(&self) -> &ProjectInfo {
        &self.info
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn docs_dir(&self) -> &Path {
        &self.docs_dir
    }

    pub fn docs_repo_prefix(&self) -> String {
        match self.info.docs_root.as_str() {
            "" | "." => String::new(),
            root => format!("{root}/"),
        }
    }

    pub fn resolve_existing(&self, rel: &RelPath) -> Result<PathBuf> {
        relpath::resolve_existing(&self.docs_dir, &self.docs_canon, rel)
    }

    pub fn resolve_dir(&self, rel: &RelPath) -> Result<PathBuf> {
        let path = self.resolve_existing(rel)?;
        if !path.is_dir() {
            return Err(AppError::not_found());
        }
        Ok(path)
    }

    // Why: 다른 프로그램(PR 2 복원, PR 3 가져오기)이 config를 바꿀 수 있어서 매번 디스크에서 읽는다.
    pub fn load_config(&self) -> Result<Config> {
        read_config(&self.root)
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        write_config(&self.root, config)
    }
}

pub fn validate_prefix(prefix: &str) -> Result<()> {
    if (2..=5).contains(&prefix.len()) && prefix.bytes().all(|b| b.is_ascii_uppercase()) {
        Ok(())
    } else {
        Err(AppError::new(ErrorCode::PrefixInvalid, "접두어는 영문 대문자 2~5자입니다"))
    }
}

fn config_path(root: &Path) -> PathBuf {
    root.join(SPEC_DIR).join(CONFIG_FILE)
}

fn read_config(root: &Path) -> Result<Config> {
    let bytes = fs::read(config_path(root))?;
    let config: Config = serde_json::from_slice(&bytes).map_err(AppError::config_invalid)?;
    if config.version == 0 || config.version > CONFIG_VERSION {
        return Err(AppError::config_invalid(format!("지원하지 않는 version {}", config.version)));
    }
    validate_prefix(&config.prefix).map_err(|_| AppError::config_invalid("프로젝트 접두어 형식이 잘못되었습니다"))?;
    Ok(config)
}

fn write_config(root: &Path, config: &Config) -> Result<()> {
    let mut json = serde_json::to_vec_pretty(config).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    json.push(b'\n');
    fsio::write_atomic(&config_path(root), &json)?;
    Ok(())
}

fn absolute_dir(path: &str) -> Result<PathBuf> {
    let p = PathBuf::from(path);
    if path.trim().is_empty() || !p.is_absolute() {
        return Err(AppError::new(ErrorCode::NameInvalid, "폴더 경로는 절대 경로여야 합니다"));
    }
    Ok(p)
}

pub fn create_project(
    path: &str,
    name: &str,
    prefix: &str,
    author: Option<Author>,
    sources: &AuthorSources,
) -> Result<ProjectCtx> {
    let root = absolute_dir(path)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::new(ErrorCode::NameInvalid, "프로젝트 이름을 입력하십시오"));
    }
    validate_prefix(prefix)?;
    if !root.is_dir() {
        return Err(AppError::not_found());
    }
    if fs::read_dir(&root)?.next().is_some() {
        return Err(AppError::new(ErrorCode::PathNotEmpty, "빈 폴더를 선택하십시오"));
    }
    let author = match author {
        Some(a) => save_author(&sources.app_config_dir, &a)?,
        None => lookup_author(None, sources)
            .ok_or_else(|| AppError::new(ErrorCode::AuthorMissing, "작성자 이름과 이메일을 입력하십시오"))?,
    };
    let config = Config {
        version: CONFIG_VERSION,
        name: name.to_string(),
        prefix: prefix.to_string(),
        docs_root: DEFAULT_DOCS_ROOT.to_string(),
        folder_prefixes: BTreeMap::new(),
        last_numbers: BTreeMap::from([(prefix.to_string(), 0)]),
        remote_url: None,
    };
    let mut created = Vec::new();
    if let Err(e) = write_new_project(&root, &config, &author, &mut created) {
        undo_created(&created);
        return Err(e);
    }
    load_project(path, root)
}

fn write_new_project(root: &Path, config: &Config, author: &Author, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut new_file = |path: PathBuf, bytes: &[u8]| -> Result<()> {
        fsio::create_new(&path, bytes)?;
        created.push(path);
        Ok(())
    };
    new_file(root.join(".gitignore"), GITIGNORE.as_bytes())?;
    new_file(root.join(".gitattributes"), GITATTRIBUTES.as_bytes())?;
    let spec_dir = root.join(SPEC_DIR);
    fs::create_dir(&spec_dir)?;
    created.push(spec_dir);
    write_config(root, config)?;
    created.push(config_path(root));
    let docs = root.join(DEFAULT_DOCS_ROOT);
    fs::create_dir(&docs)?;
    created.push(docs.clone());
    fsio::create_new(&docs.join(GITKEEP), b"")?;
    created.push(docs.join(GITKEEP));

    created.push(root.join(".git"));
    let repo = repo::init_repo(root)?;
    let (mut index, tree_id) = repo::stage_all(&repo)?;
    #[cfg(test)]
    if FAIL_BEFORE_FIRST_COMMIT.with(|f| f.get()) {
        return Err(AppError::new(ErrorCode::Io, "테스트 고장 주입"));
    }
    repo::commit_index(&repo, &mut index, tree_id, None, author, FIRST_COMMIT_MESSAGE)?;
    Ok(())
}

// Why: 이 명령이 만든 것만 지워서 폴더를 처음의 빈 상태로 되돌린다.
fn undo_created(created: &[PathBuf]) {
    for path in created.iter().rev() {
        if path.file_name().is_some_and(|n| n == ".git") {
            let _ = fs::remove_dir_all(path);
        } else if path.is_dir() {
            let _ = fs::remove_dir(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn open_project(path: &str) -> Result<ProjectCtx> {
    let root = absolute_dir(path)?;
    if !root.is_dir() {
        return Err(AppError::not_found());
    }
    if !config_path(&root).is_file() {
        return Err(AppError::new(ErrorCode::NotAProject, "이 앱의 프로젝트가 아닙니다"));
    }
    let ctx = load_project(path, root)?;
    fsio::remove_tmp_files(&ctx.root);
    Ok(ctx)
}

fn load_project(path: &str, root: PathBuf) -> Result<ProjectCtx> {
    let config = read_config(&root)?;
    // Why: `.`은 PR 3의 가져온 폴더(폴더 전체가 문서 위치)이다.
    let docs_rel = match config.docs_root.as_str() {
        "." => RelPath::root(),
        other => RelPath::parse(other)?,
    };
    let root_canon = fs::canonicalize(&root)?;
    let docs_dir = docs_rel.to_fs_path(&root);
    let docs_canon = fs::canonicalize(&docs_dir)
        .map_err(|_| AppError::config_invalid(format!("문서 위치 폴더가 없습니다: {}", config.docs_root)))?;
    if !docs_canon.starts_with(&root_canon) {
        return Err(AppError::outside());
    }
    if !docs_canon.is_dir() {
        return Err(AppError::config_invalid(format!("문서 위치가 폴더가 아닙니다: {}", config.docs_root)));
    }
    repo::open_repo(&root)?;
    Ok(ProjectCtx {
        info: ProjectInfo { path: path.to_string(), name: config.name, prefix: config.prefix, docs_root: config.docs_root },
        root,
        docs_dir,
        docs_canon,
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_BEFORE_FIRST_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::author::{lookup_author, save_author};
    use crate::error::ErrorCode;
    use crate::testutil::{commit_count, head_commit_info, isolate_git, path_str, sources_in, test_author};
    use std::fs;

    struct Setup {
        dir: tempfile::TempDir,
        proj: PathBuf,
        sources: AuthorSources,
    }

    fn setup() -> Setup {
        isolate_git();
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("내신인강");
        fs::create_dir(&proj).unwrap();
        let sources = sources_in(dir.path());
        Setup { dir, proj, sources }
    }

    fn create(s: &Setup) -> ProjectCtx {
        create_project(&path_str(&s.proj), "내신인강", "NSI", Some(test_author()), &s.sources).unwrap()
    }

    fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn ac01_create_project_writes_files_and_one_commit() {
        let s = setup();

        let ctx = create(&s);

        assert!(s.proj.join(".git").is_dir());
        assert_eq!(fs::read_to_string(s.proj.join(".gitignore")).unwrap(), GITIGNORE);
        assert_eq!(fs::read_to_string(s.proj.join(".gitattributes")).unwrap(), GITATTRIBUTES);
        assert!(s.proj.join("docs").join(GITKEEP).is_file());
        let config: Config = serde_json::from_slice(&fs::read(s.proj.join(".spec/config.json")).unwrap()).unwrap();
        assert_eq!(
            config,
            Config {
                version: 1,
                name: "내신인강".into(),
                prefix: "NSI".into(),
                docs_root: "docs".into(),
                folder_prefixes: BTreeMap::new(),
                last_numbers: BTreeMap::from([("NSI".to_string(), 0)]),
                remote_url: None,
            }
        );
        assert_eq!(commit_count(&s.proj), 1);
        let head = head_commit_info(&s.proj);
        assert_eq!(head.branch, "refs/heads/main");
        assert_eq!(head.message, FIRST_COMMIT_MESSAGE);
        assert_eq!(head.author, test_author());
        assert_eq!(
            head.changes,
            vec!["A .gitattributes", "A .gitignore", "A .spec/config.json", "A docs/.gitkeep"]
        );
        assert_eq!(
            ctx.info(),
            &ProjectInfo { path: path_str(&s.proj), name: "내신인강".into(), prefix: "NSI".into(), docs_root: "docs".into() }
        );
    }

    #[test]
    fn ac01_config_json_has_fixed_key_order_and_null_remote() {
        let s = setup();
        create(&s);

        let text = fs::read_to_string(s.proj.join(".spec/config.json")).unwrap();

        let keys = ["\"version\"", "\"name\"", "\"prefix\"", "\"docsRoot\"", "\"folderPrefixes\"", "\"lastNumbers\"", "\"remoteUrl\""];
        let positions: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{text}");
        assert!(text.contains("\"remoteUrl\": null"), "{text}");
    }

    #[test]
    fn ac01_create_project_without_author_returns_author_missing_and_leaves_folder_empty() {
        let s = setup();

        let err = create_project(&path_str(&s.proj), "내신인강", "NSI", None, &s.sources).unwrap_err();

        assert_eq!(err.code, ErrorCode::AuthorMissing);
        assert_eq!(entries(&s.proj), 0);
    }

    #[test]
    fn ac01_create_project_cleans_up_when_first_commit_fails() {
        let s = setup();
        FAIL_BEFORE_FIRST_COMMIT.with(|f| f.set(true));

        let result = create_project(&path_str(&s.proj), "내신인강", "NSI", Some(test_author()), &s.sources);

        FAIL_BEFORE_FIRST_COMMIT.with(|f| f.set(false));
        assert!(result.is_err());
        assert_eq!(entries(&s.proj), 0, "만든 파일과 폴더를 모두 지워야 한다");
    }

    #[test]
    fn ac01_create_project_rejects_non_empty_folder() {
        let s = setup();
        fs::write(s.proj.join("기존.md"), "keep").unwrap();

        let err = create_project(&path_str(&s.proj), "내신인강", "NSI", Some(test_author()), &s.sources).unwrap_err();

        assert_eq!(err.code, ErrorCode::PathNotEmpty);
        assert_eq!(entries(&s.proj), 1);
        assert_eq!(fs::read_to_string(s.proj.join("기존.md")).unwrap(), "keep");
    }

    #[test]
    fn ac01_create_project_rejects_relative_path_and_blank_name() {
        let s = setup();
        let err = create_project("내신인강", "내신인강", "NSI", Some(test_author()), &s.sources).unwrap_err();
        assert_eq!(err.code, ErrorCode::NameInvalid);
        let err = create_project(&path_str(&s.proj), "  ", "NSI", Some(test_author()), &s.sources).unwrap_err();
        assert_eq!(err.code, ErrorCode::NameInvalid);
        assert_eq!(entries(&s.proj), 0);
    }

    #[test]
    fn ac01_create_project_rejects_invalid_prefix() {
        let s = setup();
        for prefix in ["", "nsi", "N", "NSIABC", "N1", "가나"] {
            let err = create_project(&path_str(&s.proj), "내신인강", prefix, Some(test_author()), &s.sources).unwrap_err();
            assert_eq!(err.code, ErrorCode::PrefixInvalid, "{prefix}");
        }
        assert_eq!(entries(&s.proj), 0);
    }

    #[test]
    fn ac01_create_project_missing_folder_returns_not_found() {
        let s = setup();
        let missing = s.dir.path().join("없는 폴더");

        let err = create_project(&path_str(&missing), "내신인강", "NSI", Some(test_author()), &s.sources).unwrap_err();

        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(!missing.exists());
    }

    #[test]
    fn ec21_create_project_saves_given_author() {
        let s = setup();
        assert_eq!(lookup_author(None, &s.sources), None);

        create(&s);

        assert_eq!(lookup_author(None, &s.sources), Some(test_author()));
    }

    #[test]
    fn ec21_create_project_uses_looked_up_author_when_not_given() {
        let s = setup();
        let saved = Author { name: "저장된 작성자".into(), email: "saved@example.com".into() };
        save_author(&s.sources.app_config_dir, &saved).unwrap();

        create_project(&path_str(&s.proj), "내신인강", "NSI", None, &s.sources).unwrap();

        assert_eq!(head_commit_info(&s.proj).author, saved);
    }

    #[test]
    fn ec21_create_project_rejects_invalid_given_author_before_writing() {
        let s = setup();
        let bad = Author { name: "a<b".into(), email: "x@example.com".into() };

        let err = create_project(&path_str(&s.proj), "내신인강", "NSI", Some(bad), &s.sources).unwrap_err();

        assert_eq!(err.code, ErrorCode::AuthorInvalid);
        assert_eq!(entries(&s.proj), 0);
    }

    #[test]
    fn ac02_open_project_returns_project_info() {
        let s = setup();
        let created = create(&s);

        let opened = open_project(&path_str(&s.proj)).unwrap();

        assert_eq!(opened.info(), created.info());
        assert_eq!(opened.docs_dir(), s.proj.join("docs"));
    }

    #[test]
    fn ac02_open_project_rejects_invalid_config_without_changing_it() {
        let s = setup();
        create(&s);
        let cfg_path = s.proj.join(".spec/config.json");
        let cases = [
            "{ not json".to_string(),
            r#"{"version":1,"prefix":"NSI","docsRoot":"docs"}"#.to_string(),
            r#"{"version":2,"name":"n","prefix":"NSI","docsRoot":"docs"}"#.to_string(),
            r#"{"version":1,"name":"n","prefix":"nsi","docsRoot":"docs"}"#.to_string(),
            r#"{"version":1,"name":"n","prefix":"NSI","docsRoot":"없는폴더"}"#.to_string(),
        ];
        for text in cases {
            fs::write(&cfg_path, &text).unwrap();
            let err = open_project(&path_str(&s.proj)).unwrap_err();
            assert_eq!(err.code, ErrorCode::ConfigInvalid, "{text}");
            assert_eq!(fs::read_to_string(&cfg_path).unwrap(), text);
        }
    }

    #[test]
    fn ac02_open_project_without_git_returns_config_invalid() {
        let s = setup();
        create(&s);
        fs::remove_dir_all(s.proj.join(".git")).unwrap();

        let err = open_project(&path_str(&s.proj)).unwrap_err();

        assert_eq!(err.code, ErrorCode::ConfigInvalid);
    }

    #[test]
    fn ac02_open_project_does_not_use_parent_repository() {
        let s = setup();
        git2::Repository::init(s.dir.path()).unwrap();
        let sub = s.proj.join("하위");
        fs::create_dir_all(sub.join(".spec")).unwrap();
        fs::create_dir_all(sub.join("docs")).unwrap();
        fs::write(sub.join(".spec/config.json"), r#"{"version":1,"name":"n","prefix":"NSI","docsRoot":"docs"}"#).unwrap();

        let err = open_project(&path_str(&sub)).unwrap_err();

        assert_eq!(err.code, ErrorCode::ConfigInvalid);
    }

    #[test]
    fn ac02_open_project_removes_leftover_spec_tmp() {
        let s = setup();
        create(&s);
        fs::write(s.proj.join("docs/a.md.spec-tmp"), "x").unwrap();
        fs::write(s.proj.join(".spec/config.json.spec-tmp"), "x").unwrap();

        open_project(&path_str(&s.proj)).unwrap();

        assert!(!s.proj.join("docs/a.md.spec-tmp").exists());
        assert!(!s.proj.join(".spec/config.json.spec-tmp").exists());
        assert!(s.proj.join(".spec/config.json").exists());
    }

    #[test]
    fn ac02_open_project_rejects_relative_path() {
        let err = open_project("상대/경로").unwrap_err();
        assert_eq!(err.code, ErrorCode::NameInvalid);
    }

    #[test]
    fn ac02_open_project_accepts_dot_docs_root() {
        let s = setup();
        create(&s);
        let cfg_path = s.proj.join(".spec/config.json");
        fs::write(&cfg_path, r#"{"version":1,"name":"n","prefix":"NSI","docsRoot":"."}"#).unwrap();

        let ctx = open_project(&path_str(&s.proj)).unwrap();

        assert_eq!(ctx.info().docs_root, ".");
        assert_eq!(ctx.docs_repo_prefix(), "");
    }

    #[test]
    fn path_security_open_project_rejects_docs_root_outside_project() {
        let s = setup();
        create(&s);
        fs::create_dir(s.dir.path().join("밖")).unwrap();
        let cfg_path = s.proj.join(".spec/config.json");
        for root in ["../밖", ".git", "C:/Windows", "docs/../.."] {
            fs::write(&cfg_path, format!(r#"{{"version":1,"name":"n","prefix":"NSI","docsRoot":"{root}"}}"#)).unwrap();
            let err = open_project(&path_str(&s.proj)).unwrap_err();
            assert_eq!(err.code, ErrorCode::PathOutsideProject, "{root}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn path_security_open_project_rejects_docs_junction_to_outside() {
        let s = setup();
        create(&s);
        let outside = s.dir.path().join("밖");
        fs::create_dir(&outside).unwrap();
        fs::write(s.proj.join(".spec/config.json"), r#"{"version":1,"name":"n","prefix":"NSI","docsRoot":"링크"}"#).unwrap();
        crate::testutil::make_junction(&s.proj.join("링크"), &outside);

        let err = open_project(&path_str(&s.proj)).unwrap_err();

        assert_eq!(err.code, ErrorCode::PathOutsideProject);
    }

    #[test]
    fn ec13_open_folder_without_config_returns_not_a_project() {
        let s = setup();
        let err = open_project(&path_str(&s.proj)).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotAProject);

        fs::write(s.proj.join("기존 문서.md"), "# 제목").unwrap();
        fs::create_dir(s.proj.join(".spec")).unwrap();
        let err = open_project(&path_str(&s.proj)).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotAProject);
    }

    #[test]
    fn contract_project_info_serializes_camel_case() {
        let info = ProjectInfo { path: "p".into(), name: "n".into(), prefix: "NSI".into(), docs_root: "docs".into() };
        assert_eq!(
            serde_json::to_value(info).unwrap(),
            serde_json::json!({ "path": "p", "name": "n", "prefix": "NSI", "docsRoot": "docs" })
        );
    }
}
