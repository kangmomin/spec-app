use std::fs;
use std::path::Path;

use super::{EntryKind, TreeNode, frontmatter, ids, is_doc_file_name};
use crate::error::Result;
use crate::project::{Config, ProjectCtx};
use crate::relpath::{RelPath, is_valid_segment};

pub fn get_tree(ctx: &ProjectCtx) -> Result<Vec<TreeNode>> {
    let config = ctx.load_config()?;
    build(ctx.docs_dir(), &RelPath::root(), &config)
}

// Why: `.` 시작 항목(.git, .spec, .gitkeep)과 링크는 앱 문서가 아니다. 링크는 문서 위치 밖을 가리킬 수 있다.
pub fn build(dir: &Path, rel: &RelPath, config: &Config) -> Result<Vec<TreeNode>> {
    let mut nodes = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        if !is_valid_segment(&name) || kind.is_symlink() {
            continue;
        }
        let path = rel.join(&name);
        if kind.is_dir() {
            nodes.push(TreeNode {
                kind: EntryKind::Folder,
                name,
                prefix: Some(ids::folder_prefix(config, &path)),
                id: None,
                title: None,
                meta_error: false,
                children: Some(build(&entry.path(), &path, config)?),
                path: path.as_str().to_string(),
            });
        } else if kind.is_file() && is_doc_file_name(&name) {
            let meta = fs::read(entry.path()).ok().and_then(|bytes| frontmatter::parse(&bytes).ok().map(|p| p.meta));
            nodes.push(TreeNode {
                kind: EntryKind::Doc,
                name,
                path: path.as_str().to_string(),
                prefix: None,
                meta_error: meta.is_none(),
                id: meta.as_ref().map(|m| m.id.clone()),
                title: meta.map(|m| m.title),
                children: None,
            });
        }
    }
    nodes.sort_by(|a, b| (a.kind != EntryKind::Folder, &a.name).cmp(&(b.kind != EntryKind::Folder, &b.name)));
    Ok(nodes)
}

pub fn collect_ids(nodes: &[TreeNode], out: &mut Vec<String>) {
    for node in nodes {
        if let Some(id) = &node.id {
            out.push(id.clone());
        }
        if let Some(children) = &node.children {
            collect_ids(children, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::EntryKind;
    use crate::testutil::{new_project, write_doc_file};
    use std::fs;

    fn names(nodes: &[TreeNode]) -> Vec<&str> {
        nodes.iter().map(|n| n.name.as_str()).collect()
    }

    const VALID: &str = "---\nid: NSI-001\ntitle: 개요\nstatus: draft\n---\n본문\n";

    #[test]
    fn ac02_tree_lists_folders_first_then_docs_by_name() {
        let t = new_project();
        fs::create_dir(t.docs().join("수강")).unwrap();
        fs::create_dir(t.docs().join("결제")).unwrap();
        write_doc_file(&t, "하위.md", VALID);
        write_doc_file(&t, "개요.md", VALID);
        write_doc_file(&t, "수강/수강권.md", "---\nid: ENR-001\ntitle: 수강권\nstatus: review\n---\n");

        let tree = get_tree(&t.ctx).unwrap();

        assert_eq!(names(&tree), ["결제", "수강", "개요.md", "하위.md"]);
        let folder = &tree[1];
        assert_eq!(folder.kind, EntryKind::Folder);
        assert_eq!(folder.path, "수강");
        assert_eq!(folder.id, None);
        let doc = &folder.children.as_ref().unwrap()[0];
        assert_eq!(
            doc,
            &TreeNode {
                kind: EntryKind::Doc,
                name: "수강권.md".into(),
                path: "수강/수강권.md".into(),
                prefix: None,
                id: Some("ENR-001".into()),
                title: Some("수강권".into()),
                meta_error: false,
                children: None,
            }
        );
        assert_eq!(tree[0].children, Some(vec![]));
    }

    #[test]
    fn ac03_tree_hides_dot_entries_and_non_md_files() {
        let t = new_project();
        fs::create_dir(t.docs().join(".숨김")).unwrap();
        write_doc_file(&t, ".숨김/a.md", VALID);
        write_doc_file(&t, ".hidden.md", VALID);
        write_doc_file(&t, "그림.png", "x");
        write_doc_file(&t, "a.md.spec-tmp", "x");
        write_doc_file(&t, "README.MD", VALID);

        let tree = get_tree(&t.ctx).unwrap();

        assert_eq!(names(&tree), ["README.MD"]);
    }

    #[test]
    fn ec17_tree_marks_meta_error_doc_with_null_id_and_title() {
        let t = new_project();
        write_doc_file(&t, "깨진.md", "# front matter 없음\n");

        let tree = get_tree(&t.ctx).unwrap();

        assert_eq!(tree.len(), 1);
        assert!(tree[0].meta_error);
        assert_eq!((tree[0].id.as_deref(), tree[0].title.as_deref()), (None, None));
    }

    #[test]
    fn ac04_tree_folder_prefix_falls_back_to_parent_then_project() {
        let t = new_project();
        crate::docs::create_folder(&t.ctx, "", "수강", "ENR").unwrap();
        fs::create_dir_all(t.docs().join("수강/밖에서")).unwrap();
        fs::create_dir(t.docs().join("결제")).unwrap();

        let tree = get_tree(&t.ctx).unwrap();

        assert_eq!(tree[0].name, "결제");
        assert_eq!(tree[0].prefix.as_deref(), Some("NSI"));
        assert_eq!(tree[1].prefix.as_deref(), Some("ENR"));
        assert_eq!(tree[1].children.as_ref().unwrap()[0].prefix.as_deref(), Some("ENR"));
    }

    #[test]
    fn ac04_collect_ids_flattens_nested_docs() {
        let t = new_project();
        fs::create_dir(t.docs().join("수강")).unwrap();
        write_doc_file(&t, "개요.md", VALID);
        write_doc_file(&t, "수강/a.md", "---\nid: ENR-003\ntitle: a\nstatus: draft\n---\n");
        write_doc_file(&t, "깨진.md", "x");
        let mut ids = Vec::new();

        collect_ids(&get_tree(&t.ctx).unwrap(), &mut ids);

        ids.sort();
        assert_eq!(ids, ["ENR-003", "NSI-001"]);
    }

    #[cfg(windows)]
    #[test]
    fn path_security_tree_skips_junction() {
        let t = new_project();
        let outside = t.root().parent().unwrap().join("밖");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("x.md"), VALID).unwrap();
        crate::testutil::make_junction(&t.docs().join("링크"), &outside);

        let tree = get_tree(&t.ctx).unwrap();

        assert!(tree.is_empty(), "{tree:?}");
    }
}
