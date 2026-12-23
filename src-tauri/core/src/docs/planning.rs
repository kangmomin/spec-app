//! AI 도구(MCP)가 쓰는 글에 개발 흔적(PR·이슈 번호, PR·커밋·이슈 링크, 커밋 해시)이 있는지 찾는다.
//! 기획 문서에는 기획 내용만 둔다. 앱 화면에서 사람이 쓰는 글은 검사하지 않는다.

use super::EditableMeta;
use crate::collab::markdown;
use crate::error::{AppError, ErrorCode, Result};

/// 찾은 개발 흔적. `line`은 1부터 센다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevRef {
    pub line: usize,
    pub found: String,
}

const LINK_SEGMENTS: [&str; 6] = ["/pull/", "/pulls/", "/merge_requests/", "/issues/", "/commit/", "/commits/"];
const PHRASES: [&str; 2] = ["pull request", "merge request"];
const HASH_MIN: usize = 7;
const HASH_MAX: usize = 40;

/// 처음 찾은 개발 흔적 하나를 돌려준다.
pub fn find_dev_ref(text: &str) -> Option<DevRef> {
    text.lines().enumerate().find_map(|(i, line)| find_in_line(line).map(|found| DevRef { line: i + 1, found }))
}

/// 필드(이름, 글)를 차례로 검사하고, 개발 흔적이 있으면 `INVALID_INPUT`으로 거부한다.
pub fn check_planning<'a>(fields: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<()> {
    for (field, text) in fields {
        if let Some(r) = find_dev_ref(text) {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!(
                    "기획 문서에는 PR·이슈 번호, PR·커밋·이슈 링크, 커밋 해시를 쓸 수 없습니다: {field} {}번째 줄 '{}'",
                    r.line, r.found
                ),
            ));
        }
    }
    Ok(())
}

/// 문서 본문과 바꿀 수 있는 속성을 검사한다.
pub fn check_doc(body: &str, meta: &EditableMeta) -> Result<()> {
    check_planning([("body", body)])?;
    // Why: 저장은 정규 Markdown으로 한다. `&#35;12`처럼 쓰면 원문은 통과해도 저장한 문서에는 `#12`가 보인다.
    if let Ok(doc) = markdown::parse(body) {
        check_planning([("body", markdown::serialize(&doc).as_str())])?;
    }
    // Why: related는 문서 ID 목록이다. 프로젝트 접두어가 `PR`이면 `PR-001`도 정상 문서 ID다.
    let related = meta.related.iter().filter(|v| !is_doc_id(v));
    let lists = [("features", meta.features.iter().collect::<Vec<_>>()), ("related", related.collect()), ("qa", meta.qa.iter().collect())];
    let items = lists.into_iter().flat_map(|(name, list)| list.into_iter().map(move |v| (name, v.as_str())));
    check_planning(std::iter::once(("version", meta.version.as_str())).chain(items))
}

fn is_doc_id(v: &str) -> bool {
    v.split_once('-').is_some_and(|(prefix, number)| {
        (2..=5).contains(&prefix.len())
            && prefix.bytes().all(|b| b.is_ascii_uppercase())
            && !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
    })
}

fn find_in_line(line: &str) -> Option<String> {
    find_link(line).or_else(|| find_phrase(line)).or_else(|| find_number(line)).or_else(|| find_hash(line))
}

// Why: 한 줄에 링크가 여럿일 수 있으므로 http(s)://가 나오는 곳마다 따로 본다. Markdown 괄호·꺾쇠에서 링크가 끝난다.
fn find_link(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let starts = lower.match_indices("http://").chain(lower.match_indices("https://")).map(|(i, _)| i);
    let mut found: Vec<(usize, String)> = starts
        .filter_map(|start| {
            let rest = &lower[start..];
            let len = rest.find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | ']' | '<' | '"' | '\'')).unwrap_or(rest.len());
            let url = &rest[..len];
            LINK_SEGMENTS.iter().any(|s| url.contains(s)).then(|| (start, line[start..start + len].to_string()))
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, url)| url)
}

fn find_phrase(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    PHRASES.iter().find(|p| lower.contains(*p)).map(|p| p.to_string())
}

