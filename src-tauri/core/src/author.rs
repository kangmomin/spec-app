use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCode, Result};
use crate::fsio;

pub const AUTHOR_FILE: &str = "author.json";
// Why: E2E가 실제 앱 설정 폴더의 author.json을 읽거나 쓰지 않게 한다.
pub const CONFIG_DIR_ENV: &str = "SPEC_APP_CONFIG_DIR";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub name: String,
    pub email: String,
}

// Why: 조회 출처를 인자로 받아야 테스트가 PC의 전역 Git 설정과 앱 설정 폴더를 읽지 않는다.
#[derive(Debug, Clone)]
pub struct AuthorSources {
    pub app_config_dir: PathBuf,
    pub global_git_configs: Vec<PathBuf>,
}

impl Author {
    pub fn normalized(name: &str, email: &str) -> Result<Author> {
        let (name, email) = (name.trim(), email.trim());
        // Why: libgit2 서명은 `<`, `>`, 줄바꿈을 받지 않는다.
        let bad = |s: &str| s.is_empty() || s.contains(['<', '>', '\n', '\r']);
        if bad(name) || bad(email) {
            return Err(AppError::new(ErrorCode::AuthorInvalid, "작성자 이름과 이메일을 입력하십시오"));
        }
        Ok(Author { name: name.to_string(), email: email.to_string() })
    }
}

// Why: 앱에서 입력한 값(author.json)이 전역 Git 값보다 먼저 쓰여야 한다. 값이 잘못된 출처는 건너뛴다.
pub fn lookup_author(project_root: Option<&Path>, sources: &AuthorSources) -> Option<Author> {
    project_root
        .and_then(|root| from_git_config_file(&root.join(".git").join("config")))
        .or_else(|| from_author_json(&sources.app_config_dir))
        .or_else(|| sources.global_git_configs.iter().find_map(|p| from_git_config_file(p)))
}

fn from_git_config_file(path: &Path) -> Option<Author> {
    if !path.is_file() {
        return None;
    }
    let cfg = git2::Config::open(path).ok()?;
    let name = cfg.get_string("user.name").ok()?;
    let email = cfg.get_string("user.email").ok()?;
    Author::normalized(&name, &email).ok()
}

fn from_author_json(dir: &Path) -> Option<Author> {
    let bytes = fs::read(dir.join(AUTHOR_FILE)).ok()?;
    let a: Author = serde_json::from_slice(&bytes).ok()?;
    Author::normalized(&a.name, &a.email).ok()
}

pub fn save_author(config_dir: &Path, author: &Author) -> Result<Author> {
    let author = Author::normalized(&author.name, &author.email)?;
    fs::create_dir_all(config_dir)?;
    let json = serde_json::to_vec_pretty(&author).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    fsio::write_atomic(&config_dir.join(AUTHOR_FILE), &json)?;
    Ok(author)
}

pub fn default_global_git_configs() -> Vec<PathBuf> {
    [git2::Config::find_global(), git2::Config::find_xdg(), git2::Config::find_system()]
        .into_iter()
        .filter_map(|p| p.ok())
        .collect()
}

