use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{
    CreatedDoc, DOC_EXT, DocFile, DocMeta, DocStatus, EntryKind, TreeNode, WriteResult, frontmatter, ids, is_doc_file_name,
    sha256_hex, tree, validate_name,
};
use crate::error::{AppError, ErrorCode, Result};
use crate::fsio;
use crate::project::{GITKEEP, ProjectCtx};
use crate::relpath::RelPath;

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn exists_error(e: io::Error) -> AppError {
    if e.kind() == io::ErrorKind::AlreadyExists { AppError::path_exists() } else { e.into() }
}

fn resolve_doc(ctx: &ProjectCtx, path: &str) -> Result<(RelPath, PathBuf)> {
    let rel = RelPath::parse_non_empty(path)?;
    if !is_doc_file_name(rel.name()) {
        return Err(AppError::not_found());
    }
    let fs_path = ctx.resolve_existing(&rel)?;
    if !fs_path.is_file() {
        return Err(AppError::not_found());
    }
    Ok((rel, fs_path))
}

fn key_under(key: &str, folder: &str) -> bool {
    key == folder || key.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

pub fn read_doc(ctx: &ProjectCtx, path: &str) -> Result<DocFile> {
    let (rel, fs_path) = resolve_doc(ctx, path)?;
    let bytes = fs::read(&fs_path)?;
    let hash = sha256_hex(&bytes);
    let path = rel.as_str().to_string();
    Ok(match frontmatter::parse(&bytes) {
        Ok(p) => DocFile { path, meta: Some(p.meta), body: p.body.to_string(), meta_error: None, hash },
        Err(reason) => {
            DocFile { path, meta: None, body: String::from_utf8_lossy(&bytes).into_owned(), meta_error: Some(reason), hash }
        }
    })
}

pub fn write_doc(ctx: &ProjectCtx, path: &str, meta: &DocMeta, body: &str, base_hash: &str) -> Result<WriteResult> {
    let (_, fs_path) = resolve_doc(ctx, path)?;
    let bytes = fs::read(&fs_path)?;
    let disk_hash = sha256_hex(&bytes);
    // Why: 화면이 마지막으로 본 내용과 디스크가 다르면 다른 프로그램의 변경을 덮어쓰게 된다.
    if disk_hash != base_hash {
        return Err(AppError::new(ErrorCode::Conflict, "다른 프로그램이 이 문서를 바꾸었습니다"));
    }
    let parsed = frontmatter::parse(&bytes).map_err(|reason| AppError::new(ErrorCode::FrontmatterInvalid, reason))?;
    let new_bytes = if frontmatter::editable_equal(&parsed.meta, meta) {
        parsed.with_body(body)
    } else {
        let mut mapping = parsed.mapping.clone();
        frontmatter::set_editable(&mut mapping, meta);
        parsed.with_mapping(&mapping, body)?
    };
    if new_bytes == bytes {
        return Ok(WriteResult { hash: disk_hash, written: false });
    }
    fsio::write_atomic(&fs_path, &new_bytes)?;
    Ok(WriteResult { hash: sha256_hex(&new_bytes), written: true })
}

pub fn create_folder(ctx: &ProjectCtx, parent_path: &str, name: &str, prefix: &str) -> Result<TreeNode> {
    let parent = RelPath::parse(parent_path)?;
    let parent_fs = ctx.resolve_dir(&parent)?;
    validate_name(name)?;
    let mut config = ctx.load_config()?;
    ids::check_new_prefix(&config, prefix)?;
    let target = parent_fs.join(name);
    if exists(&target) {
        return Err(AppError::path_exists());
    }
    fs::create_dir(&target).map_err(exists_error)?;
    let rel = parent.join(name);
    config.folder_prefixes.insert(rel.as_str().to_string(), prefix.to_string());
    config.last_numbers.entry(prefix.to_string()).or_insert(0);
    // Why: Git은 빈 폴더를 저장하지 않는다.
    let saved = fsio::create_new(&target.join(GITKEEP), b"").map_err(AppError::from).and_then(|()| ctx.save_config(&config));
    if let Err(e) = saved {
        let _ = fs::remove_dir_all(&target);
        return Err(e);
    }
    Ok(TreeNode {
        kind: EntryKind::Folder,
        name: name.to_string(),
        path: rel.as_str().to_string(),
        prefix: Some(prefix.to_string()),
        id: None,
        title: None,
        meta_error: false,
        children: Some(Vec::new()),
    })
}

pub fn create_doc(ctx: &ProjectCtx, folder_path: &str, title: &str) -> Result<CreatedDoc> {
    let folder = RelPath::parse(folder_path)?;
    let folder_fs = ctx.resolve_dir(&folder)?;
    validate_name(title)?;
    let file_name = format!("{title}{DOC_EXT}");
    let target = folder_fs.join(&file_name);
    // Why: 이름 검사가 실패하면 번호를 쓰지 않는다. 번호는 config에 먼저 저장해야 파일 생성 실패 뒤에도 재사용하지 않는다.
    if exists(&target) {
        return Err(AppError::path_exists());
    }
    let mut config = ctx.load_config()?;
    let prefix = ids::folder_prefix(&config, &folder);
    let mut existing = Vec::new();
    tree::collect_ids(&tree::build(ctx.docs_dir(), &RelPath::root(), &config)?, &mut existing);
    let number = ids::next_number(&config, &prefix, existing.iter().map(String::as_str));
    config.last_numbers.insert(prefix.clone(), number);
    ctx.save_config(&config)?;
    let meta = DocMeta {
        id: ids::format_id(&prefix, number),
        title: title.to_string(),
        status: DocStatus::Draft,
        version: String::new(),
        features: Vec::new(),
        related: Vec::new(),
        qa: Vec::new(),
    };
    let bytes = frontmatter::render(false, &frontmatter::new_mapping(&meta), "")?;
    fsio::create_new(&target, &bytes).map_err(exists_error)?;
    Ok(CreatedDoc { path: folder.join(&file_name).as_str().to_string(), meta })
}

pub fn rename_entry(ctx: &ProjectCtx, path: &str, new_name: &str) -> Result<String> {
    let rel = RelPath::parse_non_empty(path)?;
    let src = ctx.resolve_existing(&rel)?;
    validate_name(new_name)?;
    if src.is_dir() {
        rename_folder(ctx, &rel, &src, new_name)
    } else if src.is_file() && is_doc_file_name(rel.name()) {
        rename_doc(&rel, &src, new_name)
    } else {
        Err(AppError::not_found())
    }
}

// Why: 대소문자만 바꾸면 Windows에서 같은 파일로 보이고 Git이 이 변경을 놓칠 수 있다(미지원).
fn check_rename_target(old_name: &str, new_name: &str, dst: &Path) -> Result<()> {
    if old_name.to_lowercase() == new_name.to_lowercase() || exists(dst) {
        return Err(AppError::path_exists());
    }
    Ok(())
}

fn rename_folder(ctx: &ProjectCtx, rel: &RelPath, src: &Path, new_name: &str) -> Result<String> {
    if rel.name() == new_name {
        return Ok(rel.as_str().to_string());
    }
    let dst = src.with_file_name(new_name);
    check_rename_target(rel.name(), new_name, &dst)?;
    let mut config = ctx.load_config()?;
    let new_rel = rel.parent().join(new_name);
    fs::rename(src, &dst)?;
    let old = rel.as_str();
    let moved: Vec<(String, String)> =
        config.folder_prefixes.iter().filter(|(k, _)| key_under(k, old)).map(|(k, v)| (k.clone(), v.clone())).collect();
    if !moved.is_empty() {
        for (key, prefix) in moved {
            config.folder_prefixes.remove(&key);
            config.folder_prefixes.insert(format!("{}{}", new_rel.as_str(), &key[old.len()..]), prefix);
        }
        if let Err(e) = ctx.save_config(&config) {
            let _ = fs::rename(&dst, src);
            return Err(e);
        }
    }
    Ok(new_rel.as_str().to_string())
}

fn rename_doc(rel: &RelPath, src: &Path, new_name: &str) -> Result<String> {
    let new_file = format!("{new_name}{DOC_EXT}");
    let bytes = fs::read(src)?;
    // Why: 속성을 읽을 수 없는 파일은 내용을 바꾸지 않고 파일 이름만 바꾼다.
    let retitled = match frontmatter::parse(&bytes) {
        Ok(p) if p.meta.title != new_name => {
            let mut mapping = p.mapping.clone();
            frontmatter::set_title(&mut mapping, new_name);
            Some(p.with_mapping(&mapping, p.body)?)
        }
        _ => None,
    };
    if rel.name() == new_file {
        if let Some(b) = retitled {
            fsio::write_atomic(src, &b)?;
        }
        return Ok(rel.as_str().to_string());
    }
    let dst = src.with_file_name(&new_file);
    check_rename_target(rel.name(), &new_file, &dst)?;
    fs::rename(src, &dst)?;
    if let Some(b) = retitled
        && let Err(e) = fsio::write_atomic(&dst, &b)
    {
        let _ = fs::rename(&dst, src);
        return Err(e.into());
    }
    Ok(rel.parent().join(&new_file).as_str().to_string())
}

pub fn move_doc(ctx: &ProjectCtx, path: &str, target_folder_path: &str) -> Result<String> {
    let (rel, src) = resolve_doc(ctx, path)?;
    let target = RelPath::parse(target_folder_path)?;
    let target_fs = ctx.resolve_dir(&target)?;
    let new_rel = target.join(rel.name());
    if new_rel == rel {
        return Ok(rel.as_str().to_string());
    }
    let dst = target_fs.join(rel.name());
    if exists(&dst) {
        return Err(AppError::path_exists());
    }
    fs::rename(&src, &dst)?;
    Ok(new_rel.as_str().to_string())
}

pub fn delete_entry(ctx: &ProjectCtx, path: &str) -> Result<()> {
    let rel = RelPath::parse_non_empty(path)?;
    let target = ctx.resolve_existing(&rel)?;
    if target.is_dir() {
        ensure_only_docs(&target)?;
        let mut config = ctx.load_config()?;
        fs::remove_dir_all(&target)?;
        // Why: lastNumbers는 남겨서 삭제한 폴더의 접두어와 번호를 다시 쓰지 않는다.
        let before = config.folder_prefixes.len();
        config.folder_prefixes.retain(|k, _| !key_under(k, rel.as_str()));
        if config.folder_prefixes.len() != before {
            ctx.save_config(&config)?;
        }
        Ok(())
    } else if target.is_file() && is_doc_file_name(rel.name()) {
        fs::remove_file(&target)?;
        Ok(())
    } else {
        Err(AppError::not_found())
    }
}

// Why: 트리에 보이지 않는 파일(문서 아님, `.` 시작, 링크)을 사용자가 모르게 지우지 않는다.
fn ensure_only_docs(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let file_name = entry.file_name();
        let allowed = match file_name.to_str() {
            Some(GITKEEP) => kind.is_file(),
            Some(name) if !name.starts_with('.') && !kind.is_symlink() => {
                if kind.is_dir() {
                    ensure_only_docs(&entry.path())?;
                    true
                } else {
                    kind.is_file() && is_doc_file_name(name)
                }
            }
            _ => false,
        };
        if !allowed {
            return Err(AppError::new(ErrorCode::PathNotEmpty, "문서가 아닌 파일이 있어서 폴더를 삭제할 수 없습니다"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::{DocStatus, EntryKind, sha256_hex};
    use crate::error::ErrorCode;
    use crate::project::GITKEEP;
    use crate::testutil::{TestProject, commit_count, new_project, read_text, write_doc_file};
    use std::collections::BTreeMap;
    use std::fs;

    fn code<T: std::fmt::Debug>(r: Result<T>) -> ErrorCode {
        r.unwrap_err().code
    }

    fn folder(t: &TestProject, parent: &str, name: &str, prefix: &str) -> TreeNode {
        create_folder(&t.ctx, parent, name, prefix).unwrap()
    }

    fn doc(t: &TestProject, folder: &str, title: &str) -> CreatedDoc {
        create_doc(&t.ctx, folder, title).unwrap()
    }

    fn meta_of(t: &TestProject, path: &str) -> DocMeta {
        read_doc(&t.ctx, path).unwrap().meta.unwrap()
    }

    fn save(t: &TestProject, path: &str, meta: &DocMeta, body: &str) -> Result<WriteResult> {
        let hash = read_doc(&t.ctx, path).unwrap().hash;
        write_doc(&t.ctx, path, meta, body, &hash)
    }


    #[test]
    fn ac03_create_folder_saves_prefix_with_path_key_and_gitkeep() {
        let t = new_project();

        let node = folder(&t, "", "수강", "ENR");

        assert_eq!(
            node,
            TreeNode {
                kind: EntryKind::Folder,
                name: "수강".into(),
                path: "수강".into(),
                prefix: Some("ENR".into()),
                id: None,
                title: None,
                meta_error: false,
                children: Some(vec![]),
            }
        );
        assert!(t.docs().join("수강").join(GITKEEP).is_file());
        let config = t.ctx.load_config().unwrap();
        assert_eq!(config.folder_prefixes, BTreeMap::from([("수강".to_string(), "ENR".to_string())]));
        assert_eq!(config.last_numbers.get("ENR"), Some(&0));
    }

    #[test]
    fn ac03_create_nested_folder_uses_path_as_key() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");

        let node = folder(&t, "수강", "유예 기간", "GRC");

        assert_eq!(node.path, "수강/유예 기간");
        let config = t.ctx.load_config().unwrap();
        assert_eq!(config.folder_prefixes.get("수강/유예 기간").map(String::as_str), Some("GRC"));
    }

    #[test]
    fn ac03_create_folder_rejects_existing_name_missing_parent_and_bad_name() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        assert_eq!(code(create_folder(&t.ctx, "", "수강", "PAY")), ErrorCode::PathExists);
        assert_eq!(code(create_folder(&t.ctx, "", "수강", "ENR")), ErrorCode::PrefixDuplicate);
        assert_eq!(code(create_folder(&t.ctx, "없음", "결제", "PAY")), ErrorCode::NotFound);
        assert_eq!(code(create_folder(&t.ctx, "", "결:제", "PAY")), ErrorCode::NameInvalid);
        assert!(!t.ctx.load_config().unwrap().last_numbers.contains_key("PAY"));
    }

    #[test]
    fn ac03_rename_folder_updates_prefix_keys_of_folder_and_subfolders() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        folder(&t, "수강", "유예", "GRC");
        folder(&t, "", "수강권", "TKT");
        let d = doc(&t, "수강/유예", "유예 기간");

        let new_path = rename_entry(&t.ctx, "수강", "등록").unwrap();

        assert_eq!(new_path, "등록");
        assert!(t.docs().join("등록/유예/유예 기간.md").is_file());
        let config = t.ctx.load_config().unwrap();
        assert_eq!(
            config.folder_prefixes,
            BTreeMap::from([
                ("등록".to_string(), "ENR".to_string()),
                ("등록/유예".to_string(), "GRC".to_string()),
                ("수강권".to_string(), "TKT".to_string()),
            ])
        );
        assert_eq!(meta_of(&t, "등록/유예/유예 기간.md").id, d.meta.id);
    }

    #[test]
    fn ec15_create_folder_rejects_invalid_prefix() {
        let t = new_project();
        for prefix in ["", "enr", "E", "ABCDEF", "E1", "엔알"] {
            assert_eq!(code(create_folder(&t.ctx, "", "수강", prefix)), ErrorCode::PrefixInvalid, "{prefix}");
        }
        assert!(!t.docs().join("수강").exists());
    }

    #[test]
    fn ec15_create_folder_rejects_duplicate_prefix_including_project_and_deleted_folder() {
        let t = new_project();
        folder(&t, "", "결제", "PAY");
        folder(&t, "", "옛 폴더", "OLD");
        delete_entry(&t.ctx, "옛 폴더").unwrap();

        for prefix in ["PAY", "NSI", "OLD"] {
            assert_eq!(code(create_folder(&t.ctx, "", "수강", prefix)), ErrorCode::PrefixDuplicate, "{prefix}");
        }
        assert!(!t.docs().join("수강").exists());
    }


    #[test]
    fn ac04_create_doc_issues_sequential_ids_in_prefix_folder() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");

        let first = doc(&t, "수강", "수강권");
        let second = doc(&t, "수강", "유예기간");

        assert_eq!(first.path, "수강/수강권.md");
        assert_eq!(first.meta.id, "ENR-001");
        assert_eq!(second.meta.id, "ENR-002");
        assert_eq!(meta_of(&t, "수강/수강권.md").id, "ENR-001");
        assert_eq!(t.ctx.load_config().unwrap().last_numbers.get("ENR"), Some(&2));
    }

    #[test]
    fn ac04_root_doc_uses_project_prefix() {
        let t = new_project();

        let d = doc(&t, "", "개요");

        assert_eq!(d.path, "개요.md");
        assert_eq!(d.meta.id, "NSI-001");
    }

    #[test]
    fn ac04_new_doc_has_default_meta_and_empty_body() {
        let t = new_project();

        let d = doc(&t, "", "개요");

        assert_eq!(
            d.meta,
            DocMeta {
                id: "NSI-001".into(),
                title: "개요".into(),
                status: DocStatus::Draft,
                version: String::new(),
                features: vec![],
                related: vec![],
                qa: vec![],
            }
        );
        let file = read_doc(&t.ctx, "개요.md").unwrap();
        assert_eq!(file.meta, Some(d.meta));
        assert_eq!(file.body, "");
        assert_eq!(file.meta_error, None);
    }

    #[test]
    fn ac04_invalid_name_does_not_consume_number() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        doc(&t, "수강", "수강권");

        assert_eq!(code(create_doc(&t.ctx, "수강", "잘못/된")), ErrorCode::NameInvalid);
        assert_eq!(code(create_doc(&t.ctx, "수강", "CON")), ErrorCode::NameInvalid);
        assert_eq!(code(create_doc(&t.ctx, "수강", "수강권")), ErrorCode::PathExists);
        assert_eq!(code(create_doc(&t.ctx, "없는 폴더", "새 문서")), ErrorCode::NotFound);

        assert_eq!(t.ctx.load_config().unwrap().last_numbers.get("ENR"), Some(&1));
        assert_eq!(doc(&t, "수강", "다음").meta.id, "ENR-002");
    }

    #[test]
    fn ac04_folder_without_prefix_uses_nearest_ancestor_or_project_prefix() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        fs::create_dir_all(t.docs().join("수강/밖에서 만든 폴더")).unwrap();
        fs::create_dir_all(t.docs().join("결제")).unwrap();

        assert_eq!(doc(&t, "수강/밖에서 만든 폴더", "a").meta.id, "ENR-001");
        assert_eq!(doc(&t, "결제", "b").meta.id, "NSI-001");
    }

    #[test]
    fn ec16_deleting_highest_doc_does_not_reuse_number() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        doc(&t, "수강", "a");
        let highest = doc(&t, "수강", "b");
        assert_eq!(highest.meta.id, "ENR-002");

        delete_entry(&t.ctx, &highest.path).unwrap();

        assert_eq!(doc(&t, "수강", "c").meta.id, "ENR-003");
    }

    #[test]
    fn ec16_lowered_last_numbers_does_not_reuse_number() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        doc(&t, "수강", "a");
        doc(&t, "수강", "b");
        let mut config = t.ctx.load_config().unwrap();
        config.last_numbers.insert("ENR".into(), 0);
        t.ctx.save_config(&config).unwrap();

        assert_eq!(doc(&t, "수강", "c").meta.id, "ENR-003");
    }


    #[test]
    fn ac05_write_doc_saves_markdown_body_and_keeps_commit_count() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        let before = commit_count(t.root());

        let result = save(&t, &d.path, &d.meta, "# 제목\n\n본문입니다.\n").unwrap();

        assert!(result.written);
        let text = read_text(&t, "개요.md");
        assert!(text.ends_with("---\n# 제목\n\n본문입니다.\n"), "{text}");
        assert_eq!(result.hash, sha256_hex(text.as_bytes()));
        assert_eq!(read_doc(&t.ctx, "개요.md").unwrap().body, "# 제목\n\n본문입니다.\n");
        assert_eq!(commit_count(t.root()), before);
    }

    #[test]
    fn ac05_write_doc_missing_file_returns_not_found_and_creates_nothing() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        fs::remove_file(t.docs().join("개요.md")).unwrap();

        assert_eq!(code(write_doc(&t.ctx, "개요.md", &d.meta, "x", "hash")), ErrorCode::NotFound);
        assert_eq!(code(write_doc(&t.ctx, "없는 폴더/a.md", &d.meta, "x", "hash")), ErrorCode::NotFound);

        assert!(!t.docs().join("개요.md").exists());
        assert!(!t.docs().join("없는 폴더").exists());
    }

    #[test]
    fn ac05_write_doc_hash_mismatch_returns_conflict_and_does_not_write() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        let old_hash = read_doc(&t.ctx, &d.path).unwrap().hash;
        let mut text = read_text(&t, "개요.md");
        text.push_str("다른 프로그램이 쓴 줄\n");
        write_doc_file(&t, "개요.md", &text);

        assert_eq!(code(write_doc(&t.ctx, &d.path, &d.meta, "앱 내용", &old_hash)), ErrorCode::Conflict);

        assert_eq!(read_text(&t, "개요.md"), text);
    }

    #[test]
    fn ac05_write_doc_same_content_returns_written_false() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        save(&t, &d.path, &d.meta, "본문\n").unwrap();
        let file = read_doc(&t.ctx, &d.path).unwrap();
        let modified = fs::metadata(t.docs().join("개요.md")).unwrap().modified().unwrap();

        let result = write_doc(&t.ctx, &d.path, &d.meta, "본문\n", &file.hash).unwrap();

        assert_eq!(result, WriteResult { hash: file.hash, written: false });
        assert_eq!(fs::metadata(t.docs().join("개요.md")).unwrap().modified().unwrap(), modified);
    }

    #[test]
    fn ac05_read_and_write_reject_non_doc_paths() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        write_doc_file(&t, "메모.txt", "x");
        let d = doc(&t, "", "개요");
        assert_eq!(code(read_doc(&t.ctx, "메모.txt")), ErrorCode::NotFound);
        assert_eq!(code(read_doc(&t.ctx, "수강")), ErrorCode::NotFound);
        assert_eq!(code(write_doc(&t.ctx, "메모.txt", &d.meta, "x", &sha256_hex(b"x"))), ErrorCode::NotFound);
        assert_eq!(read_text(&t, "메모.txt"), "x");
    }


    #[test]
    fn ac06_write_doc_round_trips_seven_fields() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        let wanted = DocMeta {
            status: DocStatus::Review,
            version: "v1.1.0".into(),
            features: vec!["결제".into(), "강의".into(), "알림".into()],
            related: vec!["PAY-001".into(), "LEC-002".into()],
            qa: vec!["TC-021".into(), "TC-022".into()],
            ..d.meta.clone()
        };

        save(&t, &d.path, &wanted, "본문\n").unwrap();

        assert_eq!(meta_of(&t, &d.path), wanted);
    }

    #[test]
    fn ac06_write_doc_does_not_change_id_or_title() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        let tampered = DocMeta { id: "HAX-999".into(), title: "다른 제목".into(), status: DocStatus::Approved, ..d.meta.clone() };

        save(&t, &d.path, &tampered, "").unwrap();

        let m = meta_of(&t, &d.path);
        assert_eq!((m.id.as_str(), m.title.as_str(), m.status), ("NSI-001", "개요", DocStatus::Approved));
    }

    #[test]
    fn ac06_write_doc_preserves_unknown_keys_and_order() {
        let t = new_project();
        write_doc_file(&t, "a.md", "---\nauthor: 김기획\nid: NSI-001\nextra:\n  depth: 2\ntitle: a\nstatus: draft\n---\n본문\n");
        let mut m = meta_of(&t, "a.md");
        m.status = DocStatus::Undecided;
        m.qa = vec!["TC-1".into()];

        save(&t, "a.md", &m, "본문\n").unwrap();

        let text = read_text(&t, "a.md");
        let order: Vec<usize> = ["author:", "id:", "extra:", "title:", "status: undecided", "qa:"].iter().map(|k| text.find(k).unwrap()).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
        assert!(text.contains("depth: 2"), "{text}");
    }

    #[test]
    fn ac06_write_doc_keeps_front_matter_text_when_values_unchanged() {
        let t = new_project();
        let original_head = "---\nid: NSI-001 # 문서 번호\ntitle: a\nstatus: review # 검토\nfeatures: [결제, 강의]\n---\n";
        write_doc_file(&t, "a.md", &format!("{original_head}옛 본문\n"));
        let m = meta_of(&t, "a.md");

        save(&t, "a.md", &m, "새 본문\n").unwrap();

        assert_eq!(read_text(&t, "a.md"), format!("{original_head}새 본문\n"));
    }

    #[test]
    fn ac06_status_changes_freely_between_four_values() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        let order = [DocStatus::Approved, DocStatus::Draft, DocStatus::Undecided, DocStatus::Review, DocStatus::Draft, DocStatus::Approved];
        for status in order {
            let m = DocMeta { status, ..meta_of(&t, &d.path) };
            save(&t, &d.path, &m, "").unwrap();
            assert_eq!(meta_of(&t, &d.path).status, status);
        }
    }

    #[test]
    fn ac06_write_doc_special_values_round_trip() {
        let t = new_project();
        let d = doc(&t, "", "no");
        let m = DocMeta {
            version: "001".into(),
            features: vec!["a: b".into(), "yes".into(), "- x".into()],
            related: vec!["001".into()],
            ..d.meta.clone()
        };

        save(&t, &d.path, &m, "").unwrap();

        assert_eq!(meta_of(&t, &d.path), m);
        assert_eq!(meta_of(&t, &d.path).title, "no");
    }

    #[test]
    fn ac06_read_doc_accepts_bom_and_crlf_file() {
        let t = new_project();
        write_doc_file(&t, "a.md", "\u{feff}---\r\nid: NSI-001\r\ntitle: a\r\nstatus: draft\r\n---\r\n본문\r\n");

        let file = read_doc(&t.ctx, "a.md").unwrap();

        assert_eq!(file.meta_error, None);
        assert_eq!(file.meta.unwrap().id, "NSI-001");
        assert_eq!(file.body, "본문\r\n");
    }


    #[test]
    fn ec17_read_doc_meta_error_returns_raw_body_and_null_meta() {
        let t = new_project();
        let cases: [(&str, &[u8]); 4] = [
            ("no-front-matter.md", "# 제목\n본문\n".as_bytes()),
            ("yaml-error.md", "---\nid: [NSI-001\n---\n본문\n".as_bytes()),
            ("missing-field.md", "---\nid: NSI-001\nstatus: draft\n---\n본문\n".as_bytes()),
            ("not-utf8.md", &[b'-', b'-', b'-', b'\n', 0xFF, 0xFE, b'\n', b'-', b'-', b'-', b'\n']),
        ];
        for (name, bytes) in cases {
            fs::write(t.docs().join(name), bytes).unwrap();
            let file = read_doc(&t.ctx, name).unwrap();
            assert_eq!(file.meta, None, "{name}");
            assert!(file.meta_error.as_deref().is_some_and(|e| !e.is_empty()), "{name}");
            assert_eq!(file.body, String::from_utf8_lossy(bytes), "{name}");
            assert_eq!(file.hash, sha256_hex(bytes), "{name}");
        }
    }

    #[test]
    fn ec17_write_doc_rejects_meta_error_file_and_keeps_it() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        write_doc_file(&t, "깨진.md", "# front matter 없음\n");
        let hash = read_doc(&t.ctx, "깨진.md").unwrap().hash;

        assert_eq!(code(write_doc(&t.ctx, "깨진.md", &d.meta, "덮어쓰기", &hash)), ErrorCode::FrontmatterInvalid);

        assert_eq!(read_text(&t, "깨진.md"), "# front matter 없음\n");
    }

    #[test]
    fn ec17_rename_meta_error_doc_keeps_content() {
        let t = new_project();
        write_doc_file(&t, "깨진.md", "---\nid: [\n---\n본문\n");

        let new_path = rename_entry(&t.ctx, "깨진.md", "고친 이름").unwrap();

        assert_eq!(new_path, "고친 이름.md");
        assert_eq!(read_text(&t, "고친 이름.md"), "---\nid: [\n---\n본문\n");
        assert!(!t.docs().join("깨진.md").exists());
    }


    #[test]
    fn ac07_rename_doc_changes_file_name_and_title_keeps_id() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        let d = doc(&t, "수강", "수강권");
        let m = DocMeta { status: DocStatus::Review, ..d.meta.clone() };
        save(&t, &d.path, &m, "본문\n").unwrap();

        let new_path = rename_entry(&t.ctx, &d.path, "수강권 정책").unwrap();

        assert_eq!(new_path, "수강/수강권 정책.md");
        assert!(!t.docs().join("수강/수강권.md").exists());
        let file = read_doc(&t.ctx, &new_path).unwrap();
        let after = file.meta.unwrap();
        assert_eq!((after.id.as_str(), after.title.as_str(), after.status), ("ENR-001", "수강권 정책", DocStatus::Review));
        assert_eq!(file.body, "본문\n");
    }

    #[test]
    fn ac07_rename_to_same_name_returns_same_path() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        folder(&t, "", "수강", "ENR");

        assert_eq!(rename_entry(&t.ctx, &d.path, "개요").unwrap(), "개요.md");
        assert_eq!(rename_entry(&t.ctx, "수강", "수강").unwrap(), "수강");
        assert_eq!(move_doc(&t.ctx, &d.path, "").unwrap(), "개요.md");
    }

    #[test]
    fn ac07_move_doc_keeps_id_and_content() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        folder(&t, "", "결제", "PAY");
        let d = doc(&t, "수강", "환불");
        save(&t, &d.path, &d.meta, "본문\n").unwrap();
        let before = read_text(&t, "수강/환불.md");

        let new_path = move_doc(&t.ctx, &d.path, "결제").unwrap();

        assert_eq!(new_path, "결제/환불.md");
        assert!(!t.docs().join("수강/환불.md").exists());
        assert_eq!(read_text(&t, "결제/환불.md"), before);
        assert_eq!(meta_of(&t, &new_path).id, "ENR-001");
    }

    #[test]
    fn ac07_move_doc_to_root() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        let d = doc(&t, "수강", "환불");

        let new_path = move_doc(&t.ctx, &d.path, "").unwrap();

        assert_eq!(new_path, "환불.md");
        assert_eq!(meta_of(&t, "환불.md").id, "ENR-001");
    }

    #[test]
    fn ac07_korean_nested_paths_rename_and_move() {
        let t = new_project();
        folder(&t, "", "수강 관리", "ENR");
        folder(&t, "수강 관리", "유예 기간", "GRC");
        let d = doc(&t, "수강 관리/유예 기간", "14일 유예");

        let renamed = rename_entry(&t.ctx, &d.path, "14일 유예 정책").unwrap();
        let moved = move_doc(&t.ctx, &renamed, "수강 관리").unwrap();

        assert_eq!(renamed, "수강 관리/유예 기간/14일 유예 정책.md");
        assert_eq!(moved, "수강 관리/14일 유예 정책.md");
        assert_eq!(meta_of(&t, &moved).id, "GRC-001");
    }

    #[test]
    fn ac07_delete_doc_removes_file() {
        let t = new_project();
        let d = doc(&t, "", "개요");

        delete_entry(&t.ctx, &d.path).unwrap();

        assert!(!t.docs().join("개요.md").exists());
        assert_eq!(code(delete_entry(&t.ctx, &d.path)), ErrorCode::NotFound);
    }

    #[test]
    fn ac07_rename_or_move_to_existing_name_returns_path_exists() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        folder(&t, "", "결제", "PAY");
        let a = doc(&t, "수강", "a");
        doc(&t, "수강", "b");
        doc(&t, "결제", "a");
        let a_text = read_text(&t, "수강/a.md");

        assert_eq!(code(rename_entry(&t.ctx, &a.path, "b")), ErrorCode::PathExists);
        assert_eq!(code(rename_entry(&t.ctx, "수강", "결제")), ErrorCode::PathExists);
        assert_eq!(code(move_doc(&t.ctx, &a.path, "결제")), ErrorCode::PathExists);

        assert_eq!(read_text(&t, "수강/a.md"), a_text);
    }

    #[test]
    fn ac07_case_only_rename_returns_path_exists() {
        let t = new_project();
        folder(&t, "", "Policy", "POL");
        let d = doc(&t, "", "Refund");

        assert_eq!(code(rename_entry(&t.ctx, &d.path, "refund")), ErrorCode::PathExists);
        assert_eq!(code(rename_entry(&t.ctx, "Policy", "POLICY")), ErrorCode::PathExists);
        assert!(t.docs().join("Refund.md").is_file());
    }

    #[test]
    fn ac07_rename_rejects_invalid_name() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        for name in ["", "a/b", ".숨김", "끝점.", "NUL"] {
            assert_eq!(code(rename_entry(&t.ctx, &d.path, name)), ErrorCode::NameInvalid, "{name:?}");
        }
    }

    #[test]
    fn ac07_delete_folder_with_non_doc_file_is_rejected() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        doc(&t, "수강", "a");
        fs::create_dir_all(t.docs().join("수강/하위")).unwrap();
        let cases = ["수강/하위/그림.png", "수강/.숨은 파일", "수강/하위/.hidden.md"];
        for file in cases {
            write_doc_file(&t, file, "x");
            assert_eq!(code(delete_entry(&t.ctx, "수강")), ErrorCode::PathNotEmpty, "{file}");
            assert!(t.docs().join("수강/a.md").is_file());
            assert!(t.docs().join(file).is_file());
            fs::remove_file(t.docs().join(file)).unwrap();
        }
        fs::create_dir(t.docs().join("수강/.숨은 폴더")).unwrap();
        assert_eq!(code(delete_entry(&t.ctx, "수강")), ErrorCode::PathNotEmpty);
    }

    #[test]
    fn ac07_delete_folder_removes_docs_and_prefix_keys_keeps_last_numbers() {
        let t = new_project();
        folder(&t, "", "수강", "ENR");
        folder(&t, "수강", "유예", "GRC");
        folder(&t, "", "결제", "PAY");
        doc(&t, "수강", "a");
        doc(&t, "수강/유예", "b");

        delete_entry(&t.ctx, "수강").unwrap();

        assert!(!t.docs().join("수강").exists());
        let config = t.ctx.load_config().unwrap();
        assert_eq!(config.folder_prefixes, BTreeMap::from([("결제".to_string(), "PAY".to_string())]));
        assert_eq!(config.last_numbers.get("ENR"), Some(&1));
        assert_eq!(config.last_numbers.get("GRC"), Some(&1));
    }


    #[test]
    fn path_security_delete_rejects_empty_path() {
        let t = new_project();
        doc(&t, "", "개요");

        assert_eq!(code(delete_entry(&t.ctx, "")), ErrorCode::PathOutsideProject);

        assert!(t.docs().join("개요.md").is_file());
    }

    #[test]
    fn path_security_ops_reject_empty_and_outside_paths() {
        let t = new_project();
        let d = doc(&t, "", "개요");
        for p in ["", "../x.md", ".git/config", "C:/x.md", "a//b.md"] {
            assert_eq!(code(read_doc(&t.ctx, p)), ErrorCode::PathOutsideProject, "read {p:?}");
            assert_eq!(code(write_doc(&t.ctx, p, &d.meta, "", "h")), ErrorCode::PathOutsideProject, "write {p:?}");
            assert_eq!(code(rename_entry(&t.ctx, p, "x")), ErrorCode::PathOutsideProject, "rename {p:?}");
            assert_eq!(code(move_doc(&t.ctx, p, "")), ErrorCode::PathOutsideProject, "move {p:?}");
            assert_eq!(code(delete_entry(&t.ctx, p)), ErrorCode::PathOutsideProject, "delete {p:?}");
        }
        for p in ["..", ".spec", "C:\\"] {
            assert_eq!(code(create_folder(&t.ctx, p, "x", "XYZ")), ErrorCode::PathOutsideProject, "{p:?}");
            assert_eq!(code(create_doc(&t.ctx, p, "x")), ErrorCode::PathOutsideProject, "{p:?}");
            assert_eq!(code(move_doc(&t.ctx, &d.path, p)), ErrorCode::PathOutsideProject, "{p:?}");
        }
    }

    #[test]
    fn path_security_case_mismatched_folder_path_returns_not_found() {
        let t = new_project();
        folder(&t, "", "billing", "PAY");
        let d = doc(&t, "", "개요");
        let config = t.ctx.load_config().unwrap();

        for p in ["Billing", "BILLING", "billing.", "billing "] {
            assert_eq!(code(create_doc(&t.ctx, p, "환불")), ErrorCode::NotFound, "create_doc {p:?}");
            assert_eq!(code(create_folder(&t.ctx, p, "하위", "SUB")), ErrorCode::NotFound, "create_folder {p:?}");
            assert_eq!(code(move_doc(&t.ctx, &d.path, p)), ErrorCode::NotFound, "move_doc {p:?}");
            assert_eq!(code(rename_entry(&t.ctx, p, "결제")), ErrorCode::NotFound, "rename {p:?}");
            assert_eq!(code(delete_entry(&t.ctx, p)), ErrorCode::NotFound, "delete {p:?}");
        }

        assert_eq!(t.ctx.load_config().unwrap(), config);
        assert_eq!(fs::read_dir(t.docs().join("billing")).unwrap().count(), 1, "{GITKEEP}만 있어야 한다");
        assert!(t.docs().join("개요.md").is_file());
        assert_eq!(doc(&t, "billing", "환불").meta.id, "PAY-001");
    }

    #[test]
    fn path_security_case_mismatched_doc_path_returns_not_found() {
        let t = new_project();
        folder(&t, "", "billing", "PAY");
        let d = doc(&t, "billing", "Refund");
        let hash = read_doc(&t.ctx, &d.path).unwrap().hash;
        let text = read_text(&t, "billing/Refund.md");

        for p in ["Billing/Refund.md", "billing/refund.md", "billing/Refund.MD", "billing./Refund.md"] {
            assert_eq!(code(read_doc(&t.ctx, p)), ErrorCode::NotFound, "read {p:?}");
            assert_eq!(code(write_doc(&t.ctx, p, &d.meta, "덮어쓰기", &hash)), ErrorCode::NotFound, "write {p:?}");
            assert_eq!(code(rename_entry(&t.ctx, p, "환불")), ErrorCode::NotFound, "rename {p:?}");
            assert_eq!(code(move_doc(&t.ctx, p, "")), ErrorCode::NotFound, "move {p:?}");
            assert_eq!(code(delete_entry(&t.ctx, p)), ErrorCode::NotFound, "delete {p:?}");
        }

        assert_eq!(read_text(&t, "billing/Refund.md"), text);
        assert_eq!(read_doc(&t.ctx, &d.path).unwrap().hash, hash);
    }

    // Why: macOS에서 만든 파일처럼 한글 이름이 NFD로 저장된 경우를 만든다. 한글 음절만 자모로 나눈다.
    fn nfd_hangul(s: &str) -> String {
        s.chars()
            .flat_map(|c| {
                let Some(i) = (c as u32).checked_sub(0xAC00).filter(|i| *i < 11172) else { return vec![c] };
                let jamo = [0x1100 + i / 588, 0x1161 + i % 588 / 28, 0x11A7 + i % 28];
                jamo.into_iter().take(if i % 28 == 0 { 2 } else { 3 }).filter_map(char::from_u32).collect()
            })
            .collect()
    }

    #[test]
    fn path_security_exact_korean_paths_resolve_in_nfc_and_nfd() {
        let t = new_project();
        let nfd_folder = nfd_hangul("결제 관리");
        let nfd_doc = format!("{nfd_folder}/{}.md", nfd_hangul("환불 정책"));
        assert_ne!(nfd_folder, "결제 관리");
        assert_eq!(nfd_folder.chars().count(), 11);
        fs::create_dir(t.docs().join(&nfd_folder)).unwrap();
        write_doc_file(&t, &nfd_doc, "---\nid: NSI-009\ntitle: 환불 정책\nstatus: draft\n---\n본문\n");
        folder(&t, "", "수강 관리", "ENR");
        let nfc = doc(&t, "수강 관리", "유예 기간");

        let tree = crate::docs::get_tree(&t.ctx).unwrap();
        let tree_paths: Vec<&str> =
            tree.iter().flat_map(|n| n.children.as_deref().unwrap_or_default()).map(|n| n.path.as_str()).collect();
        assert!(tree_paths.contains(&nfd_doc.as_str()), "{tree_paths:?}");
        assert!(tree_paths.contains(&nfc.path.as_str()), "{tree_paths:?}");

        for (path, folder_path) in [(nfd_doc.as_str(), nfd_folder.as_str()), (nfc.path.as_str(), "수강 관리")] {
            let file = read_doc(&t.ctx, path).unwrap();
            let meta = file.meta.unwrap();
            assert!(write_doc(&t.ctx, path, &meta, "새 본문\n", &file.hash).unwrap().written, "{path}");
            create_doc(&t.ctx, folder_path, "새 문서").unwrap();
            let renamed = rename_entry(&t.ctx, path, "바꾼 이름").unwrap();
            let moved = move_doc(&t.ctx, &renamed, "").unwrap();
            delete_entry(&t.ctx, &moved).unwrap();
            delete_entry(&t.ctx, folder_path).unwrap();
            assert!(!t.docs().join(folder_path).exists(), "{folder_path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn path_security_ops_reject_junction_inside_docs() {
        let t = new_project();
        let outside = t.root().parent().unwrap().join("밖");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("x.md"), "---\nid: X-1\ntitle: x\nstatus: draft\n---\n").unwrap();
        crate::testutil::make_junction(&t.docs().join("링크"), &outside);
        let d = doc(&t, "", "개요");

        assert_eq!(code(read_doc(&t.ctx, "링크/x.md")), ErrorCode::PathOutsideProject);
        assert_eq!(code(create_doc(&t.ctx, "링크", "y")), ErrorCode::PathOutsideProject);
        assert_eq!(code(move_doc(&t.ctx, &d.path, "링크")), ErrorCode::PathOutsideProject);
        assert_eq!(code(delete_entry(&t.ctx, "링크/x.md")), ErrorCode::PathOutsideProject);
        assert!(outside.join("x.md").is_file());
    }
}
