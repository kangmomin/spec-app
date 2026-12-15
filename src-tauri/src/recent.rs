use std::fs;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use spec_core::project::{self, ProjectCtx};
use spec_core::{AppError, ErrorCode, fsio};

pub const RECENT_FILE: &str = "recent.json";
pub const MAX_RECENT: usize = 10;

// Why: 읽고 고쳐서 쓰는 동안 다른 명령이 끼어들면 한쪽 변경이 사라진다.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    pub path: String,
    pub name: String,
    pub opened_at: String,
}

#[derive(Serialize)]
struct RecentFile {
    projects: Vec<RecentProject>,
}

// Why: 항목 1개가 깨져도 나머지 항목을 버리지 않는다.
fn parse(bytes: &[u8]) -> Vec<RecentProject> {
    let Ok(serde_json::Value::Object(mut file)) = serde_json::from_slice(bytes) else {
        return Vec::new();
    };
    let Some(serde_json::Value::Array(items)) = file.remove("projects") else {
        return Vec::new();
    };
    items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).take(MAX_RECENT).collect()
}

// Why: 목록을 읽지 못해도 앱 시작을 막지 않는다.
pub fn load(config_dir: &Path) -> Vec<RecentProject> {
    fs::read(config_dir.join(RECENT_FILE)).map(|bytes| parse(&bytes)).unwrap_or_default()
}

