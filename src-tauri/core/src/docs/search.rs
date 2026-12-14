use serde::Serialize;

use super::{EntryKind, TreeNode, read_doc, tree};
use crate::error::{AppError, Result};
use crate::project::ProjectCtx;
use crate::relpath::RelPath;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchMatch {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub id: Option<String>,
    pub title: Option<String>,
    pub matches: Vec<SearchMatch>,
}

// Why: 같은 말이 많은 문서 1개가 결과를 지나치게 크게 만들지 않게 한다.
pub const MAX_MATCHES_PER_DOC: usize = 10;

pub fn search(ctx: &ProjectCtx, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Err(AppError::name_invalid());
    }
    let config = ctx.load_config()?;
    let nodes = tree::build(ctx.docs_dir(), &RelPath::root(), &config)?;
    let mut hits = Vec::new();
    collect(ctx, &nodes, &needle, limit, &mut hits);
    Ok(hits)
}

fn collect(ctx: &ProjectCtx, nodes: &[TreeNode], needle: &str, limit: usize, hits: &mut Vec<SearchHit>) {
    for node in nodes {
        if hits.len() >= limit {
            return;
        }
        match node.kind {
            EntryKind::Folder => collect(ctx, node.children.as_deref().unwrap_or_default(), needle, limit, hits),
            EntryKind::Doc => hits.extend(check_doc(ctx, &node.path, needle)),
        }
    }
}

