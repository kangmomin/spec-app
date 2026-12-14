use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub const TMP_SUFFIX: &str = ".spec-tmp";
const REPLACE_RETRY_DELAYS_MS: [u64; 3] = [30, 60, 120];

// Why: 임시 파일에 쓴 뒤 교체해야 쓰기 중 종료가 원래 파일을 손상하지 않는다.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, bytes, |from, to| fs::rename(from, to))
}

fn write_atomic_with(
    path: &Path,
    bytes: &[u8],
    mut replace: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let tmp = tmp_path(path);
    if let Err(e) = write_synced(File::create(&tmp), bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // Why: 다른 프로그램(백신·동기화 도구)이 파일을 잠깐 열고 있으면 Windows가 교체를 거부한다.
    let mut delays = REPLACE_RETRY_DELAYS_MS.iter();
    loop {
        match replace(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => match delays.next() {
                Some(ms) => thread::sleep(Duration::from_millis(*ms)),
                None => {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
            },
        }
    }
}

pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(TMP_SUFFIX);
    path.with_file_name(name)
}

pub fn create_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(e) = write_synced(Ok(file), bytes) {
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

fn write_synced(file: io::Result<File>, bytes: &[u8]) -> io::Result<()> {
    let mut file = file?;
    file.write_all(bytes)?;
    file.sync_all()
}

// Why: 정리 실패가 프로젝트 열기를 막지 않도록 오류를 무시한다. `.git`과 링크 안은 앱 파일이 아니다.
pub fn remove_tmp_files(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name();
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if name != ".git" {
                remove_tmp_files(&entry.path());
            }
        } else if name.to_string_lossy().ends_with(TMP_SUFFIX) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs;

    #[test]
    fn ac05_atomic_write_replaces_file_and_leaves_no_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("문서.md");
        fs::write(&target, "old").unwrap();

        write_atomic(&target, "새 내용".as_bytes()).unwrap();

        assert_eq!(fs::read_to_string(&target).unwrap(), "새 내용");
        assert!(!tmp_path(&target).exists());
        assert!(tmp_path(&target).to_string_lossy().ends_with("문서.md.spec-tmp"));
    }

    #[test]
    fn ac05_atomic_write_retries_replace_three_times() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.md");
        fs::write(&target, "old").unwrap();
        let calls = Cell::new(0);

        write_atomic_with(&target, b"new", |from, to| {
            calls.set(calls.get() + 1);
            if calls.get() <= 3 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                fs::rename(from, to)
            }
        })
        .unwrap();

        assert_eq!(calls.get(), 4);
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    }

    #[test]
    fn ac05_atomic_write_gives_up_after_three_retries_and_keeps_original() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.md");
        fs::write(&target, "old").unwrap();
        let calls = Cell::new(0);

        let result = write_atomic_with(&target, b"new", |_, _| {
            calls.set(calls.get() + 1);
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });

        assert!(result.is_err());
        assert_eq!(calls.get(), 4);
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert!(!tmp_path(&target).exists());
    }

    #[cfg(windows)]
    #[test]
    fn ac05_atomic_write_fails_safely_while_another_program_locks_file() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.md");
        fs::write(&target, "old").unwrap();
        let _lock = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&target).unwrap();

        assert!(write_atomic(&target, b"new").is_err());

        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert!(!tmp_path(&target).exists());
    }

    #[test]
    fn ac04_create_new_does_not_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.md");
        create_new(&target, b"first").unwrap();

        let err = create_new(&target, b"second").unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");
    }

    #[test]
    fn ac02_remove_tmp_files_removes_only_spec_tmp_outside_git() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("docs/수강")).unwrap();
        fs::create_dir_all(root.join(".spec")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("docs/수강/a.md"), "keep").unwrap();
        fs::write(root.join("docs/수강/a.md.spec-tmp"), "x").unwrap();
        fs::write(root.join(".spec/config.json.spec-tmp"), "x").unwrap();
        fs::write(root.join(".git/b.spec-tmp"), "x").unwrap();

        remove_tmp_files(root);

        assert!(root.join("docs/수강/a.md").exists());
        assert!(!root.join("docs/수강/a.md.spec-tmp").exists());
        assert!(!root.join(".spec/config.json.spec-tmp").exists());
        assert!(root.join(".git/b.spec-tmp").exists());
    }
}