// Why: 파일이 잠시 잠겨서 못 읽은 것을 빈 목록으로 보고 덮어쓰면 목록 전체가 사라진다. 파일이 없을 때만 빈 목록이다.
fn load_for_write(config_dir: &Path) -> Result<Vec<RecentProject>, AppError> {
    match fs::read(config_dir.join(RECENT_FILE)) {
        Ok(bytes) => Ok(parse(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save(config_dir: &Path, projects: Vec<RecentProject>) -> Result<(), AppError> {
    fs::create_dir_all(config_dir)?;
    let json =
        serde_json::to_vec_pretty(&RecentFile { projects }).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    fsio::write_atomic(&config_dir.join(RECENT_FILE), &json)?;
    Ok(())
}

// Why: Windows 경로는 대소문자와 구분자(/, \)가 달라도 같은 폴더이다. 끝의 구분자도 뜻이 없다.
fn same_path(a: &str, b: &str) -> bool {
    fn key(p: &str) -> String {
        p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
    }
    key(a) == key(b)
}

pub fn touch(config_dir: &Path, ctx: &ProjectCtx, opened_at: String) -> Result<(), AppError> {
    let path = ctx.root().to_string_lossy().into_owned();
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut projects = load_for_write(config_dir)?;
    projects.retain(|p| !same_path(&p.path, &path));
    projects.insert(0, RecentProject { path, name: ctx.info().name.clone(), opened_at });
    projects.truncate(MAX_RECENT);
    save(config_dir, projects)
}

pub fn remove(config_dir: &Path, path: &str) -> Result<Vec<RecentProject>, AppError> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut projects = load_for_write(config_dir)?;
    let before = projects.len();
    projects.retain(|p| !same_path(&p.path, path));
    if projects.len() != before {
        save(config_dir, projects.clone())?;
    }
    Ok(projects)
}

// Why: 맨 위의 프로젝트만 시도한다. 실패했을 때 다음 프로젝트를 열면 사용자가 모르는 사이에 다른 프로젝트를 편집하게 된다.
pub fn restore_last(config_dir: &Path) -> Option<ProjectCtx> {
    let last = load(config_dir).into_iter().next()?;
    project::open_project(&last.path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tests::setup;

    const T1: &str = "2026-12-15T00:00:00Z";
    const T2: &str = "2026-12-15T01:00:00Z";

    fn entry(path: &str) -> RecentProject {
        RecentProject { path: path.into(), name: "이름".into(), opened_at: T1.into() }
    }

    #[test]
    fn recent_missing_or_broken_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("없는 폴더")), vec![]);

        fs::write(dir.path().join(RECENT_FILE), b"{ broken").unwrap();
        assert_eq!(load(dir.path()), vec![]);
    }

    #[test]
    fn recent_broken_entry_is_dropped_and_the_rest_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{ "projects": [ { "path": "D:\\a", "name": "A" }, { "path": "D:\\b", "name": "B", "openedAt": "2026-12-15T00:00:00Z" } ] }"#;
        fs::write(dir.path().join(RECENT_FILE), json).unwrap();

        assert_eq!(load(dir.path()), vec![RecentProject { path: "D:\\b".into(), name: "B".into(), opened_at: T1.into() }]);
    }

    #[test]
    fn recent_touch_fails_without_overwriting_when_the_file_cannot_be_read() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let ctx = project::open_project(s.root.to_str().unwrap()).unwrap();
        // 읽을 수 없는 상태를 만든다: 같은 이름의 폴더.
        fs::create_dir_all(cfg.join(RECENT_FILE)).unwrap();

        assert!(touch(&cfg, &ctx, T1.into()).is_err());
        assert!(remove(&cfg, "D:\\other").is_err());
        assert!(cfg.join(RECENT_FILE).is_dir());
    }

    #[test]
    fn recent_touch_saves_root_path_name_and_time() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let ctx = project::open_project(s.root.to_str().unwrap()).unwrap();

        touch(&cfg, &ctx, T1.into()).unwrap();

        let list = load(&cfg);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "테스트");
        assert_eq!(list[0].opened_at, T1);
        assert!(same_path(&list[0].path, s.root.to_str().unwrap()));
        assert!(Path::new(&list[0].path).is_absolute());
    }

    #[test]
    fn recent_touch_again_moves_to_top_without_duplicate() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let ctx = project::open_project(s.root.to_str().unwrap()).unwrap();
        save(&cfg, vec![entry("D:\\other"), entry(&s.root.to_string_lossy().to_uppercase())]).unwrap();

        touch(&cfg, &ctx, T2.into()).unwrap();

        let list = load(&cfg);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].opened_at, T2);
        assert_eq!(list[1].path, "D:\\other");
    }

    #[test]
    fn recent_same_path_ignores_case_separator_and_trailing_separator() {
        assert!(same_path("C:\\Work\\Plan", "c:/work/plan/"));
        assert!(!same_path("C:\\Work\\Plan", "C:\\Work\\Plan2"));
    }

    #[test]
    fn recent_keeps_at_most_ten() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let ctx = project::open_project(s.root.to_str().unwrap()).unwrap();
        save(&cfg, (0..MAX_RECENT).map(|i| entry(&format!("D:\\p{i}"))).collect()).unwrap();

        touch(&cfg, &ctx, T2.into()).unwrap();

        let list = load(&cfg);
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[1].path, "D:\\p0");
        assert!(list.iter().all(|p| p.path != "D:\\p9"));
    }

    #[test]
    fn recent_remove_deletes_only_that_entry_and_not_the_folder() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let root = s.root.to_string_lossy().into_owned();
        save(&cfg, vec![entry(&root), entry("D:\\other")]).unwrap();

        let left = remove(&cfg, &root.to_uppercase()).unwrap();

        assert_eq!(left, vec![entry("D:\\other")]);
        assert_eq!(load(&cfg), left);
        assert!(s.root.is_dir());
    }

    #[test]
    fn recent_restore_last_opens_the_first_entry() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        save(&cfg, vec![entry(s.root.to_str().unwrap())]).unwrap();

        let ctx = restore_last(&cfg).unwrap();

        assert_eq!(ctx.info().name, "테스트");
    }

    #[test]
    fn recent_restore_last_does_not_fall_back_to_the_second_entry() {
        let s = setup(true);
        let cfg = s.dir.path().join("cfg");
        let missing = s.dir.path().join("없는 폴더");
        let before = vec![entry(missing.to_str().unwrap()), entry(s.root.to_str().unwrap())];
        save(&cfg, before.clone()).unwrap();

        assert!(restore_last(&cfg).is_none());
        assert_eq!(load(&cfg), before);
    }

    #[test]
    fn recent_restore_last_with_empty_list_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(restore_last(dir.path()).is_none());
    }
}
