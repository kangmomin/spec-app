use serde::{Deserialize, Serialize};

use super::markdown::tests::cases;
use super::*;
use crate::docs::DocStatus;

/// Rust가 만든 Y 상태를 편집기가 그대로 여는지 TS가 확인하는 사례(`src/lib/collabCases.test.ts`).
const Y_UPDATES_PATH: &str = "../../contract/collab/y-updates.json";
const Y_UPDATES: &str = include_str!("../../../../contract/collab/y-updates.json");
/// Why: client id를 고정해야 같은 입력에서 같은 바이트가 나와 파일 비교가 된다.
const FIXED_CLIENT_ID: u64 = 7;

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct YCase {
    name: String,
    /// v1 update(hex).
    update: String,
    json: Node,
    canonical: String,
}

fn y_cases() -> Vec<YCase> {
    cases()
        .into_iter()
        .filter(|c| c.supported)
        .map(|c| {
            let update = initial_state(&c.markdown, None, Some(FIXED_CLIENT_ID)).unwrap_or_else(|e| panic!("[{}] {e}", c.name));
            YCase { name: c.name, update: hex::encode(update), json: c.json.expect("json"), canonical: c.canonical.expect("canonical") }
        })
        .collect()
}

fn y_updates_json() -> String {
    let mut text = serde_json::to_string_pretty(&y_cases()).expect("json");
    text.push('\n');
    text
}

/// `cargo test --manifest-path src-tauri/core/Cargo.toml collab::tests::write_y_updates -- --ignored`
#[test]
#[ignore = "사례 파일을 다시 만들 때만 실행"]
fn write_y_updates() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(Y_UPDATES_PATH);
    std::fs::write(path, y_updates_json()).expect("write y-updates.json");
}

/// Why: yrs는 서식 속성을 HashMap 순서로 쓰므로 바이트는 실행마다 다를 수 있다. 내용(사례 목록·읽은 문서)이 같은지 본다.
#[test]
fn ct03_y_updates_file_is_current() {
    let stale = "contract/collab/y-updates.json이 오래되었습니다. write_y_updates를 실행하십시오";
    let file: Vec<YCase> = serde_json::from_str(Y_UPDATES).expect("y-updates.json");
    let expected: Vec<(String, Node, String)> = cases()
        .into_iter()
        .filter(|c| c.supported)
        .map(|c| (c.name, c.json.expect("json"), c.canonical.expect("canonical")))
        .collect();
    assert_eq!(file.len(), expected.len(), "{stale}");
    for (case, (name, json, canonical)) in file.iter().zip(expected) {
        assert_eq!((&case.name, &case.json, &case.canonical), (&name, &json, &canonical), "{stale}");
        let doc = ydoc::doc_from_update(&hex::decode(&case.update).expect("hex")).expect("update");
        assert_eq!(ydoc::body_node(&doc), json, "[{name}] {stale}");
    }
}

