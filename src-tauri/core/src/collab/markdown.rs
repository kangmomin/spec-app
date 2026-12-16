//! 편집기 문서 모델(ProseMirror JSON 모양) ⇄ Markdown.
//! 편집기(TS `@tiptap/markdown` + `src/lib/editorExtensions.ts`)와 같은 결과를 내는 것이 목표다.
//! 기준 사례는 `contract/collab/cases.json`(TS가 만든다)이다.

mod parse;
mod render;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub(crate) use parse::census;
pub use parse::{Unsupported, parse};
pub use render::serialize;

pub type Attrs = Map<String, Value>;

/// 편집기 문서의 노드. `editor.getJSON()`과 같은 모양이다(`{type, attrs?, content?, marks?, text?}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attrs: Option<Attrs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<Node>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<Vec<Mark>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attrs: Option<Attrs>,
}

impl Node {
    pub fn new(kind: &str) -> Self {
        Node { kind: kind.to_string(), attrs: None, content: None, marks: None, text: None }
    }

    pub fn with_content(kind: &str, content: Vec<Node>) -> Self {
        Node { content: (!content.is_empty()).then_some(content), ..Node::new(kind) }
    }

    pub fn text(text: &str, marks: Vec<Mark>) -> Self {
        Node { text: Some(text.to_string()), marks: (!marks.is_empty()).then_some(marks), ..Node::new("text") }
    }

    pub fn children(&self) -> &[Node] {
        self.content.as_deref().unwrap_or(&[])
    }

    pub fn attr(&self, key: &str) -> Option<&Value> {
        self.attrs.as_ref().and_then(|a| a.get(key))
    }

    pub fn is_empty_paragraph(&self) -> bool {
        self.kind == "paragraph" && self.children().is_empty()
    }
}

impl Mark {
    pub fn new(kind: &str) -> Self {
        Mark { kind: kind.to_string(), attrs: None }
    }

    pub fn link(href: &str, title: Option<&str>) -> Self {
        let mut attrs = mark_defaults("link").unwrap_or_default();
        attrs.insert("href".into(), href.into());
        attrs.insert("title".into(), title.map_or(Value::Null, Value::from));
        Mark { kind: "link".into(), attrs: Some(attrs) }
    }
}

/// 편집기 schema의 mark 순서. ProseMirror는 이 순서로 mark를 정렬하고, 직렬화는 이 순서로 바깥·안쪽을 정한다.
pub(crate) const MARK_ORDER: [&str; 6] = ["link", "bold", "code", "italic", "strike", "underline"];

pub(crate) fn mark_rank(kind: &str) -> usize {
    MARK_ORDER.iter().position(|m| *m == kind).unwrap_or(usize::MAX)
}

/// 편집기가 아는 블록·인라인 노드 이름(schema 순서).
pub(crate) const NODE_NAMES: [&str; 17] = [
    "paragraph", "blockquote", "bulletList", "codeBlock", "doc", "hardBreak", "heading", "horizontalRule", "listItem",
    "orderedList", "text", "taskList", "taskItem", "table", "tableRow", "tableHeader", "tableCell",
];

/// schema 기본 속성. ProseMirror가 노드를 만들 때 채우는 값과 같다.
pub(crate) fn node_defaults(kind: &str) -> Option<Attrs> {
    let value = match kind {
        "heading" => json!({ "level": 1 }),
        "codeBlock" => json!({ "language": null }),
        "orderedList" => json!({ "start": 1, "type": null }),
        "taskItem" => json!({ "checked": false }),
        "tableHeader" | "tableCell" => json!({ "colspan": 1, "rowspan": 1, "colwidth": null, "align": null }),
        _ => return None,
    };
    value.as_object().cloned()
}

pub(crate) fn mark_defaults(kind: &str) -> Option<Attrs> {
    match kind {
        "link" => json!({ "href": null, "target": "_blank", "rel": "noopener noreferrer nofollow", "class": null, "title": null })
            .as_object()
            .cloned(),
        _ => None,
    }
}

/// ProseMirror `nodeFromJSON(...).toJSON()`과 같은 모양으로 맞춘다:
/// 기본 속성 채우기, mark 정렬·중복 제거, 같은 mark의 이웃 글자 합치기, 빈 글자 제거, 빈 content 생략.
pub fn normalize(node: &mut Node) {
    if let Some(defaults) = node_defaults(&node.kind) {
        let mut attrs = defaults;
        for (k, v) in node.attrs.take().unwrap_or_default() {
            if attrs.contains_key(&k) {
                attrs.insert(k, v);
            }
        }
        node.attrs = Some(attrs);
    } else if node.kind != "text" {
        node.attrs = None;
    }
    if let Some(marks) = node.marks.take() {
        let mut sorted: Vec<Mark> = Vec::with_capacity(marks.len());
        for mut mark in marks {
            if let Some(defaults) = mark_defaults(&mark.kind) {
                let mut attrs = defaults;
                for (k, v) in mark.attrs.take().unwrap_or_default() {
                    if attrs.contains_key(&k) {
                        attrs.insert(k, v);
                    }
                }
                mark.attrs = Some(attrs);
            } else {
                mark.attrs = None;
            }
            // Why: 같은 종류 mark는 1개만 남는다(ProseMirror `addToSet`).
            sorted.retain(|m| m.kind != mark.kind);
            sorted.push(mark);
        }
        sorted.sort_by_key(|m| mark_rank(&m.kind));
        node.marks = (!sorted.is_empty()).then_some(sorted);
    }
    if let Some(children) = node.content.take() {
        let mut merged: Vec<Node> = Vec::with_capacity(children.len());
        for mut child in children {
            normalize(&mut child);
            if child.kind == "text" && child.text.as_deref().unwrap_or("").is_empty() {
                continue;
            }
            if let Some(last) = merged.last_mut()
                && last.kind == "text"
                && child.kind == "text"
                && last.marks == child.marks
            {
                last.text.get_or_insert_with(String::new).push_str(child.text.as_deref().unwrap_or(""));
                continue;
            }
            merged.push(child);
        }
        node.content = (!merged.is_empty()).then_some(merged);
    }
}

/// JS `String.prototype.trim`·정규식 `\s`가 공백으로 보는 문자.
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}'
            | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// JS 문자열 길이(UTF-16 단위). 표 칸 너비가 이 값으로 정해진다.
pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `@tiptap/core` attrsEqual: 둘 다 없으면 같고, 한쪽만 없으면 다르다.
pub(crate) fn attrs_equal(a: &Option<Attrs>, b: &Option<Attrs>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod tests;
