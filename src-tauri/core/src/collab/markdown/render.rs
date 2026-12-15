//! 편집기 문서 → Markdown. `@tiptap/markdown` MarkdownManager.serialize와 같은 글자를 낸다.
//! mark 경계 처리(`renderNodesWithMarkBoundaries`)는 TS 구현의 순서를 그대로 따른다. 순서를 바꾸면 결과 글자가 달라진다.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{Attrs, Mark, Node, attrs_equal, is_js_space, js_len, js_trim, mark_rank};

const INDENT: &str = "  ";
const EMPTY_PARAGRAPH: &str = "&nbsp;";

pub fn serialize(doc: &Node) -> String {
    let out = render_node(doc, Some(doc), 0, 0);
    if is_empty_output(&out) { String::new() } else { out }
}

fn is_empty_output(s: &str) -> bool {
    js_trim(s).is_empty() || js_trim(&s.replace(EMPTY_PARAGRAPH, "").replace('\u{a0}', "")).is_empty()
}

fn render_node(node: &Node, parent: Option<&Node>, index: usize, level: usize) -> String {
    if node.kind == "text" {
        return encode_text(node.text.as_deref().unwrap_or(""), node, parent);
    }
    let previous = parent.filter(|_| index > 0).and_then(|p| p.children().get(index - 1));
    let indenting = matches!(node.kind.as_str(), "bulletList" | "orderedList" | "taskList");
    let child_level = if indenting { level + 1 } else { level };
    match node.kind.as_str() {
        "doc" => render_children(node.children(), node, "\n\n", child_level),
        "paragraph" => {
            if node.children().is_empty() {
                // Why: 연속한 빈 문단의 두 번째부터는 표시가 있어야 다시 읽을 때 빈 줄과 구별된다.
                if previous.is_some_and(Node::is_empty_paragraph) { EMPTY_PARAGRAPH.into() } else { String::new() }
            } else {
                render_children(node.children(), node, "", child_level)
            }
        }
        "heading" => match &node.content {
            None => String::new(),
            Some(content) => {
                let depth = node.attr("level").and_then(json_int).filter(|n| *n != 0).unwrap_or(1).max(0) as usize;
                format!("{} {}", "#".repeat(depth), render_children(content, node, "", child_level))
            }
        },
        "blockquote" => match &node.content {
            None => String::new(),
            Some(content) => {
                let parts: Vec<String> = content
                    .iter()
                    .enumerate()
                    .map(|(i, child)| {
                        render_node(child, Some(node), i, child_level)
                            .split('\n')
                            .map(|line| if js_trim(line).is_empty() { ">".to_string() } else { format!("> {line}") })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .collect();
                parts.join("\n>\n")
            }
        },
        "codeBlock" => {
            let language = node.attr("language").and_then(Value::as_str).unwrap_or("");
            match &node.content {
                None => format!("```{language}\n\n```"),
                Some(content) => format!("```{language}\n{}\n```", render_children(content, node, "", child_level)),
            }
        }
        "horizontalRule" => "---".into(),
        "hardBreak" => "  \n".into(),
        "bulletList" | "orderedList" | "taskList" => match &node.content {
            None => String::new(),
            Some(content) => render_children(content, node, "\n", child_level),
        },
        "listItem" => render_list_item(node, parent, index, level),
        "taskItem" => {
            let checked = node.attr("checked").is_some_and(json_truthy);
            let prefix = if checked { "- [x] " } else { "- [ ] " };
            render_nested(node, prefix, level, false, true)
        }
        "table" => render_table(node, level),
        _ => String::new(),
    }
}

fn render_list_item(node: &Node, parent: Option<&Node>, index: usize, level: usize) -> String {
    let parent_kind = parent.map_or("", |p| p.kind.as_str());
    let prefix = match parent_kind {
        "orderedList" => {
            let parent = parent.expect("orderedList parent");
            let start = parent.attr("start").and_then(json_int).filter(|n| *n != 0).unwrap_or(1);
            list_marker(parent.attr("type").and_then(Value::as_str), start - 1 + index as i64)
        }
        _ => "- ".to_string(),
    };
    let output = render_nested(node, &prefix, level, parent_kind == "orderedList", false);
    let leading_empty = node.children().first().is_some_and(Node::is_empty_paragraph);
    if !leading_empty || level <= 1 {
        return output;
    }
    // Why: 중첩 목록에서 표시만 있는 줄은 제목 밑줄로 읽힌다.
    format!("{prefix}{EMPTY_PARAGRAPH}{}", &output[prefix.len()..])
}

fn render_nested(node: &Node, prefix: &str, level: usize, align_to_prefix: bool, indent_main: bool) -> String {
    let Some(content) = &node.content else { return String::new() };
    let Some((first, children)) = content.split_first() else { return String::new() };
    let main = render_children(std::slice::from_ref(first), node, "", level);
    let main = if indent_main {
        main.split('\n')
            .enumerate()
            .map(|(i, line)| if i == 0 { line.to_string() } else { format!("{INDENT}{line}") })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        main
    };
    let mut output = format!("{prefix}{main}");
    let pad = if align_to_prefix && column_width(INDENT) < column_width(prefix) {
        " ".repeat(column_width(prefix))
    } else {
        INDENT.to_string()
    };
    for (i, child) in children.iter().enumerate() {
        let rendered = render_node(child, Some(node), i + 1, level);
        let indented = rendered.split('\n').map(|line| format!("{pad}{line}")).collect::<Vec<_>>().join("\n");
        output.push_str(if child.kind == "paragraph" { "\n\n" } else { "\n" });
        output.push_str(&indented);
    }
    output
}

fn column_width(text: &str) -> usize {
    text.chars().fold(0, |w, c| if c == '\t' { w + 4 - (w % 4) } else { w + 1 })
}

fn list_marker(kind: Option<&str>, index: i64) -> String {
    let position = index + 1;
    let marker = match kind {
        Some("a") => roman_alpha(position),
        Some("A") => roman_alpha(position).to_uppercase(),
        Some("i") => roman(position),
        Some("I") => roman(position).to_uppercase(),
        _ => position.to_string(),
    };
    format!("{marker}. ")
}

fn roman(mut n: i64) -> String {
    const TABLE: [(i64, &str); 13] = [
        (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"),
        (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
    ];
    let mut out = String::new();
    for (value, numeral) in TABLE {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

// Why: TS는 범위를 벗어난 값에서 배열 밖을 읽어 "undefined"를 쓴다. 같은 글자를 내야 왕복 결과가 같다.
fn roman_alpha(n: i64) -> String {
    let letter = |i: i64| if (0..26).contains(&i) { ((b'a' + i as u8) as char).to_string() } else { "undefined".into() };
    if n <= 26 {
        return letter(n - 1);
    }
    let first = (n - 1).div_euclid(26) - 1;
    let second = (n - 1) % 26;
    if first < 0 { letter(second) } else { letter(first) + &letter(second) }
}

fn json_int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn json_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn encode_text(text: &str, node: &Node, parent: Option<&Node>) -> String {
    let in_code = parent.is_some_and(|p| p.kind == "codeBlock") || node.marks.iter().flatten().any(|m| m.kind == "code");
    if in_code {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '~' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Markdown,
    Html,
}

/// 삽입 순서를 지키는 mark 표(JS `Map`). 같은 종류를 다시 넣으면 자리는 그대로 두고 값만 바꾼다.
#[derive(Default, Clone)]
struct MarkMap(Vec<(String, Mark)>);

impl MarkMap {
    fn from_marks(marks: Option<&Vec<Mark>>) -> Self {
        let mut map = MarkMap::default();
        for m in marks.into_iter().flatten() {
            map.set(&m.kind, m.clone());
        }
        map
    }
    fn get(&self, kind: &str) -> Option<&Mark> {
        self.0.iter().find(|(k, _)| k == kind).map(|(_, m)| m)
    }
    fn has(&self, kind: &str) -> bool {
        self.get(kind).is_some()
    }
    fn set(&mut self, kind: &str, mark: Mark) {
        match self.0.iter_mut().find(|(k, _)| k == kind) {
            Some(slot) => slot.1 = mark,
            None => self.0.push((kind.to_string(), mark)),
        }
    }
    fn remove(&mut self, kind: &str) {
        self.0.retain(|(k, _)| k != kind);
    }
    fn keys(&self) -> Vec<String> {
        self.0.iter().map(|(k, _)| k.clone()).collect()
    }
}

struct Piece {
    node: Node,
    index: usize,
}

fn marks_of(node: &Node) -> &[Mark] {
    node.marks.as_deref().unwrap_or(&[])
}

fn has_mark(marks: &[Mark], kind: &str, attrs: &Option<Attrs>) -> bool {
    marks.iter().any(|m| m.kind == kind && attrs_equal(&m.attrs, attrs))
}

/// 꾸밈 글자 앞뒤 공백을 mark 밖으로 뺀다. 공백에는 양쪽으로 이어지는 mark만 남긴다.
fn expel_mark_whitespace(nodes: &[Node]) -> Vec<Piece> {
    let mut pieces = Vec::with_capacity(nodes.len());
    for (index, node) in nodes.iter().enumerate() {
        let text = node.text.as_deref().unwrap_or("");
        if node.kind != "text" || marks_of(node).is_empty() || text.is_empty() {
            pieces.push(Piece { node: node.clone(), index });
            continue;
        }
        let trimmed = js_trim(text);
        if trimmed.is_empty() || trimmed == text {
            pieces.push(Piece { node: node.clone(), index });
            continue;
        }
        let start = text.len() - text.trim_start_matches(is_js_space).len();
        let end = start + trimmed.len();
        for part in [&text[..start], trimmed, &text[end..]] {
            if !part.is_empty() {
                pieces.push(Piece { node: Node { text: Some(part.to_string()), ..node.clone() }, index });
            }
        }
    }
    trim_marks(&mut pieces, false);
    trim_marks(&mut pieces, true);
    pieces
}

fn trim_marks(pieces: &mut [Piece], reverse: bool) {
    let mut continuing: Vec<Mark> = Vec::new();
    let order: Vec<usize> = if reverse { (0..pieces.len()).rev().collect() } else { (0..pieces.len()).collect() };
    for i in order {
        let node = &mut pieces[i].node;
        let marks: Vec<Mark> = if node.kind == "text" { marks_of(node).to_vec() } else { Vec::new() };
        if marks.is_empty() || node.text.as_deref().is_some_and(|t| !js_trim(t).is_empty()) {
            continuing = marks;
            continue;
        }
        let kept: Vec<Mark> = marks.iter().filter(|m| has_mark(&continuing, &m.kind, &m.attrs)).cloned().collect();
        if kept.len() != marks.len() {
            node.marks = Some(kept.clone());
        }
        continuing = kept;
    }
}

/// 각 조각에 그 mark가 이어지는 전체 글자를 준다(코드 표시의 역따옴표 개수가 전체 글자로 정해진다).
fn collect_mark_span_texts(pieces: &[Piece]) -> Vec<HashMap<String, String>> {
    let mut spans: Vec<HashMap<String, String>> = vec![HashMap::new(); pieces.len()];
    let mut open: Vec<(String, Vec<usize>, String)> = Vec::new();
    fn flush(open: &mut Vec<(String, Vec<usize>, String)>, spans: &mut [HashMap<String, String>], kind: &str) {
        if let Some(pos) = open.iter().position(|(k, _, _)| k == kind) {
            let (k, indexes, text) = open.remove(pos);
            for i in indexes {
                spans[i].insert(k.clone(), text.clone());
            }
        }
    }
    for (i, piece) in pieces.iter().enumerate() {
        let node = &piece.node;
        if node.kind != "text" {
            for k in open.iter().map(|(k, _, _)| k.clone()).collect::<Vec<_>>() {
                flush(&mut open, &mut spans, &k);
            }
            continue;
        }
        let mut kinds: Vec<&str> = Vec::new();
        for m in marks_of(node) {
            if !kinds.contains(&m.kind.as_str()) {
                kinds.push(&m.kind);
            }
        }
        for k in open.iter().map(|(k, _, _)| k.clone()).filter(|k| !kinds.contains(&k.as_str())).collect::<Vec<_>>() {
            flush(&mut open, &mut spans, &k);
        }
        for k in kinds {
            let text = node.text.as_deref().unwrap_or("");
            match open.iter_mut().find(|(o, _, _)| o == k) {
                Some(run) => {
                    run.1.push(i);
                    run.2.push_str(text);
                }
                None => open.push((k.to_string(), vec![i], text.to_string())),
            }
        }
    }
    for k in open.iter().map(|(k, _, _)| k.clone()).collect::<Vec<_>>() {
        flush(&mut open, &mut spans, &k);
    }
    spans
}

fn html_reopen(kind: &str) -> Option<(&'static str, &'static str)> {
    (kind == "italic").then_some(("<em>", "</em>"))
}

fn shortest_unused_backtick_run(text: &str) -> usize {
    let mut runs = HashSet::new();
    let mut run = 0;
    for c in text.chars().chain(std::iter::once('\0')) {
        if c == '`' {
            run += 1;
        } else if run > 0 {
            runs.insert(run);
            run = 0;
        }
    }
    let mut length = 1;
    while runs.contains(&length) {
        length += 1;
    }
    length
}

fn mark_opening(kind: &str, mode: Mode, mark_text: Option<&String>) -> String {
    if mode == Mode::Html {
        return html_reopen(kind).map_or("", |t| t.0).to_string();
    }
    match kind {
        "bold" => "**".into(),
        "italic" => "*".into(),
        "strike" => "~~".into(),
        "underline" => "<u>".into(),
        "link" => "[".into(),
        "code" => {
            let text = mark_text.map_or("", String::as_str);
            let padding = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
            format!("{}{padding}", "`".repeat(shortest_unused_backtick_run(text)))
        }
        _ => String::new(),
    }
}

fn mark_closing(kind: &str, mark: Option<&Mark>, mode: Mode, mark_text: Option<&String>) -> String {
    if mode == Mode::Html {
        return html_reopen(kind).map_or("", |t| t.1).to_string();
    }
    match kind {
        "bold" => "**".into(),
        "italic" => "*".into(),
        "strike" => "~~".into(),
        "underline" => "</u>".into(),
        "link" => {
            let attr = |key: &str| mark.and_then(|m| m.attrs.as_ref()).and_then(|a| a.get(key)).cloned();
            let href = match attr("href") {
                None | Some(Value::Null) => String::new(),
                Some(v) => json_display(&v),
            };
            match attr("title") {
                Some(t) if json_truthy(&t) => format!("]({href} \"{}\")", json_display(&t)),
                _ => format!("]({href})"),
            }
        }
        "code" => {
            let text = mark_text.map_or("", String::as_str);
            let padding = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
            format!("{padding}{}", "`".repeat(shortest_unused_backtick_run(text)))
        }
        _ => String::new(),
    }
}

fn json_display(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn marks_to_open(active: &MarkMap, current: &MarkMap) -> Vec<(String, Mark)> {
    current.0.iter().filter(|(k, m)| active.get(k).is_none_or(|a| !attrs_equal(&a.attrs, &m.attrs))).cloned().collect()
}

/// 끝나는 mark를 안쪽에, 이어지는 mark를 바깥에 둔다. 같은 무리 안에서는 schema 순서가 앞선 mark가 바깥이다.
fn marks_to_open_for_serialization(active: &MarkMap, current: &MarkMap, next: Option<&Node>) -> Vec<(String, Mark)> {
    let open = marks_to_open(active, current);
    if open.len() <= 1 {
        return open;
    }
    let next_marks = next.map_or(&[][..], marks_of);
    let inner_first = |a: &(String, Mark), b: &(String, Mark)| mark_rank(&b.0).cmp(&mark_rank(&a.0)).then_with(|| a.0.cmp(&b.0));
    let (mut continuing, mut ending): (Vec<_>, Vec<_>) =
        open.into_iter().partition(|(k, m)| has_mark(next_marks, k, &m.attrs));
    ending.sort_by(inner_first);
    continuing.sort_by(inner_first);
    ending.extend(continuing);
    ending
}

fn marks_to_close(current: &MarkMap, next: Option<&Node>) -> Vec<String> {
    current
        .0
        .iter()
        .filter(|(k, m)| next.is_none_or(|n| !has_mark(marks_of(n), k, &m.attrs)))
        .map(|(k, _)| k.clone())
        .collect()
}

fn mark_sets_equal(a: &MarkMap, b: &MarkMap) -> bool {
    a.0.len() == b.0.len() && a.0.iter().all(|(k, m)| b.get(k).is_some_and(|o| attrs_equal(&m.attrs, &o.attrs)))
}

fn marks_to_close_at_end(active: &MarkMap, current: &MarkMap, next: Option<&Node>) -> Vec<String> {
    let Some(next) = next else { return active.keys().into_iter().rev().collect() };
    let next_marks = marks_of(next);
    let next_map = MarkMap::from_marks(next.marks.as_ref());
    if !next_marks.is_empty() && mark_sets_equal(current, &next_map) {
        return Vec::new();
    }
    active.0.iter().rev().filter(|(k, m)| !has_mark(next_marks, k, &m.attrs)).map(|(k, _)| k.clone()).collect()
}

fn render_children(nodes: &[Node], parent: &Node, separator: &str, level: usize) -> String {
    let pieces = expel_mark_whitespace(nodes);
    let spans = collect_mark_span_texts(&pieces);
    let span = |i: Option<usize>, kind: &str| i.and_then(|i| spans.get(i)).and_then(|s| s.get(kind)).cloned();
    let mut result: Vec<(usize, String)> = Vec::new();
    let mut active = MarkMap::default();
    let mut reopen_html: HashSet<String> = HashSet::new();
    let mut modes: HashMap<String, Mode> = HashMap::new();

    for (i, piece) in pieces.iter().enumerate() {
        let node = &piece.node;
        let next = pieces.get(i + 1).map(|p| &p.node);
        if node.kind.is_empty() {
            continue;
        }
        if node.kind == "text" {
            let mut text = encode_text(node.text.as_deref().unwrap_or(""), node, Some(parent));
            let current = MarkMap::from_marks(node.marks.as_ref());
            let to_open = marks_to_open_for_serialization(&active, &current, next);
            let to_close = marks_to_close(&current, next);
            let closing_here: Vec<String> = to_close.iter().filter(|k| active.has(k)).cloned().collect();
            // Why: 이 조각에서 mark가 끝나면서 새 mark가 열리면, 옛 mark는 새 mark가 닫힌 뒤에 닫아야 중첩이 맞다.
            let crossed = !closing_here.is_empty() && !to_open.is_empty();
            if !crossed {
                for kind in to_close.iter().rev() {
                    if !active.has(kind) {
                        continue;
                    }
                    let mode = modes.get(kind).copied().unwrap_or(Mode::Markdown);
                    text.push_str(&mark_closing(kind, current.get(kind), mode, span(Some(i), kind).as_ref()));
                    active.remove(kind);
                    modes.remove(kind);
                }
            }
            let leading_len =
                if to_open.is_empty() { 0 } else { text.len() - text.trim_start_matches(is_js_space).len() };
            let leading = text[..leading_len].to_string();
            text = text[leading_len..].to_string();
            for (kind, _) in &to_open {
                let mode = if reopen_html.contains(kind) { Mode::Html } else { Mode::Markdown };
                text = mark_opening(kind, mode, span(Some(i), kind).as_ref()) + &text;
                modes.insert(kind.clone(), mode);
                reopen_html.remove(kind);
            }
            if !crossed {
                for (kind, mark) in to_open.iter().rev() {
                    active.set(kind, mark.clone());
                }
            }
            let close_at_end: Vec<String> = if crossed {
                let next_kinds: HashSet<&str> = next.map_or(&[][..], marks_of).iter().map(|m| m.kind.as_str()).collect();
                for (kind, _) in &to_open {
                    if next_kinds.contains(kind.as_str()) && html_reopen(kind).is_some() {
                        reopen_html.insert(kind.clone());
                    }
                }
                let keys = active.keys();
                let pos = |k: &String| keys.iter().position(|x| x == k);
                let mut lifo = closing_here.clone();
                lifo.sort_by_key(|k| std::cmp::Reverse(pos(k)));
                to_open.iter().map(|(k, _)| k.clone()).chain(lifo).collect()
            } else {
                marks_to_close_at_end(&active, &current, next)
            };
            for kind in close_at_end {
                let mark = active.get(&kind).or_else(|| current.get(&kind)).cloned();
                let mode = modes.get(&kind).copied().unwrap_or(Mode::Markdown);
                text.push_str(&mark_closing(&kind, mark.as_ref(), mode, span(Some(i), &kind).as_ref()));
                active.remove(&kind);
                modes.remove(&kind);
            }
            let piece_text = leading + &text;
            match result.last_mut() {
                Some((idx, s)) if *idx == piece.index => s.push_str(&piece_text),
                _ => result.push((piece.index, piece_text)),
            }
        } else {
            let node_kinds: HashSet<&str> = marks_of(node).iter().map(|m| m.kind.as_str()).collect();
            let next_marks = next.map_or(&[][..], marks_of);
            let mut reopen = MarkMap::default();
            let mut reopen_modes: HashMap<String, Mode> = HashMap::new();
            for (kind, mark) in &active.0 {
                if node_kinds.contains(kind.as_str()) && has_mark(next_marks, kind, &mark.attrs) {
                    reopen.set(kind, mark.clone());
                    reopen_modes.insert(kind.clone(), modes.get(kind).copied().unwrap_or(Mode::Markdown));
                }
            }
            // Why: TS는 닫는 표시를 앞에 붙여 나간다(바깥 mark가 먼저 나온다). 같은 글자를 내기 위해 그대로 따른다.
            let mut before = String::new();
            for kind in active.keys().iter().rev() {
                let mode = modes.get(kind).copied().unwrap_or(Mode::Markdown);
                before = mark_closing(kind, active.get(kind), mode, span(i.checked_sub(1), kind).as_ref()) + &before;
            }
            active = MarkMap::default();
            modes.clear();
            let content = render_node(node, Some(parent), piece.index, level);
            let mut after = String::new();
            // Why: 줄바꿈 뒤에는 mark를 다시 열지 않는다(다음 글자에서 새로 연다).
            if node.kind != "hardBreak" {
                for (kind, mark) in &reopen.0 {
                    let mode = reopen_modes.get(kind).copied().unwrap_or(Mode::Markdown);
                    modes.insert(kind.clone(), mode);
                    after.push_str(&mark_opening(kind, mode, span(Some(i + 1), kind).as_ref()));
                    active.set(kind, mark.clone());
                }
            }
            let piece_text = before + &content + &after;
            match result.last_mut() {
                Some((idx, s)) if *idx == piece.index => *s = piece_text,
                _ => result.push((piece.index, piece_text)),
            }
        }
    }

    let mut rendered: Vec<String> = result.into_iter().map(|(_, s)| s).collect();
    if separator.is_empty() {
        // Why: 링크 바로 앞의 `!`는 다시 읽을 때 그림으로 읽힌다.
        let mut previous: Option<usize> = None;
        for i in 0..rendered.len() {
            if rendered[i].is_empty() {
                continue;
            }
            if let Some(p) = previous
                && rendered[i].starts_with('[')
                && let Some(stripped) = rendered[p].strip_suffix('!')
            {
                let slashes = stripped.len() - stripped.trim_end_matches('\\').len();
                if slashes % 2 == 0 {
                    rendered[p] = format!("{stripped}\\!");
                }
            }
            previous = Some(i);
        }
    }
    let markdown = rendered.join(separator);
    if parent.kind == "paragraph" && starts_like_code_indent(&markdown) {
        let first = pieces.iter().find(|p| p.node.kind != "text" || !js_trim(p.node.text.as_deref().unwrap_or("")).is_empty());
        if first.is_some_and(|p| !marks_of(&p.node).is_empty()) {
            // Why: 꾸밈이 있는 문단이 공백 4칸으로 시작하면 코드 블록으로 읽힌다.
            let c = markdown.chars().next().expect("non-empty");
            return format!("&#{};{}", c as u32, &markdown[c.len_utf8()..]);
        }
    }
    markdown
}

fn starts_like_code_indent(s: &str) -> bool {
    let spaces = s.len() - s.trim_start_matches(' ').len();
    spaces >= 4 || (spaces <= 3 && s[spaces..].starts_with('\t'))
}

struct Cell {
    text: String,
    header: bool,
    align: Option<&'static str>,
}

fn render_table(node: &Node, level: usize) -> String {
    let Some(row_nodes) = node.content.as_ref().filter(|c| !c.is_empty()) else { return String::new() };
    let rows: Vec<Vec<Cell>> = row_nodes
        .iter()
        .map(|row| {
            row.children()
                .iter()
                .map(|cell| {
                    let raw = if cell.children().len() > 1 {
                        cell.children().iter().map(|child| render_children(child.children(), node, "", level)).collect::<Vec<_>>().join("\n")
                    } else {
                        cell.content.as_ref().map_or(String::new(), |c| render_children(c, node, "", level))
                    };
                    // Why: 표 칸은 한 줄이어야 한다. 줄바꿈은 `<br>`로 쓰고, 다시 읽으면 줄바꿈(hardBreak)이 된다.
                    let single = collapse_whitespace(&line_breaks_to_br(&raw));
                    let align = match cell.attr("align").and_then(Value::as_str) {
                        Some("left") => Some("left"),
                        Some("center") => Some("center"),
                        Some("right") => Some("right"),
                        _ => None,
                    };
                    Cell { text: escape_cell_pipes(&single), header: cell.kind == "tableHeader", align }
                })
                .collect()
        })
        .collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return String::new();
    }
    let text_at = |row: &[Cell], i: usize| row.get(i).map_or("", |c| c.text.as_str()).to_string();
    let mut widths = vec![0usize; columns];
    for row in &rows {
        for (i, width) in widths.iter_mut().enumerate() {
            *width = (*width).max(js_len(&text_at(row, i))).max(3);
        }
    }
    let pad = |s: &str, width: usize| format!("{s}{}", " ".repeat(width.saturating_sub(js_len(s))));
    let has_header = rows[0].iter().any(|c| c.header);
    let mut aligns: Vec<Option<&str>> = vec![None; columns];
    for row in &rows {
        for (i, align) in aligns.iter_mut().enumerate() {
            if align.is_none() {
                *align = row.get(i).and_then(|c| c.align);
            }
        }
    }
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let mut out = String::from("\n");
    out.push_str(&line((0..columns).map(|i| pad(&if has_header { text_at(&rows[0], i) } else { String::new() }, widths[i])).collect()));
    out.push_str(&line(
        widths
            .iter()
            .zip(&aligns)
            .map(|(w, align)| {
                let dashes = "-".repeat((*w).max(3));
                match align {
                    Some("left") => format!(":{dashes}"),
                    Some("right") => format!("{dashes}:"),
                    Some("center") => format!(":{dashes}:"),
                    _ => dashes,
                }
            })
            .collect(),
    ));
    for row in rows.iter().skip(usize::from(has_header)) {
        out.push_str(&line((0..columns).map(|i| pad(&text_at(row, i), widths[i])).collect()));
    }
    out
}

/// `[ \t]*\r?\n[ \t]*` → `<br>`
fn line_breaks_to_br(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\n' {
            out.push(c);
            continue;
        }
        if out.ends_with('\r') {
            out.pop();
        }
        while out.ends_with([' ', '\t']) {
            out.pop();
        }
        out.push_str("<br>");
        while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
    }
    out
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars().map(|c| if c == '\u{1f}' { ' ' } else { c }) {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    js_trim(&out).to_string()
}

/// 이미 `\`로 막은 글자는 그대로 두고 `|`만 막는다(JS `/\\.|\|/g`).
fn escape_cell_pipes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                if let Some(n) = chars.next_if(|n| !matches!(n, '\n' | '\r' | '\u{2028}' | '\u{2029}')) {
                    out.push(n);
                }
            }
            '|' => out.push_str("\\|"),
            _ => out.push(c),
        }
    }
    out
}