#[test]
fn ct03_markdown_to_y_and_back_is_canonical() {
    let mut failures = Vec::new();
    for case in cases().iter().filter(|c| c.supported) {
        let update = match from_markdown(&case.markdown) {
            Ok(update) => update,
            Err(e) => {
                failures.push(format!("[{}] {e}", case.name));
                continue;
            }
        };
        let doc = ydoc::doc_from_update(&update).unwrap();
        let node = ydoc::body_node(&doc);
        if Some(&node) != case.json.as_ref() {
            failures.push(format!("[{}] Y 문서 모양\n  rust: {}\n  ts:   {}", case.name, serde_json::to_string(&node).unwrap(), serde_json::to_string(&case.json).unwrap()));
        }
        let md = update_to_markdown(&update).unwrap();
        if Some(&md) != case.canonical.as_ref() {
            failures.push(format!("[{}] {md:?} != {:?}", case.name, case.canonical));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ct03_unsupported_markdown_has_no_y_state() {
    for case in cases().iter().filter(|c| !c.supported) {
        let err = from_markdown(&case.markdown).expect_err(&case.name);
        assert_eq!(err.code(), codes::UNSUPPORTED);
    }
}

#[test]
fn ct03_y_structure_follows_y_tiptap() {
    use yrs::{GetString, Transact, Xml, XmlFragment, XmlOut};
    let update = from_markdown("# 제목\n\n**굵게** [링크](https://a.b)\n\n- [x] 할 일").unwrap();
    let doc = ydoc::doc_from_update(&update).unwrap();
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    let txn = doc.transact();
    let tags: Vec<String> = body
        .children(&txn)
        .map(|c| match c {
            XmlOut::Element(e) => e.tag().to_string(),
            _ => "?".into(),
        })
        .collect();
    assert_eq!(tags, ["heading", "paragraph", "taskList"]);
    let Some(XmlOut::Element(heading)) = body.get(&txn, 0) else { panic!() };
    assert_eq!(heading.get_attribute(&txn, "level").map(|v| v.to_string(&txn)), Some("1".into()));
    let Some(XmlOut::Text(text)) = heading.get(&txn, 0) else { panic!() };
    assert_eq!(text.get_string(&txn), "제목");
    let Some(XmlOut::Element(para)) = body.get(&txn, 1) else { panic!() };
    let Some(XmlOut::Text(text)) = para.get(&txn, 0) else { panic!() };
    // Why: y-prosemirror는 mark를 XML 서식 태그로 보여 준다(`<bold>굵게</bold>`).
    let shown = text.get_string(&txn);
    assert!(shown.starts_with("<bold>굵게</bold> <link"), "{shown}");
    assert!(shown.contains("href=\"https://a.b\""), "{shown}");
}

#[test]
fn ct03_meta_round_trip_and_invalid_values() {
    use yrs::{Any, Map, Transact};
    let meta = EditableMeta {
        status: DocStatus::Review,
        version: "v1.2".into(),
        features: vec!["결제".into()],
        related: vec!["PAY-001".into(), "LEC-002".into()],
        qa: vec![],
    };
    let update = initial_state("본문", Some(&meta), None).unwrap();
    let doc = ydoc::doc_from_update(&update).unwrap();
    let fallback = EditableMeta { status: DocStatus::Draft, version: String::new(), features: vec![], related: vec![], qa: vec![] };
    let read = ydoc::read_meta(&doc, &fallback);
    assert_eq!(read.meta, meta);
    assert!(read.invalid.is_empty());

    let map = doc.get_or_insert_map(ydoc::META);
    {
        let mut txn = doc.transact_mut();
        map.insert(&mut txn, ydoc::META_STATUS, "done");
        map.insert(&mut txn, ydoc::META_QA, Any::Number(yrs::Number::Int(1)));
        map.insert(&mut txn, ydoc::META_VERSION, Any::Bool(true));
    }
    let read = ydoc::read_meta(&doc, &fallback);
    assert_eq!(read.meta.status, DocStatus::Draft);
    assert_eq!(read.meta.qa, Vec::<String>::new());
    assert_eq!(read.meta.version, "");
    assert_eq!(read.meta.features, meta.features);
    let mut invalid = read.invalid.clone();
    invalid.sort();
    assert_eq!(invalid, [ydoc::META_QA, ydoc::META_STATUS, ydoc::META_VERSION]);

    let empty = ydoc::new_doc(None);
    assert_eq!(ydoc::read_meta(&empty, &fallback), ydoc::MetaRead { meta: fallback.clone(), invalid: vec![] });
}

#[test]
fn ct03_unknown_y_element_degrades_to_text() {
    use yrs::{Text, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim};
    let doc = ydoc::new_doc(None);
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        let image = body.push_back(&mut txn, XmlElementPrelim::empty("mention"));
        let text = image.push_back(&mut txn, XmlTextPrelim::new(""));
        text.insert(&mut txn, 0, "@누구");
        body.push_back(&mut txn, XmlElementPrelim::empty("image"));
    }
    assert_eq!(to_markdown(&doc), "@누구");

    let doc = ydoc::new_doc(None);
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        let text = body.push_back(&mut txn, XmlTextPrelim::new(""));
        let mut attrs = yrs::types::Attrs::new();
        attrs.insert("highlight".into(), yrs::Any::Bool(true));
        text.insert_with_attributes(&mut txn, 0, "맨 글자", attrs);
    }
    assert_eq!(to_markdown(&doc), "맨 글자");
}

#[test]
fn ct03_invalid_update_is_rejected() {
    let err = update_to_markdown(&[0xff, 0x01, 0x02]).unwrap_err();
    assert_eq!(err.code(), codes::BAD_REQUEST);
}