// Why: 트리를 읽은 뒤 다른 프로그램이 지우거나 옮긴 문서는 검색 결과에서 뺀다.
fn check_doc(ctx: &ProjectCtx, path: &str, needle: &str) -> Option<SearchHit> {
    let file = read_doc(ctx, path).ok()?;
    let contains = |s: &str| s.to_lowercase().contains(needle);
    let matches: Vec<SearchMatch> = file
        .body
        .lines()
        .enumerate()
        .filter(|(_, line)| contains(line))
        .take(MAX_MATCHES_PER_DOC)
        .map(|(i, line)| SearchMatch { line: i + 1, text: line.to_string() })
        .collect();
    let (id, title) = file.meta.map(|m| (Some(m.id), Some(m.title))).unwrap_or_default();
    let meta_hit = [&id, &title].into_iter().any(|v| v.as_deref().is_some_and(contains));
    (meta_hit || !matches.is_empty()).then_some(SearchHit { path: file.path, id, title, matches })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::testutil::{new_project, write_doc_file};
    use std::fs;

    fn doc(id: &str, title: &str, body: &str) -> String {
        format!("---\nid: {id}\ntitle: {title}\nstatus: draft\n---\n{body}")
    }

    fn paths(hits: &[SearchHit]) -> Vec<&str> {
        hits.iter().map(|h| h.path.as_str()).collect()
    }

    #[test]
    fn search_finds_docs_by_title_and_body() {
        let t = new_project();
        write_doc_file(&t, "환불.md", &doc("NSI-001", "환불 정책", "결제 후 7일 안에 환불한다.\n"));
        write_doc_file(&t, "결제.md", &doc("NSI-002", "결제", "첫 줄\n두 번째 줄에서 환불을 안내한다.\n"));
        write_doc_file(&t, "강의.md", &doc("NSI-003", "강의", "관계 없음\n"));

        let hits = search(&t.ctx, "환불", 20).unwrap();

        assert_eq!(
            hits,
            vec![
                SearchHit {
                    path: "결제.md".into(),
                    id: Some("NSI-002".into()),
                    title: Some("결제".into()),
                    matches: vec![SearchMatch { line: 2, text: "두 번째 줄에서 환불을 안내한다.".into() }],
                },
                SearchHit {
                    path: "환불.md".into(),
                    id: Some("NSI-001".into()),
                    title: Some("환불 정책".into()),
                    matches: vec![SearchMatch { line: 1, text: "결제 후 7일 안에 환불한다.".into() }],
                },
            ]
        );
    }

    #[test]
    fn search_title_only_match_has_empty_matches() {
        let t = new_project();
        write_doc_file(&t, "a.md", &doc("NSI-001", "수강권 정책", "본문\n"));

        let hits = search(&t.ctx, "수강권", 20).unwrap();

        assert_eq!(paths(&hits), ["a.md"]);
        assert!(hits[0].matches.is_empty());
    }

    #[test]
    fn search_is_case_insensitive_for_title_id_and_body() {
        let t = new_project();
        write_doc_file(&t, "a.md", &doc("ENR-001", "Refund", "Line one\nThe POLICY applies.\r\n"));

        assert_eq!(paths(&search(&t.ctx, "refund", 20).unwrap()), ["a.md"]);
        assert_eq!(paths(&search(&t.ctx, "enr-001", 20).unwrap()), ["a.md"]);
        let hits = search(&t.ctx, "policy", 20).unwrap();
        assert_eq!(hits[0].matches, vec![SearchMatch { line: 2, text: "The POLICY applies.".into() }]);
    }

    #[test]
    fn search_returns_tree_order_and_respects_limit() {
        let t = new_project();
        fs::create_dir(t.docs().join("수강")).unwrap();
        write_doc_file(&t, "가.md", &doc("NSI-001", "가", "공통\n"));
        write_doc_file(&t, "나.md", &doc("NSI-002", "나", "공통\n"));
        write_doc_file(&t, "수강/다.md", &doc("NSI-003", "다", "공통\n"));

        assert_eq!(paths(&search(&t.ctx, "공통", 20).unwrap()), ["수강/다.md", "가.md", "나.md"]);
        assert_eq!(paths(&search(&t.ctx, "공통", 2).unwrap()), ["수강/다.md", "가.md"]);
        assert!(search(&t.ctx, "공통", 0).unwrap().is_empty());
    }

    #[test]
    fn search_without_match_returns_empty() {
        let t = new_project();
        write_doc_file(&t, "a.md", &doc("NSI-001", "개요", "본문\n"));

        assert!(search(&t.ctx, "없는 말", 20).unwrap().is_empty());
    }

    #[test]
    fn search_rejects_empty_query() {
        let t = new_project();
        for query in ["", "   ", "\n"] {
            assert_eq!(search(&t.ctx, query, 20).unwrap_err().code, ErrorCode::NameInvalid, "{query:?}");
        }
    }

    #[test]
    fn search_meta_error_doc_searches_raw_text() {
        let t = new_project();
        write_doc_file(&t, "깨진.md", "# front matter 없음\n결제 안내\n");

        let hits = search(&t.ctx, "결제", 20).unwrap();

        assert_eq!(
            hits,
            vec![SearchHit {
                path: "깨진.md".into(),
                id: None,
                title: None,
                matches: vec![SearchMatch { line: 2, text: "결제 안내".into() }],
            }]
        );
    }

    #[test]
    fn search_skips_hidden_entries_and_non_doc_files() {
        let t = new_project();
        write_doc_file(&t, ".숨김/a.md", &doc("NSI-001", "a", "공통\n"));
        write_doc_file(&t, ".hidden.md", &doc("NSI-002", "b", "공통\n"));
        write_doc_file(&t, "메모.txt", "공통\n");

        assert!(search(&t.ctx, "공통", 20).unwrap().is_empty());
    }

    #[test]
    fn search_caps_matched_lines_per_doc() {
        let t = new_project();
        let body: String = (0..MAX_MATCHES_PER_DOC + 5).map(|i| format!("공통 {i}\n")).collect();
        write_doc_file(&t, "a.md", &doc("NSI-001", "a", &body));

        let hits = search(&t.ctx, "공통", 20).unwrap();

        assert_eq!(hits[0].matches.len(), MAX_MATCHES_PER_DOC);
        assert_eq!(hits[0].matches[0], SearchMatch { line: 1, text: "공통 0".into() });
    }

    #[test]
    fn contract_search_hit_serializes_like_plan() {
        let hit = SearchHit {
            path: "a.md".into(),
            id: None,
            title: Some("t".into()),
            matches: vec![SearchMatch { line: 3, text: "x".into() }],
        };
        assert_eq!(
            serde_json::to_value(hit).unwrap(),
            serde_json::json!({ "path": "a.md", "id": null, "title": "t", "matches": [{ "line": 3, "text": "x" }] })
        );
    }
}