// Why: 앞 글자가 영숫자면 단어의 일부(`abc#1`, `spring 2`)이고, `&`면 HTML 문자 참조(`&#123;`)다.
// 다만 `owner/repo#12`처럼 저장소를 붙인 번호는 잡는다. 숫자 뒤에 영문이 이어지면(`#1A73E8` 색상) 번호가 아니다.
fn find_number(line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let word_before = |i: usize| i > 0 && (chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '&');
    // URL의 `#` 뒤(`/docs#1`)는 문서 안 위치라서 `:`가 있는 낱말은 저장소 표기로 보지 않는다.
    let repo_before = |i: usize| {
        let token: Vec<&char> = chars[..i].iter().rev().take_while(|c| !c.is_whitespace()).collect();
        token.contains(&&'/') && !token.contains(&&':')
    };
    // 숫자 개수. 숫자 뒤에 영문이 붙으면 0.
    let number_at = |j: usize| {
        let n = chars[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        let alpha_after = chars.get(j + n).is_some_and(|c| c.is_ascii_alphabetic());
        if alpha_after { 0 } else { n }
    };
    for i in 0..chars.len() {
        if chars[i] == '#' && (!word_before(i) || (chars[i - 1] != '&' && repo_before(i))) {
            let n = number_at(i + 1);
            if n > 0 {
                return Some(chars[i..i + 1 + n].iter().collect());
            }
        }
        if i + 1 < chars.len() && chars[i].eq_ignore_ascii_case(&'p') && chars[i + 1].eq_ignore_ascii_case(&'r') && !word_before(i) {
            // `PR12`, `PR 12`, `PR\t12`, `PR-12`, `PR #12`, `PR#12`
            let mut j = i + 2;
            while j < chars.len() && matches!(chars[j], ' ' | '\t' | '-' | '#') {
                j += 1;
            }
            let n = number_at(j);
            if n > 0 {
                return Some(chars[i..j + n].iter().collect());
            }
        }
    }
    None
}

// Why: 숫자만 있는 단어(날짜, 전화번호)와 글자만 있는 단어(`deadbeef`)는 막지 않으려고 숫자와 a-f가 모두 있어야 해시로 본다.
fn find_hash(line: &str) -> Option<String> {
    line.split(|c: char| !c.is_ascii_alphanumeric()).find_map(|word| {
        let hex = (HASH_MIN..=HASH_MAX).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && word.bytes().any(|b| b.is_ascii_digit())
            && word.bytes().any(|b| b.is_ascii_lowercase());
        hex.then(|| word.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::DocStatus;

    fn found(text: &str) -> Option<String> {
        find_dev_ref(text).map(|r| r.found)
    }

    #[test]
    fn finds_dev_refs() {
        assert_eq!(found("관련 #12 참고"), Some("#12".into()));
        assert_eq!(found("PR 3에서 바꿈"), Some("PR 3".into()));
        assert_eq!(found("pr#45"), Some("pr#45".into()));
        assert_eq!(found("PR-7"), Some("PR-7".into()));
        assert_eq!(found("PR #8"), Some("PR #8".into()));
        assert_eq!(found("PR12개"), Some("PR12".into()));
        assert_eq!(
            found("[링크](https://github.com/o/r/pull/4)"),
            Some("https://github.com/o/r/pull/4".into())
        );
        assert_eq!(found("see https://gitlab.com/o/r/-/merge_requests/9"), Some("https://gitlab.com/o/r/-/merge_requests/9".into()));
        assert_eq!(found("http://github.com/o/r/commit/abc"), Some("http://github.com/o/r/commit/abc".into()));
        assert_eq!(found("d03e23b에서 고침"), Some("d03e23b".into()));
        assert_eq!(found("Pull Request를 연다"), Some("pull request".into()));
        assert_eq!(found("Merge request 확인"), Some("merge request".into()));
        assert_eq!(found("#12에서"), Some("#12".into()));
        assert_eq!(found("owner/repo#12 참고"), Some("#12".into()));
        assert_eq!(found("PR    3"), Some("PR    3".into()));
        assert_eq!(found("PR\t3"), Some("PR\t3".into()));
        assert_eq!(
            found("[이슈](http://host/o/r/issues/7)[안내](https://host/help)"),
            Some("http://host/o/r/issues/7".into())
        );
        for seg in ["pulls/1", "issues/2", "commits/3", "merge_requests/4"] {
            let url = format!("https://h/o/r/{seg}");
            assert_eq!(found(&format!("😀 {url} 확인")), Some(url));
        }
        assert_eq!(found("abcdef1"), Some("abcdef1".into()));
        let h40 = "a1".repeat(20);
        assert_eq!(found(&h40), Some(h40.clone()));
    }

    #[test]
    fn passes_planning_text() {
        for text in [
            "# 제목",
            "## 1. 목표",
            "&#123; 문자",
            "우선순위 1",
            "deadbeef",
            "5078997",
            "AUTH-001",
            "v1.2.0",
            "2026-12-23",
            "spring 2 출시",
            "abc#1",
            "print 12",
            "PR 담당자를 정한다",
            "https://example.com/docs/guide",
            "D03E23B",
            "버튼 색상은 #1A73E8",
            "1등은 #1st",
            "https://example.com/docs#1",
            "abcde1",
            &"a1".repeat(20).replace("a1a1", "a1a1a"),
        ] {
            assert_eq!(found(text), None, "{text}");
        }
    }

    #[test]
    fn reports_line_and_field() {
        assert_eq!(find_dev_ref("첫 줄\n둘째 줄 #3"), Some(DevRef { line: 2, found: "#3".into() }));
        let e = check_planning([("title", "좋은 제목"), ("body", "a\nb\nfix 1a2b3c4")]).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(e.message.contains("body 3번째 줄 '1a2b3c4'"), "{}", e.message);
        assert!(check_planning([("body", "기획 내용")]).is_ok());
    }

    #[test]
    fn check_doc_reads_meta_lists() {
        let meta = |qa: &str| EditableMeta {
            status: DocStatus::Draft,
            version: "1.0".into(),
            features: vec!["결제".into()],
            related: vec!["AUTH-001".into()],
            qa: vec![qa.into()],
        };
        assert!(check_doc("본문", &meta("환불 확인")).is_ok());
        let e = check_doc("본문", &meta("PR 5 확인")).unwrap_err();
        assert!(e.message.contains("qa 1번째 줄 'PR 5'"), "{}", e.message);
        let mut m = meta("확인");
        m.related = vec!["PR-001".into()];
        assert!(check_doc("본문", &m).is_ok(), "PR 접두어 문서 ID");
        m.related = vec!["PR 12".into()];
        assert!(check_doc("본문", &m).is_err());
        m.related = vec![];
        m.version = "d03e23b".into();
        assert!(check_doc("본문", &m).unwrap_err().message.contains("version"));
    }

    #[test]
    fn check_doc_reads_saved_markdown() {
        let meta = EditableMeta {
            status: DocStatus::Draft,
            version: String::new(),
            features: vec![],
            related: vec![],
            qa: vec![],
        };
        let e = check_doc("관련 &#35;12", &meta).unwrap_err();
        assert!(e.message.contains("#12"), "{}", e.message);
    }
}
