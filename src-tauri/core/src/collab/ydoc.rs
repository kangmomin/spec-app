//! 편집기 문서 ⇄ yrs 문서. 구조는 `@tiptap/y-tiptap`(y-prosemirror)과 같다:
//! `XmlFragment "body"` 안에 노드마다 `XmlElement`(이름 = 노드 이름, 속성 = XML 속성, null은 넣지 않음),
//! 이어진 글자는 `XmlText` 1개(mark = 서식 속성 `{mark이름: mark속성}`). `Map "meta"`에 편집 가능한 속성 5개.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map as JsonMap, Value};
use yrs::types::text::YChange;
use yrs::types::Attrs;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, Map, MapRef, Number, OffsetKind, Options, Out, ReadTxn, StateVector, Text, Transact, TransactionMut, Update, Xml,
    XmlElementPrelim, XmlFragment, XmlFragmentRef, XmlOut, XmlTextPrelim,
};

use super::markdown::{Mark, NODE_NAMES, Node, mark_rank, normalize};
use crate::docs::{DocStatus, EditableMeta};

pub const BODY: &str = "body";
pub const META: &str = "meta";

pub const META_STATUS: &str = "status";
pub const META_VERSION: &str = "version";
pub const META_FEATURES: &str = "features";
pub const META_RELATED: &str = "related";
pub const META_QA: &str = "qa";

#[derive(Debug, thiserror::Error)]
pub enum CollabError {
    #[error(transparent)]
    Unsupported(#[from] super::markdown::Unsupported),
    #[error("Y update를 읽을 수 없습니다: {0}")]
    InvalidUpdate(String),
}

impl CollabError {
    pub fn code(&self) -> &'static str {
        match self {
            CollabError::Unsupported(_) => super::codes::UNSUPPORTED,
            CollabError::InvalidUpdate(_) => super::codes::BAD_REQUEST,
        }
    }
}

/// 새 Y 문서. client id를 주지 않으면 무작위다(같은 id를 두 문서가 쓰면 update가 섞인다).
pub fn new_doc(client_id: Option<u64>) -> Doc {
    let mut options = match client_id {
        Some(id) => Options::with_client_id(yrs::block::ClientID::new(id)),
        None => Options::default(),
    };
    // Why: 편집기(JS)와 같은 글자 위치 단위(UTF-16)를 쓴다.
    options.offset_kind = OffsetKind::Utf16;
    Doc::with_options(options)
}

/// 편집기 문서를 빈 Y 문서의 body에 쓴다.
pub fn write_body(doc: &Doc, node: &Node) {
    let fragment = doc.get_or_insert_xml_fragment(BODY);
    let mut txn = doc.transact_mut();
    write_children(&mut txn, &fragment, node.children());
}

fn write_children<F: XmlFragment>(txn: &mut TransactionMut, parent: &F, nodes: &[Node]) {
    let at = parent.len(txn);
    insert_children(txn, parent, at, nodes);
}

fn insert_children<F: XmlFragment>(txn: &mut TransactionMut, parent: &F, mut at: u32, nodes: &[Node]) {
    let mut i = 0;
    while i < nodes.len() {
        if nodes[i].kind == "text" {
            let text = parent.insert(txn, at, XmlTextPrelim::new(""));
            at += 1;
            while i < nodes.len() && nodes[i].kind == "text" {
                let chunk = nodes[i].text.as_deref().unwrap_or("");
                let len = text.len(txn);
                text.insert_with_attributes(txn, len, chunk, marks_to_attrs(nodes[i].marks.as_deref().unwrap_or(&[])));
                i += 1;
            }
            continue;
        }
        let node = &nodes[i];
        let element = parent.insert(txn, at, XmlElementPrelim::empty(node.kind.as_str()));
        at += 1;
        for (key, value) in node.attrs.iter().flatten() {
            if !value.is_null() {
                element.insert_attribute(txn, key.as_str(), json_to_any(value));
            }
        }
        write_children(txn, &element, node.children());
        i += 1;
    }
}

// Why: 앞·뒤의 같은 블록을 지우고 다시 만들면 그 블록에 동시에 쓴 다른 사람의 글자가 사라진다. 가운데 구간만 바꾼다.
pub fn replace_body(doc: &Doc, node: &Node) -> bool {
    let mut target = node.clone();
    normalize(&mut target);
    let new = target.children();
    let fragment = doc.get_or_insert_xml_fragment(BODY);
    let mut txn = doc.transact_mut();
    // Why: 자식 1개를 읽어 블록 1개가 나와야 비교할 수 있다. 0개(빈 모르는 노드)·여러 개는 다른 것으로 본다.
    let old: Vec<Option<Node>> = fragment
        .children(&txn)
        .map(|child| {
            let mut nodes = read_children(&txn, std::iter::once(child), false);
            (nodes.len() == 1).then(|| {
                let mut n = nodes.remove(0);
                normalize(&mut n);
                n
            })
        })
        .collect();
    let same = |o: &Option<Node>, n: &Node| o.as_ref() == Some(n);
    let prefix = old.iter().zip(new).take_while(|(o, n)| same(o, n)).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(o, n)| same(o, n)).count();
    let removed = old.len() - prefix - suffix;
    let inserted = &new[prefix..new.len() - suffix];
    if removed == 0 && inserted.is_empty() {
        return false;
    }
    if removed > 0 {
        fragment.remove_range(&mut txn, prefix as u32, removed as u32);
    }
    insert_children(&mut txn, &fragment, prefix as u32, inserted);
    true
}

