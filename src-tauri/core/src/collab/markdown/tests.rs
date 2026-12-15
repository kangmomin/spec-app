use serde::Deserialize;

use super::*;

/// 편집기(TS)가 만든 기준 사례. 만드는 법은 `scripts/gen-collab-cases.mjs` 머리말.
const CASES: &str = include_str!("../../../../../contract/collab/cases.json");

#[derive(Deserialize)]
pub(crate) struct Case {
    pub name: String,
    pub markdown: String,
    pub json: Option<Node>,
    pub canonical: Option<String>,
    pub supported: bool,
}

pub(crate) fn cases() -> Vec<Case> {
    serde_json::from_str(CASES).expect("cases.json")
}

fn report(failures: Vec<String>) {
    assert!(failures.is_empty(), "{}개 사례가 다릅니다:\n{}", failures.len(), failures.join("\n\n"));
}

fn show(node: &Node) -> String {
    serde_json::to_string(node).unwrap_or_default()
}

#[test]
fn ct02_parse_matches_editor_json() {
    let mut failures = Vec::new();
    for case in cases().iter().filter(|c| c.supported) {
        let expected = case.json.as_ref().expect("supported case has json");
        match parse(&case.markdown) {
            Ok(doc) if &doc == expected => {}
            Ok(doc) => failures.push(format!("[{}] {:?}\n  rust: {}\n  ts:   {}", case.name, case.markdown, show(&doc), show(expected))),
            Err(e) => failures.push(format!("[{}] {:?}\n  rust: {e}", case.name, case.markdown)),
        }
    }
    report(failures);
}

#[test]
fn ct02_serialize_matches_editor_canonical() {
    let mut failures = Vec::new();
    for case in cases().iter().filter(|c| c.supported) {
        let (Some(json), Some(canonical)) = (&case.json, &case.canonical) else { panic!("{}", case.name) };
        let out = serialize(json);
        if &out != canonical {
            failures.push(format!("[{}]\n  rust: {out:?}\n  ts:   {canonical:?}", case.name));
        }
    }
    report(failures);
}

#[test]
fn ct02_canonical_reads_back_to_same_doc() {
    let mut failures = Vec::new();
    for case in cases().iter().filter(|c| c.supported) {
        let (Some(json), Some(canonical)) = (&case.json, &case.canonical) else { continue };
        match parse(canonical) {
            Ok(doc) if &doc == json => {}
            Ok(doc) => failures.push(format!("[{}] {canonical:?}\n  rust: {}\n  ts:   {}", case.name, show(&doc), show(json))),
            Err(e) => failures.push(format!("[{}] {canonical:?}\n  rust: {e}", case.name)),
        }
    }
    report(failures);
}

#[test]
fn ct02_support_matches_editor() {
    let mut failures = Vec::new();
    for case in cases() {
        let rust = crate::collab::check(&case.markdown);
        if rust.is_ok() != case.supported {
            let why = rust.err().map(|e| e.0).unwrap_or_default();
            failures.push(format!("[{}] {:?}\n  rust: {} {why}\n  ts:   {}", case.name, case.markdown, !case.supported, case.supported));
        }
    }
    report(failures);
}

#[test]
fn ct02_empty_and_whitespace_documents_open_as_one_paragraph() {
    for md in ["", "\n", "\n\n\n"] {
        assert_eq!(parse(md).unwrap().children(), [Node::new("paragraph")], "{md:?}");
    }
    assert_eq!(serialize(&parse("").unwrap()), "");
}

fn texts(md: &str) -> Vec<String> {
    fn walk(node: &Node, out: &mut Vec<String>) {
        if let Some(t) = &node.text {
            out.push(t.clone());
        } else if node.kind == "hardBreak" {
            out.push("BR".into());
        }
        node.children().iter().for_each(|c| walk(c, out));
    }
    let mut out = Vec::new();
    walk(&parse(md).unwrap(), &mut out);
    out
}

#[test]
fn ct02_continuation_whitespace_follows_editor() {
    // Why: 편집기(marked)는 게으른 이어짐 줄의 들여쓰기를 그대로 두고, 번호 항목은 `숫자 길이 + 1`칸만 지운다.
    assert_eq!(texts("- a  \n b"), ["a", "BR", " b"]);
    assert_eq!(texts("- a  \n   b"), ["a", "BR", " b"]);
    assert_eq!(texts("1. a\n   b"), ["a\n b"]);
    assert_eq!(texts("10. a  \n    b"), ["a", "BR", " b"]);
    assert_eq!(texts("- [ ] a\n    b"), ["a\nb"]);
    assert_eq!(texts("a  \n \\~b"), ["a", "BR", " ~b"]);
}

#[test]
fn ct02_structures_the_editor_reads_differently_are_unsupported() {
    let cases = [
        "1. 단계\n\n   ```bash\n   npm i\n   ```",
        "1. a\n   - [ ] b\n   - [ ] c",
        "1. a\n   - b\n     c",
        "1. a\n   6. b",
        "- a  \n#b",
        "- a\n<u>b</u>",
        "- [ ] a\nb",
    ];
    for md in cases {
        assert!(parse(md).is_err(), "{md:?}");
    }
    assert!(parse("1. a\n   - [ ] b").is_ok());
    assert!(parse("1. a\n   - b\n   - c").is_ok());
}

#[test]
fn ct02_unsupported_markdown_is_rejected() {
    for md in ["![그림](a.png)", "<div>x</div>", "a[^1]\n\n[^1]: 각주", "[a][r]\n\n[r]: https://x.y", "**`a`**", "a <span>b</span>"] {
        assert!(!crate::collab::is_supported(md), "{md:?}");
    }
}