pub fn choose_config_dir(env_override: Option<OsString>, default_dir: Option<PathBuf>) -> Option<PathBuf> {
    match env_override {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => default_dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::testutil::{isolate_git, set_git_user, test_author};
    use std::fs;

    struct Fixture {
        _dir: tempfile::TempDir,
        project: PathBuf,
        sources: AuthorSources,
    }

    fn fixture() -> Fixture {
        isolate_git();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        fs::create_dir(&project).unwrap();
        git2::Repository::init(&project).unwrap();
        let sources = AuthorSources {
            app_config_dir: dir.path().join("app-config"),
            global_git_configs: vec![dir.path().join("global.gitconfig")],
        };
        Fixture { _dir: dir, project, sources }
    }

    fn app_author() -> Author {
        Author { name: "앱 작성자".into(), email: "app@example.com".into() }
    }

    fn global_author() -> Author {
        Author { name: "전역 작성자".into(), email: "global@example.com".into() }
    }

    fn write_global(f: &Fixture, a: &Author) {
        fs::write(&f.sources.global_git_configs[0], format!("[user]\n\tname = {}\n\temail = {}\n", a.name, a.email)).unwrap();
    }

    #[test]
    fn ec21_lookup_prefers_project_git_config() {
        let f = fixture();
        set_git_user(&f.project, Some("프로젝트 작성자"), Some("project@example.com"));
        save_author(&f.sources.app_config_dir, &app_author()).unwrap();
        write_global(&f, &global_author());

        let found = lookup_author(Some(&f.project), &f.sources).unwrap();

        assert_eq!(found, Author { name: "프로젝트 작성자".into(), email: "project@example.com".into() });
    }

    #[test]
    fn ec21_lookup_uses_app_author_json_before_global() {
        let f = fixture();
        save_author(&f.sources.app_config_dir, &app_author()).unwrap();
        write_global(&f, &global_author());

        assert_eq!(lookup_author(Some(&f.project), &f.sources), Some(app_author()));
        assert_eq!(lookup_author(None, &f.sources), Some(app_author()));
    }

    #[test]
    fn ec21_lookup_uses_global_git_config_last() {
        let f = fixture();
        write_global(&f, &global_author());

        assert_eq!(lookup_author(Some(&f.project), &f.sources), Some(global_author()));
    }

    #[test]
    fn ec21_lookup_returns_none_without_any_source() {
        let f = fixture();

        assert_eq!(lookup_author(Some(&f.project), &f.sources), None);
        assert_eq!(lookup_author(None, &f.sources), None);
    }

    #[test]
    fn ec21_lookup_skips_source_without_email_or_with_invalid_value() {
        let f = fixture();
        set_git_user(&f.project, Some("이름만"), None);
        fs::create_dir_all(&f.sources.app_config_dir).unwrap();
        fs::write(f.sources.app_config_dir.join(AUTHOR_FILE), r#"{"name":"a<b","email":"x@example.com"}"#).unwrap();
        write_global(&f, &global_author());

        assert_eq!(lookup_author(Some(&f.project), &f.sources), Some(global_author()));
    }

    #[test]
    fn ec21_lookup_treats_broken_author_json_as_missing() {
        let f = fixture();
        fs::create_dir_all(&f.sources.app_config_dir).unwrap();
        fs::write(f.sources.app_config_dir.join(AUTHOR_FILE), "{ broken").unwrap();

        assert_eq!(lookup_author(None, &f.sources), None);
    }

    #[test]
    fn ec21_save_author_writes_author_json_that_lookup_reads() {
        let f = fixture();

        let saved = save_author(&f.sources.app_config_dir, &Author { name: "  김기획 ".into(), email: " planner@example.com ".into() }).unwrap();

        assert_eq!(saved, Author { name: "김기획".into(), email: "planner@example.com".into() });
        assert!(f.sources.app_config_dir.join(AUTHOR_FILE).is_file());
        assert_eq!(lookup_author(None, &f.sources), Some(saved));
    }

    #[test]
    fn ec21_save_author_rejects_invalid_values() {
        let f = fixture();
        let bad = [("", "a@example.com"), ("   ", "a@example.com"), ("이름", ""), ("a<b", "a@example.com"), ("a>b", "a@example.com"), ("이름", "<a@example.com>"), ("a\nb", "a@example.com"), ("이름", "a\r@example.com")];
        for (name, email) in bad {
            let err = save_author(&f.sources.app_config_dir, &Author { name: name.into(), email: email.into() }).unwrap_err();
            assert_eq!(err.code, ErrorCode::AuthorInvalid, "{name:?} {email:?}");
        }
        assert!(!f.sources.app_config_dir.join(AUTHOR_FILE).exists());
    }

    #[test]
    fn ec21_config_dir_env_override_wins() {
        let default = Some(PathBuf::from("default-dir"));
        assert_eq!(choose_config_dir(Some("e2e-dir".into()), default.clone()), Some(PathBuf::from("e2e-dir")));
        assert_eq!(choose_config_dir(Some("".into()), default.clone()), default);
        assert_eq!(choose_config_dir(None, default.clone()), default);
        assert_eq!(choose_config_dir(None, None), None);
    }

    #[test]
    fn contract_author_serializes_name_and_email() {
        let json = serde_json::to_value(test_author()).unwrap();
        assert_eq!(json, serde_json::json!({ "name": "테스트 작성자", "email": "tester@example.com" }));
    }
}