fn marks_to_attrs(marks: &[Mark]) -> Attrs {
    let mut attrs = Attrs::new();
    for mark in marks {
        let value = mark.attrs.as_ref().map_or_else(|| Any::Map(Arc::new(HashMap::new())), |a| json_to_any(&Value::Object(a.clone())));
        attrs.insert(Arc::from(mark.kind.as_str()), value);
    }
    attrs
}

fn json_to_any(value: &Value) -> Any {
    match value {
        Value::Null => Any::Null,
        Value::Bool(b) => Any::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Any::Number(Number::Int(i)),
            None => Any::Number(Number::Float(n.as_f64().unwrap_or(0.0))),
        },
        Value::String(s) => Any::String(Arc::from(s.as_str())),
        Value::Array(items) => Any::Array(items.iter().map(json_to_any).collect::<Vec<_>>().into()),
        Value::Object(map) => Any::Map(Arc::new(map.iter().map(|(k, v)| (k.clone(), json_to_any(v))).collect())),
    }
}

fn any_to_json(any: &Any) -> Value {
    match any {
        Any::Null | Any::Undefined => Value::Null,
        Any::Bool(b) => Value::Bool(*b),
        Any::Number(Number::Int(i)) => Value::from(*i),
        // Why: JS 숫자는 정수와 실수를 나누지 않는다. 정수 값이면 정수로 돌려 JSON 비교가 맞게 한다.
        Any::Number(Number::Float(f)) if f.fract() == 0.0 && f.abs() < 9.0e15 => Value::from(*f as i64),
        Any::Number(Number::Float(f)) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Any::String(s) => Value::String(s.to_string()),
        Any::Buffer(b) => Value::Array(b.iter().map(|x| Value::from(*x)).collect()),
        Any::Array(items) => Value::Array(items.iter().map(any_to_json).collect()),
        Any::Map(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), any_to_json(v))).collect()),
    }
}

fn out_to_json(out: &Out) -> Value {
    match out {
        Out::Any(any) => any_to_json(any),
        _ => Value::Null,
    }
}

/// Y body → 편집기 문서(ProseMirror가 Y에서 만드는 모양, 기본 속성 포함).
pub fn read_body<T: ReadTxn>(txn: &T, fragment: &XmlFragmentRef) -> Node {
    let mut doc = Node::with_content("doc", read_children(txn, fragment.children(txn), false));
    normalize(&mut doc);
    doc
}

pub fn body_node(doc: &Doc) -> Node {
    let fragment = doc.get_or_insert_xml_fragment(BODY);
    let txn = doc.transact();
    read_body(&txn, &fragment)
}

fn read_children<T: ReadTxn>(txn: &T, children: impl Iterator<Item = XmlOut>, inline: bool) -> Vec<Node> {
    let mut out = Vec::new();
    for child in children {
        match child {
            XmlOut::Text(text) => {
                let mut texts = Vec::new();
                for diff in text.diff(txn, YChange::identity) {
                    let Out::Any(Any::String(chunk)) = &diff.insert else { continue };
                    let marks = diff
                        .attributes
                        .iter()
                        .flat_map(|attrs| attrs.iter())
                        .filter_map(|(name, value)| {
                            // Why: 겹친 같은 종류 mark는 `이름--해시`로 저장된다. 편집기가 모르는 mark는 버린다.
                            let kind = name.split("--").next().unwrap_or(name);
                            (mark_rank(kind) != usize::MAX).then(|| Mark {
                                kind: kind.to_string(),
                                attrs: match any_to_json(value) {
                                    Value::Object(map) if !map.is_empty() => Some(map),
                                    _ => None,
                                },
                            })
                        })
                        .collect();
                    texts.push(Node::text(chunk, marks));
                }
                if inline {
                    out.extend(texts);
                } else if !texts.is_empty() {
                    out.push(Node::with_content("paragraph", texts));
                }
            }
            XmlOut::Element(element) => {
                let kind = element.tag().to_string();
                let children = read_children(txn, element.children(txn), is_textblock(&kind));
                if !NODE_NAMES.contains(&kind.as_str()) || kind == "text" || kind == "doc" {
                    // Why: 편집기가 모르는 노드는 글자로 낮춘다(내용을 잃지 않고 저장할 수 있게).
                    let text = plain_text(&children);
                    if text.is_empty() {
                        continue;
                    }
                    let node = Node::text(&text, Vec::new());
                    out.push(if inline { node } else { Node::with_content("paragraph", vec![node]) });
                    continue;
                }
                let mut attrs = JsonMap::new();
                for (key, value) in element.attributes(txn) {
                    attrs.insert(key.to_string(), out_to_json(&value));
                }
                let mut node = Node::with_content(&kind, children);
                node.attrs = Some(attrs);
                out.push(node);
            }
            XmlOut::Fragment(fragment) => out.extend(read_children(txn, fragment.children(txn), inline)),
        }
    }
    out
}

fn is_textblock(kind: &str) -> bool {
    matches!(kind, "paragraph" | "heading" | "codeBlock")
}

fn plain_text(nodes: &[Node]) -> String {
    nodes.iter().map(|n| n.text.clone().unwrap_or_else(|| plain_text(n.children()))).collect()
}

/// 전체 상태를 v1 update로 쓴다.
pub fn encode_state(doc: &Doc) -> Vec<u8> {
    doc.transact().encode_state_as_update_v1(&StateVector::default())
}

pub fn apply_update(doc: &Doc, update: &[u8]) -> Result<(), CollabError> {
    let update = Update::decode_v1(update).map_err(|e| CollabError::InvalidUpdate(e.to_string()))?;
    doc.transact_mut().apply_update(update).map_err(|e| CollabError::InvalidUpdate(e.to_string()))
}

pub fn doc_from_update(update: &[u8]) -> Result<Doc, CollabError> {
    let doc = new_doc(None);
    apply_update(&doc, update)?;
    Ok(doc)
}

/// meta 쓰기. 항목마다 따로 두어 동시에 다른 항목을 바꾸면 둘 다 남는다.
pub fn write_meta(doc: &Doc, meta: &EditableMeta) {
    let map = doc.get_or_insert_map(META);
    let mut txn = doc.transact_mut();
    let list = |items: &[String]| Any::Array(items.iter().map(|s| Any::String(Arc::from(s.as_str()))).collect::<Vec<_>>().into());
    map.insert(&mut txn, META_STATUS, Any::String(Arc::from(meta.status.as_str())));
    map.insert(&mut txn, META_VERSION, Any::String(Arc::from(meta.version.as_str())));
    map.insert(&mut txn, META_FEATURES, list(&meta.features));
    map.insert(&mut txn, META_RELATED, list(&meta.related));
    map.insert(&mut txn, META_QA, list(&meta.qa));
}

/// meta 읽기 결과. 값이 없거나 형식이 틀린 항목은 `fallback` 값을 쓰고 그 이름을 `invalid`에 담는다.
#[derive(Debug, Clone, PartialEq)]
pub struct MetaRead {
    pub meta: EditableMeta,
    pub invalid: Vec<&'static str>,
}

pub fn read_meta(doc: &Doc, fallback: &EditableMeta) -> MetaRead {
    let map: MapRef = doc.get_or_insert_map(META);
    let txn = doc.transact();
    let mut invalid = Vec::new();
    let mut get = |key: &'static str| -> Option<Any> {
        match map.get(&txn, key) {
            Some(Out::Any(any)) => Some(any),
            None => None,
            Some(_) => {
                invalid.push(key);
                None
            }
        }
    };
    let text = |any: Option<Any>| match any {
        Some(Any::String(s)) => Ok(Some(s.to_string())),
        None => Ok(None),
        _ => Err(()),
    };
    let list = |any: Option<Any>| match any {
        Some(Any::Array(items)) => items
            .iter()
            .map(|i| match i {
                Any::String(s) => Ok(s.to_string()),
                _ => Err(()),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        None => Ok(None),
        _ => Err(()),
    };
    let raw = [
        (META_STATUS, get(META_STATUS)),
        (META_VERSION, get(META_VERSION)),
        (META_FEATURES, get(META_FEATURES)),
        (META_RELATED, get(META_RELATED)),
        (META_QA, get(META_QA)),
    ];
    let mut meta = fallback.clone();
    for (key, value) in raw {
        let ok = match key {
            META_STATUS => text(value).and_then(|v| match v {
                Some(s) => DocStatus::parse(&s).map(|st| meta.status = st).ok_or(()),
                None => Ok(()),
            }),
            META_VERSION => text(value).map(|v| {
                if let Some(v) = v {
                    meta.version = v;
                }
            }),
            _ => list(value).map(|v| {
                if let Some(v) = v {
                    match key {
                        META_FEATURES => meta.features = v,
                        META_RELATED => meta.related = v,
                        _ => meta.qa = v,
                    }
                }
            }),
        };
        if ok.is_err() {
            invalid.push(key);
        }
    }
    MetaRead { meta, invalid }
}
