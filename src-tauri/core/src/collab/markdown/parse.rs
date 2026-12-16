//! Markdown → 편집기 문서. pulldown-cmark로 읽고, 편집기(marked + tiptap)가 다르게 읽는 부분을 맞춘다.
//! 맞출 수 없는 표기는 `Unsupported`로 돌려준다(편집기가 받지 못한 내용은 저장 때 사라지므로 편집하지 않는다).

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};

use super::{Mark, Node, normalize};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("편집기가 표시할 수 없는 Markdown입니다: {0}")]
pub struct Unsupported(pub String);

type Res<T> = Result<T, Unsupported>;

fn unsupported<T>(reason: &str) -> Res<T> {
    Err(Unsupported(reason.to_string()))
}

fn options() -> Options {
    // Why: 각주를 켜야 `[^1]`을 각주로 알아보고 미지원으로 돌릴 수 있다(끄면 링크 정의로 읽힌다).
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES
}

pub fn parse(markdown: &str) -> Res<Node> {
    let src = prepare(markdown);
    let mut parser = Parser::new_ext(&src, options()).into_offset_iter();
    let events: Vec<(Event, Range<usize>)> = parser.by_ref().collect();
    // Why: 참조 링크 정의는 편집기 문서에 남지 않아 저장하면 사라진다.
    if parser.reference_definitions().iter().next().is_some() {
        return unsupported("참조 링크 정의");
    }
    let mut builder = Builder { src: &src, ev: events, i: 0 };
    let blocks = builder.blocks(&Ctx::doc())?;
    if builder.i != builder.ev.len() {
        return unsupported("해석하지 못한 구조");
    }
    let content = with_empties(&src, blocks, Region::Doc);
    let mut doc = Node::with_content("doc", content);
    if doc.children().is_empty() {
        // Why: 편집기는 빈 문서도 빈 문단 1개로 연다.
        doc.content = Some(vec![Node::new("paragraph")]);
    }
    normalize(&mut doc);
    check_marks(&doc)?;
    Ok(doc)
}

/// 줄바꿈을 `\n`으로 맞추고, 표 안 코드의 `|`를 막는다(편집기 표 tokenizer와 같은 전처리).
fn prepare(markdown: &str) -> String {
    let src = markdown.replace("\r\n", "\n").replace('\r', "\n");
    escape_table_code_pipes(&src)
}

fn check_marks(node: &Node) -> Res<()> {
    let marks = node.marks.as_deref().unwrap_or(&[]);
    // Why: 편집기 schema에서 코드는 다른 꾸밈과 함께 둘 수 없다(`excludes`). 함께 있으면 편집기가 문서를 고친다.
    if marks.len() > 1 && marks.iter().any(|m| m.kind == "code") {
        return unsupported("코드와 다른 꾸밈이 겹침");
    }
    node.children().iter().try_for_each(check_marks)
}

fn escape_table_code_pipes(src: &str) -> String {
    if !src.contains('|') || !src.contains('`') {
        return src.to_string();
    }
    let code_ranges: Vec<Range<usize>> = Parser::new_ext(src, options())
        .into_offset_iter()
        .filter_map(|(e, r)| matches!(e, Event::Start(Tag::CodeBlock(_))).then_some(r))
        .collect();
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut start = 0;
    for line in src.split('\n') {
        lines.push((start, line));
        start += line.len() + 1;
    }
    let in_code = |pos: usize| code_ranges.iter().any(|r| r.contains(&pos));
    let mut out: Vec<String> = lines.iter().map(|(_, l)| l.to_string()).collect();
    let mut i = 0;
    while i + 1 < lines.len() {
        let (pos, line) = lines[i];
        let sep = strip_quote_markers(lines[i + 1].1);
        if !in_code(pos) && line.contains('|') && sep.contains('|') && is_separator_row(sep) {
            let mut j = i;
            while j < lines.len() && !lines[j].1.trim().is_empty() && !in_code(lines[j].0) {
                if lines[j].1.contains('|') && lines[j].1.contains('`') {
                    out[j] = escape_cell_code_pipes(lines[j].1);
                }
                j += 1;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    out.join("\n")
}

fn strip_quote_markers(line: &str) -> &str {
    let mut rest = line;
    loop {
        let trimmed = rest.trim_start_matches(' ');
        match trimmed.strip_prefix('>') {
            Some(after) if rest.len() - trimmed.len() <= 3 => rest = after.strip_prefix(' ').unwrap_or(after),
            _ => return rest,
        }
    }
}

/// `^[ \t|:]*-[ \t|:-]*$`
fn is_separator_row(line: &str) -> bool {
    line.contains('-') && line.chars().all(|c| matches!(c, ' ' | '\t' | '|' | ':' | '-'))
}

/// 역따옴표 코드 안의 `|`를 `\|`로 막는다. 닫히지 않은 역따옴표는 그대로 둔다.
fn escape_cell_code_pipes(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(chars[i]);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|c| **c == '`').count();
        let mut j = i + run;
        let mut found = false;
        while j < chars.len() {
            if chars[j] != '`' {
                j += 1;
                continue;
            }
            let close = chars[j..].iter().take_while(|c| **c == '`').count();
            if close == run {
                out.extend(&chars[i..i + run]);
                let mut k = i + run;
                while k < j {
                    if chars[k] == '\\' && k + 1 < j && chars[k + 1] == '|' {
                        out.push_str("\\|");
                        k += 2;
                    } else if chars[k] == '|' {
                        out.push_str("\\|");
                        k += 1;
                    } else {
                        out.push(chars[k]);
                        k += 1;
                    }
                }
                out.extend(&chars[j..j + run]);
                i = j + run;
                found = true;
                break;
            }
            j += close;
        }
        if !found {
            out.extend(&chars[i..i + run]);
            i += run;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ListKind {
    Bullet,
    Ordered,
    Task,
}

#[derive(Clone, Copy, Debug)]
enum Cont {
    Quote,
    /// 목록 항목. `strip`은 이어지는 줄에서 지울 들여쓰기 칸 수, `marker`는 항목 표시가 시작한 칸.
    Item { strip: usize, marker: usize, kind: ListKind },
}

impl Cont {
    fn is_item(&self) -> bool {
        matches!(self, Cont::Item { .. })
    }
    fn is_ordered(&self) -> bool {
        matches!(self, Cont::Item { kind: ListKind::Ordered, .. })
    }
}

/// 블록 문맥: 바깥 용기와, 편집기가 줄 앞뒤 공백을 남기는지.
#[derive(Clone, Debug)]
struct Ctx {
    conts: Vec<Cont>,
    keep_leading: bool,
    keep_inner: bool,
    keep_trailing: bool,
}

impl Ctx {
    fn doc() -> Self {
        Ctx { conts: Vec::new(), keep_leading: true, keep_inner: true, keep_trailing: true }
    }
    fn inside(&self, cont: Cont) -> Self {
        let mut next = self.clone();
        next.conts.push(cont);
        next
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Para,
    Heading,
    Quote,
    Code,
    Hr,
    Bullet,
    Ordered,
    Task,
    Table,
}

struct Blk {
    node: Node,
    kind: Kind,
    range: Range<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Leaf {
    Para,
    Heading,
    Cell,
}

struct Builder<'s> {
    src: &'s str,
    ev: Vec<(Event<'s>, Range<usize>)>,
    i: usize,
}

fn is_inline_event(e: &Event) -> bool {
    match e {
        Event::Text(_)
        | Event::Code(_)
        | Event::InlineHtml(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::FootnoteReference(_)
        | Event::TaskListMarker(_)
        | Event::InlineMath(_)
        | Event::DisplayMath(_) => true,
        Event::Start(tag) => matches!(
            tag,
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. } | Tag::Superscript | Tag::Subscript
        ),
        Event::End(end) => matches!(
            end,
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image | TagEnd::Superscript | TagEnd::Subscript
        ),
        _ => false,
    }
}

impl<'s> Builder<'s> {
    fn peek(&self) -> Option<&(Event<'s>, Range<usize>)> {
        self.ev.get(self.i)
    }

    fn expect_end(&mut self, what: &str) -> Res<()> {
        match self.peek() {
            Some((Event::End(_), _)) => {
                self.i += 1;
                Ok(())
            }
            _ => unsupported(what),
        }
    }

    fn blocks(&mut self, ctx: &Ctx) -> Res<Vec<Blk>> {
        let mut out = Vec::new();
        while let Some((event, range)) = self.peek().cloned() {
            match event {
                Event::End(_) => break,
                Event::Start(Tag::Paragraph) => {
                    self.i += 1;
                    let inline = self.inline(Leaf::Para, ctx, Some(range.start))?;
                    self.expect_end("문단")?;
                    out.push(self.paragraph(inline, range));
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    self.i += 1;
                    let inline = self.inline(Leaf::Heading, ctx, None)?;
                    self.expect_end("제목")?;
                    let mut node = Node::with_content("heading", inline.nodes);
                    node.attrs = Some(serde_json::json!({ "level": heading_level(level) }).as_object().cloned().unwrap_or_default());
                    out.push(Blk { node, kind: Kind::Heading, range });
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    if kind.is_some() {
                        return unsupported("알림 인용");
                    }
                    self.i += 1;
                    let mut inner = ctx.inside(Cont::Quote);
                    inner.keep_leading = !ctx.conts.iter().any(Cont::is_item);
                    let children = self.blocks(&inner)?;
                    self.expect_end("인용")?;
                    if children.is_empty() {
                        return unsupported("빈 인용");
                    }
                    let node = Node::with_content("blockquote", with_empties(self.src, children, Region::Quote(range.clone())));
                    out.push(Blk { node, kind: Kind::Quote, range });
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    self.i += 1;
                    out.push(self.code_block(kind, range, ctx)?);
                }
                Event::Start(Tag::List(start)) => {
                    self.i += 1;
                    out.extend(self.list(start, ctx)?);
                }
                Event::Start(Tag::Table(aligns)) => {
                    self.i += 1;
                    out.push(self.table(&aligns, range, ctx)?);
                }
                Event::Rule => {
                    self.i += 1;
                    out.push(Blk { node: Node::new("horizontalRule"), kind: Kind::Hr, range });
                }
                Event::Start(Tag::HtmlBlock) | Event::Html(_) => return unsupported("HTML 블록"),
                Event::Start(Tag::FootnoteDefinition(_)) => return unsupported("각주"),
                e if is_inline_event(&e) => {
                    // Why: 붙은 목록 항목은 문단 표시 없이 인라인 내용이 바로 온다.
                    let inline = self.inline(Leaf::Para, ctx, None)?;
                    let range = inline.start..inline.end;
                    out.push(self.paragraph(inline, range));
                }
                _ => return unsupported("지원하지 않는 블록"),
            }
        }
        Ok(out)
    }

    fn paragraph(&self, inline: Inline, range: Range<usize>) -> Blk {
        let nodes = inline.nodes;
        // Why: `&nbsp;`만 있는 문단은 편집기가 빈 문단을 쓴 표시다.
        let only_space = nodes.len() == 1
            && nodes[0].kind == "text"
            && nodes[0].marks.is_none()
            && matches!(nodes[0].text.as_deref(), Some("&nbsp;") | Some("\u{a0}"));
        let node = if only_space { Node::new("paragraph") } else { Node::with_content("paragraph", nodes) };
        Blk { node, kind: Kind::Para, range }
    }

    fn code_block(&mut self, kind: CodeBlockKind<'s>, range: Range<usize>, ctx: &Ctx) -> Res<Blk> {
        // Why: 편집기는 번호 목록 항목 안 블록을 1칸 덜 내어 읽어 코드 줄 앞에 공백이 붙는다.
        if ctx.conts.iter().any(Cont::is_ordered) {
            return unsupported("번호 목록 안 코드 블록");
        }
        let language = match &kind {
            CodeBlockKind::Fenced(info) => {
                // Why: 편집기는 들여쓴 울타리 코드 블록을 버린다.
                let rest = &self.src[range.start..];
                let before = strip_prefixes(&self.src[line_start(self.src, range.start)..range.start], &ctx.conts)?;
                if !(rest.starts_with("```") || rest.starts_with("~~~")) || !before.is_empty() {
                    return unsupported("들여쓴 코드 블록 울타리");
                }
                let info = info.trim();
                (!info.is_empty()).then(|| info.to_string())
            }
            CodeBlockKind::Indented => None,
        };
        let mut text = String::new();
        while let Some((event, _)) = self.peek() {
            match event {
                Event::Text(t) => text.push_str(t),
                Event::End(TagEnd::CodeBlock) => break,
                _ => return unsupported("코드 블록 내용"),
            }
            self.i += 1;
        }
        self.expect_end("코드 블록")?;
        if text.ends_with('\n') {
            text.pop();
        }
        let content = if text.is_empty() { Vec::new() } else { vec![Node::text(&text, Vec::new())] };
        let mut node = Node::with_content("codeBlock", content);
        node.attrs = serde_json::json!({ "language": language }).as_object().cloned();
        Ok(Blk { node, kind: Kind::Code, range })
    }

    fn list(&mut self, start: Option<u64>, ctx: &Ctx) -> Res<Vec<Blk>> {
        let ordered = start.is_some();
        struct Item {
            blocks: Vec<Blk>,
            task: Option<bool>,
            range: Range<usize>,
        }
        let mut items: Vec<Item> = Vec::new();
        loop {
            match self.peek().cloned() {
                Some((Event::Start(Tag::Item), range)) => {
                    self.i += 1;
                    let task = self.task_marker();
                    let kind = match (ordered, task) {
                        (true, _) => ListKind::Ordered,
                        (false, Some(_)) => ListKind::Task,
                        (false, None) => ListKind::Bullet,
                    };
                    let mut inner = ctx.inside(item_cont(self.src, &range, &ctx.conts, kind)?);
                    inner.keep_leading = false;
                    // Why: 할 일 항목은 편집기가 이어지는 줄 앞 공백을 지우고, 번호 항목은 끝 공백을 지운다.
                    if kind == ListKind::Task {
                        inner.keep_inner = false;
                    }
                    if ordered {
                        inner.keep_trailing = false;
                    }
                    let blocks = self.blocks(&inner)?;
                    self.expect_end("목록 항목")?;
                    if let Some(first) = blocks.first()
                        && first.kind != Kind::Para
                    {
                        return unsupported("문단으로 시작하지 않는 목록 항목");
                    }
                    if blocks.is_empty() && (ordered || items.is_empty()) {
                        return unsupported("빈 목록 항목");
                    }
                    items.push(Item { blocks, task, range });
                }
                Some((Event::End(TagEnd::List(_)), _)) => {
                    self.i += 1;
                    break;
                }
                _ => return unsupported("목록 구조"),
            }
        }
        let last = items.len().saturating_sub(1);
        let src = self.src;
        let mut nodes: Vec<(Node, Option<bool>, Range<usize>)> = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let content = if item.blocks.is_empty() {
                vec![Node::new("paragraph")]
            } else if ordered || item.task.is_some() {
                item.blocks.into_iter().map(|b| b.node).collect()
            } else {
                with_empties(src, item.blocks, Region::Item { range: item.range.clone(), last: i == last })
            };
            let mut node = Node::with_content(if item.task.is_some() { "taskItem" } else { "listItem" }, content);
            if let Some(checked) = item.task {
                node.attrs = serde_json::json!({ "checked": checked }).as_object().cloned();
            }
            nodes.push((node, item.task, item.range));
        }
        if ordered {
            if nodes.iter().any(|(_, task, _)| task.is_some()) {
                return unsupported("번호 목록 안 할 일 항목");
            }
            let start = start.filter(|s| *s > 0).unwrap_or(1);
            let range = nodes.first().map_or(0, |n| n.2.start)..nodes.last().map_or(0, |n| n.2.end);
            let mut node = Node::with_content("orderedList", nodes.into_iter().map(|n| n.0).collect());
            node.attrs = serde_json::json!({ "start": start, "type": null }).as_object().cloned();
            return Ok(vec![Blk { node, kind: Kind::Ordered, range }]);
        }
        // Why: 편집기는 할 일 항목으로 시작하는 목록을 따로 읽어 빈 줄에서 끊고, 그 밖은 한 목록 안에서 종류별로 나눈다.
        let mut groups: Vec<Range<usize>> = Vec::new();
        let mut idx = 0;
        while idx < nodes.len() {
            if nodes[idx].1.is_some() {
                let mut j = idx + 1;
                while j < nodes.len() && nodes[j].1.is_some() && count_nl(&src[content_end(src, &nodes[j - 1].2)..nodes[j].2.start]) < 2 {
                    j += 1;
                }
                groups.push(idx..j);
                idx = j;
            } else {
                let mut j = idx;
                while j < nodes.len() {
                    let task = nodes[j].1.is_some();
                    let mut k = j + 1;
                    while k < nodes.len() && nodes[k].1.is_some() == task {
                        k += 1;
                    }
                    groups.push(j..k);
                    j = k;
                }
                idx = nodes.len();
            }
        }
        // Why: 번호 항목 바로 안의 할 일 목록은 편집기가 둘째 항목부터 한 단계 더 안으로 넣는다.
        if ctx.conts.last().is_some_and(Cont::is_ordered) && groups.iter().any(|g| nodes[g.start].1.is_some() && g.len() > 1) {
            return unsupported("번호 항목 안 할 일 목록");
        }
        Ok(groups
            .into_iter()
            .map(|g| {
                let task = nodes[g.start].1.is_some();
                let range = nodes[g.start].2.start..nodes[g.end - 1].2.end;
                let content: Vec<Node> = nodes[g].iter().map(|n| n.0.clone()).collect();
                let kind = if task { Kind::Task } else { Kind::Bullet };
                Blk { node: Node::with_content(if task { "taskList" } else { "bulletList" }, content), kind, range }
            })
            .collect())
    }

    fn task_marker(&self) -> Option<bool> {
        let at = |i: usize| self.ev.get(i).map(|(e, _)| e);
        match (at(self.i), at(self.i + 1)) {
            (Some(Event::TaskListMarker(c)), _) | (Some(Event::Start(Tag::Paragraph)), Some(Event::TaskListMarker(c))) => Some(*c),
            _ => None,
        }
    }

    fn table(&mut self, aligns: &[Alignment], range: Range<usize>, ctx: &Ctx) -> Res<Blk> {
        let align = |i: usize| match aligns.get(i) {
            Some(Alignment::Left) => serde_json::Value::from("left"),
            Some(Alignment::Center) => "center".into(),
            Some(Alignment::Right) => "right".into(),
            _ => serde_json::Value::Null,
        };
        let mut cell_ctx = ctx.clone();
        cell_ctx.keep_leading = false;
        cell_ctx.keep_trailing = false;
        let mut rows = Vec::new();
        loop {
            let (event, row_range) = self.peek().cloned().ok_or_else(|| Unsupported("표 구조".into()))?;
            let header = match event {
                Event::Start(Tag::TableHead) => true,
                Event::Start(Tag::TableRow) => false,
                Event::End(TagEnd::Table) => {
                    self.i += 1;
                    break;
                }
                _ => return unsupported("표 구조"),
            };
            self.i += 1;
            if !header && drops_cells(&self.src[row_range.clone()], aligns.len()) {
                // Why: 머리글보다 많은 칸은 읽을 때 버려져 저장하면 사라진다.
                return unsupported("머리글보다 칸이 많은 행");
            }
            let mut cells = Vec::new();
            while let Some((Event::Start(Tag::TableCell), _)) = self.peek() {
                self.i += 1;
                let inline = self.inline(Leaf::Cell, &cell_ctx, None)?;
                self.expect_end("표 칸")?;
                let mut cell = Node::with_content(if header { "tableHeader" } else { "tableCell" }, vec![Node::with_content("paragraph", inline.nodes)]);
                cell.attrs = serde_json::json!({ "colspan": 1, "rowspan": 1, "colwidth": null, "align": align(cells.len()) }).as_object().cloned();
                cells.push(cell);
            }
            self.expect_end("표 행")?;
            rows.push(Node::with_content("tableRow", cells));
        }
        Ok(Blk { node: Node::with_content("table", rows), kind: Kind::Table, range })
    }

    /// 인라인 내용을 읽는다. 명시된 잎 블록이면 그 끝 표시 앞에서, 아니면 다음 블록 시작 앞에서 멈춘다.
    fn inline(&mut self, leaf: Leaf, ctx: &Ctx, block_start: Option<usize>) -> Res<Inline> {
        let src = self.src;
        let mut st = InlineState {
            nodes: Vec::new(),
            marks: Vec::new(),
            cursor: None,
            at_line_start: false,
            start: self.peek().map_or(src.len(), |(_, r)| r.start),
        };
        if let Some(start) = block_start
            && leaf == Leaf::Para
            && ctx.keep_leading
        {
            let lead = strip_prefixes(&src[line_start(src, start)..start], &ctx.conts)?;
            if is_blank_run(lead) {
                st.push_text(lead);
            }
            st.cursor = Some(start);
        }
        let mut last_end = st.start;
        while let Some((event, r)) = self.peek().cloned() {
            if !is_inline_event(&event) {
                break;
            }
            self.i += 1;
            if !matches!(event, Event::TaskListMarker(_)) {
                st.gap(src, r.start, ctx)?;
            }
            match event {
                Event::Text(t) => {
                    st.push_text(&text_for(&t, &src[r.clone()]));
                    st.cursor = Some(r.end);
                }
                Event::Code(t) => {
                    let mut marks = st.marks.clone();
                    marks.push(Mark::new("code"));
                    if !t.is_empty() {
                        st.nodes.push(Node::text(&t, marks));
                    }
                    st.cursor = Some(r.end);
                }
                Event::SoftBreak => {
                    st.push_text("\n");
                    st.cursor = Some(r.end);
                    st.at_line_start = true;
                }
                Event::HardBreak => {
                    st.nodes.push(Node::new("hardBreak"));
                    st.cursor = Some(r.end);
                    st.at_line_start = true;
                }
                Event::TaskListMarker(_) => {
                    st.cursor = None;
                }
                Event::Start(Tag::Emphasis) => st.open(Mark::new("italic"), r.start),
                Event::Start(Tag::Strong) => st.open(Mark::new("bold"), r.start),
                Event::Start(Tag::Strikethrough) => st.open(Mark::new("strike"), r.start),
                Event::Start(Tag::Link { link_type, dest_url, title, .. }) => {
                    let href = match link_type {
                        LinkType::Inline | LinkType::Autolink => dest_url.to_string(),
                        LinkType::Email => format!("mailto:{dest_url}"),
                        _ => return unsupported("참조 링크"),
                    };
                    st.open(Mark::link(&href, (!title.is_empty()).then_some(&*title)), r.start);
                }
                Event::End(TagEnd::Emphasis) => st.close("italic", r.end),
                Event::End(TagEnd::Strong) => st.close("bold", r.end),
                Event::End(TagEnd::Strikethrough) => st.close("strike", r.end),
                Event::End(TagEnd::Link) => {
                    // Why: 편집기는 주소·제목의 HTML 개체를 풀지 않는다. 풀어 읽으면 양쪽 주소가 달라진다.
                    if has_entity(&src[st.cursor.unwrap_or(r.start).min(r.end)..r.end]) {
                        return unsupported("링크 주소 안 HTML 개체");
                    }
                    st.close("link", r.end);
                }
                Event::InlineHtml(html) => {
                    match html.trim().to_ascii_lowercase().as_str() {
                        "<u>" => st.marks.push(Mark::new("underline")),
                        "</u>" => match st.marks.iter().rposition(|m| m.kind == "underline") {
                            Some(pos) => {
                                st.marks.remove(pos);
                            }
                            None => return unsupported("짝이 없는 </u>"),
                        },
                        "<br>" | "<br/>" | "<br />" if leaf == Leaf::Cell => st.nodes.push(Node::new("hardBreak")),
                        _ => return unsupported("HTML"),
                    }
                    st.cursor = Some(r.end);
                }
                Event::Start(Tag::Image { .. }) => return unsupported("그림"),
                Event::FootnoteReference(_) => return unsupported("각주"),
                _ => return unsupported("지원하지 않는 인라인"),
            }
            last_end = last_end.max(r.end);
        }
        if st.marks.iter().any(|m| m.kind == "underline") {
            return unsupported("닫히지 않은 <u>");
        }
        if leaf == Leaf::Para
            && let Some(cursor) = st.cursor
            && ctx.keep_trailing
        {
            let end = src[cursor..].find('\n').map_or(src.len(), |i| cursor + i);
            let tail = &src[cursor..end];
            if is_blank_run(tail) {
                st.push_text(tail);
            }
        }
        if leaf == Leaf::Para && starts_like_ordered_marker(st.nodes.first()) {
            return unsupported("글자 번호 목록 표기");
        }
        Ok(Inline { nodes: st.nodes, start: st.start, end: last_end })
    }
}

struct Inline {
    nodes: Vec<Node>,
    start: usize,
    end: usize,
}

struct InlineState {
    nodes: Vec<Node>,
    marks: Vec<Mark>,
    /// 앞 사건이 끝난 자리. 그 사이의 공백(pulldown이 버린 공백)을 편집기처럼 글자로 되살린다.
    cursor: Option<usize>,
    at_line_start: bool,
    start: usize,
}

impl InlineState {
    fn push_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.nodes.push(Node::text(text, self.marks.clone()));
        }
    }

    fn open(&mut self, mark: Mark, at: usize) {
        self.marks.push(mark);
        self.cursor = Some(at);
    }

    fn close(&mut self, kind: &str, at: usize) {
        if let Some(pos) = self.marks.iter().rposition(|m| m.kind == kind) {
            self.marks.remove(pos);
        }
        self.cursor = Some(at);
    }

    /// 앞 사건과 `to` 사이의 공백을 글자로 넣는다. 새 줄이면 용기 표시를 지우고, 편집기와 다르게 읽힐 줄인지 본다.
    fn gap(&mut self, src: &str, to: usize, ctx: &Ctx) -> Res<()> {
        let line_start = std::mem::take(&mut self.at_line_start);
        let Some(from) = self.cursor else { return Ok(()) };
        let mut s = &src[from..to.max(from)];
        if line_start {
            let line_end = src[from..].find('\n').map_or(src.len(), |i| from + i);
            let line = &src[from..line_end];
            let (rest, lazy) = strip_line(line, &ctx.conts)?;
            check_continuation(rest, lazy, &ctx.conts)?;
            if !ctx.keep_inner {
                return Ok(());
            }
            s = &src[(from + line.len() - rest.len()).min(to.max(from))..to.max(from)];
        }
        // Why: escape(`\*`)의 글자 사건은 `\` 다음에서 시작하므로 그 `\`는 공백이 아니다.
        let s = s.strip_suffix('\\').unwrap_or(s);
        if is_blank_run(s) {
            self.push_text(s);
        }
        Ok(())
    }
}

fn is_blank_run(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b' ' || b == b'\t')
}

fn leading_spaces(s: &str) -> usize {
    s.len() - s.trim_start_matches(' ').len()
}

fn strip_prefixes<'a>(s: &'a str, conts: &[Cont]) -> Res<&'a str> {
    strip_line(s, conts).map(|(rest, _)| rest)
}

/// 줄 앞의 바깥 용기 표시(`>`·목록 들여쓰기)를 편집기처럼 지운다. 글머리 항목의 게으른 이어짐 줄이면 `true`.
fn strip_line<'a>(s: &'a str, conts: &[Cont]) -> Res<(&'a str, bool)> {
    let mut rest = s;
    for cont in conts {
        match *cont {
            Cont::Quote => {
                let trimmed = rest.trim_start_matches(' ');
                match trimmed.strip_prefix('>') {
                    Some(after) if rest.len() - trimmed.len() <= 3 => {
                        rest = after.strip_prefix([' ', '\t']).unwrap_or(after);
                    }
                    _ => return Ok((rest, false)),
                }
            }
            Cont::Item { strip, marker, kind } => {
                let spaces = leading_spaces(rest);
                match kind {
                    // Why: 편집기 번호 목록은 들여쓰기를 `표시 칸 + 숫자 길이 + 1`칸까지만 지운다.
                    ListKind::Ordered => rest = &rest[spaces.min(strip)..],
                    _ if spaces >= strip => rest = &rest[strip..],
                    // Why: 편집기 할 일 목록은 표시 칸보다 들여쓰지 않은 줄에서 항목을 끝낸다.
                    ListKind::Task if spaces <= marker => return unsupported("들여쓰지 않은 할 일 항목 이어짐 줄"),
                    ListKind::Task => rest = &rest[spaces..],
                    // Why: 편집기(marked)는 게으른 이어짐 줄을 들여쓰기째 그대로 둔다.
                    ListKind::Bullet => return Ok((rest, true)),
                }
            }
        }
    }
    Ok((rest, false))
}

/// pulldown은 문단 이어짐으로 읽지만 편집기는 새 블록으로 읽는 줄을 미지원으로 돌린다.
fn check_continuation(rest: &str, lazy: bool, conts: &[Cont]) -> Res<()> {
    let text = rest.trim_start_matches([' ', '\t']);
    let marker_line = |text: &str| ordered_marker(text).is_some();
    if lazy && (text.starts_with(['#', '<']) || marker_line(text) || text.starts_with(['*', '+', '-']) && text[1..].starts_with([' ', '\t'])) {
        return unsupported("목록을 끝내는 게으른 이어짐 줄");
    }
    if let Some(pos) = conts.iter().position(Cont::is_ordered) {
        if marker_line(text) || text.starts_with("$$") {
            return unsupported("번호 목록 안 번호 표시 줄");
        }
        // Why: 편집기는 번호 항목 안 목록의 첫 줄만 들여쓰기를 1칸 더 지워, 이어짐 줄의 공백이 달라진다.
        if conts[pos + 1..].iter().any(Cont::is_item) {
            return unsupported("번호 항목 안 목록의 이어짐 줄");
        }
    }
    Ok(())
}

fn line_start(src: &str, pos: usize) -> usize {
    src[..pos].rfind('\n').map_or(0, |i| i + 1)
}

/// 목록 항목의 용기 정보(바깥 용기 표시를 뺀 줄 기준 칸).
fn item_cont(src: &str, range: &Range<usize>, conts: &[Cont], kind: ListKind) -> Res<Cont> {
    let ls = line_start(src, range.start);
    let line_end = src[range.start..].find('\n').map_or(src.len(), |i| range.start + i);
    let before = strip_prefixes(&src[ls..range.start], conts)?;
    let rest = &src[range.start..line_end];
    let lead = leading_spaces(rest);
    let marker = &rest[lead..];
    let digits = marker.bytes().take_while(u8::is_ascii_digit).count();
    let marker_len = if marker.starts_with(['-', '*', '+']) { 1 } else { digits + usize::from(marker[digits..].starts_with(['.', ')'])) };
    let after = &marker[marker_len.min(marker.len())..];
    let spaces = leading_spaces(after);
    let pad = if spaces == 0 || spaces > 4 || after.trim().is_empty() { 1 } else { spaces };
    let marker_col = before.len() + lead;
    let strip = match kind {
        ListKind::Ordered => marker_col + digits + 1,
        _ => marker_col + marker_len + pad,
    };
    Ok(Cont::Item { strip, marker: marker_col, kind })
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// 개체 표기는 편집기와 같은 것만 푼다(`&lt; &gt; &quot; &amp;`·숫자). 그 밖(`&copy;` 등)은 글자 그대로 둔다.
fn text_for(decoded: &str, source: &str) -> String {
    if decoded == source || !(source.starts_with('&') && source.ends_with(';')) {
        return decoded.to_string();
    }
    let body = &source[1..source.len() - 1];
    let code = if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
        (1..=6).contains(&hex.len()).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
    } else if let Some(dec) = body.strip_prefix('#') {
        ((1..=7).contains(&dec.len()) && dec.bytes().all(|b| b.is_ascii_digit())).then(|| dec.parse::<u32>().ok()).flatten()
    } else {
        return match body {
            "lt" => "<".into(),
            "gt" => ">".into(),
            "quot" => "\"".into(),
            "amp" => "&".into(),
            _ => source.to_string(),
        };
    };
    match code {
        Some(code) => decode_code_point(code).to_string(),
        None => source.to_string(),
    }
}

fn decode_code_point(code: u32) -> char {
    const WINDOWS_1252: [(u32, u32); 27] = [
        (0x80, 0x20ac), (0x82, 0x201a), (0x83, 0x0192), (0x84, 0x201e), (0x85, 0x2026), (0x86, 0x2020), (0x87, 0x2021),
        (0x88, 0x02c6), (0x89, 0x2030), (0x8a, 0x0160), (0x8b, 0x2039), (0x8c, 0x0152), (0x8e, 0x017d), (0x91, 0x2018),
        (0x92, 0x2019), (0x93, 0x201c), (0x94, 0x201d), (0x95, 0x2022), (0x96, 0x2013), (0x97, 0x2014), (0x98, 0x02dc),
        (0x99, 0x2122), (0x9a, 0x0161), (0x9b, 0x203a), (0x9c, 0x0153), (0x9e, 0x017e), (0x9f, 0x0178),
    ];
    if code == 0 || code > 0x10ffff || (0xd800..=0xdfff).contains(&code) {
        return '\u{fffd}';
    }
    let mapped = WINDOWS_1252.iter().find(|(from, _)| *from == code).map_or(code, |(_, to)| *to);
    char::from_u32(mapped).unwrap_or('\u{fffd}')
}

fn has_entity(s: &str) -> bool {
    s.match_indices('&').any(|(i, _)| {
        let rest = &s[i + 1..];
        let body_len = rest.find(';').unwrap_or(0);
        body_len > 0 && rest[..body_len].chars().all(|c| c.is_ascii_alphanumeric() || c == '#')
    })
}

/// 편집기 번호 목록 tokenizer는 `a.`·`IV.`·10자리 넘는 숫자도 목록으로 읽는다. pulldown은 문단으로 읽으므로 맞출 수 없다.
fn starts_like_ordered_marker(first: Option<&Node>) -> bool {
    first.and_then(|n| n.text.as_deref()).is_some_and(|text| ordered_marker(text).is_some_and(|m| !m.digits || m.len > 9))
}

struct MarkerInfo {
    digits: bool,
    len: usize,
}

/// 편집기 번호 목록 표시(`1.`·`1)`·`a.`·`iv.`, 뒤에 공백)로 시작하는 줄인지.
fn ordered_marker(text: &str) -> Option<MarkerInfo> {
    let text = text.trim_start();
    let len = text.bytes().take_while(u8::is_ascii_alphanumeric).count();
    let (marker, rest) = text.split_at(len);
    if len == 0 || !(rest.starts_with(['.', ')']) && rest[1..].starts_with([' ', '\t'])) {
        return None;
    }
    let digits = marker.bytes().all(|b| b.is_ascii_digit());
    let letters = marker.bytes().all(|b| b.is_ascii_alphabetic());
    let roman = marker.bytes().all(|b| b"ivxlcdm".contains(&b)) || marker.bytes().all(|b| b"IVXLCDM".contains(&b));
    (digits || (letters && (len <= 2 || roman))).then_some(MarkerInfo { digits, len })
}

fn drops_cells(row: &str, columns: usize) -> bool {
    let line = row.trim_end_matches('\n').trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = if line.ends_with('|') && !line.ends_with("\\|") { &line[..line.len() - 1] } else { line };
    let mut cells: Vec<String> = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let last = cells.last_mut().expect("cell");
                last.push(c);
                if let Some(n) = chars.next() {
                    last.push(n);
                }
            }
            '|' => cells.push(String::new()),
            _ => cells.last_mut().expect("cell").push(c),
        }
    }
    cells.iter().skip(columns).any(|c| !c.trim().is_empty())
}

enum Region {
    Doc,
    Quote(Range<usize>),
    /// 글머리 목록 항목. 마지막 항목이 아니면 끝의 빈 줄도 빈 문단이 된다.
    Item { range: Range<usize>, last: bool },
}

fn count_nl(s: &str) -> usize {
    s.bytes().filter(|b| *b == b'\n').count()
}

fn content_end(src: &str, range: &Range<usize>) -> usize {
    range.start + src[range.clone()].trim_end().len()
}

/// 블록 뒤 빈 줄에서 나오는 문단 구분 개수. 할 일 목록은 마지막 줄의 줄바꿈 1개를 자기 것으로 가진다.
fn separators_after(kind: Kind, newlines: usize) -> usize {
    if kind == Kind::Task {
        let rest = newlines.saturating_sub(1);
        if rest == 1 { 1 } else { rest / 2 }
    } else {
        newlines / 2
    }
}

/// 편집기는 블록 사이 빈 줄 2개마다 빈 문단 1개를 만든다(문서·인용의 앞뒤는 더 많이). 같은 개수를 넣는다.
fn with_empties(src: &str, blocks: Vec<Blk>, region: Region) -> Vec<Node> {
    let mut out = Vec::with_capacity(blocks.len());
    let empties = |n: usize, out: &mut Vec<Node>| out.extend((0..n).map(|_| Node::new("paragraph")));
    let Some(first) = blocks.first() else {
        if let Region::Doc = region {
            empties(count_nl(src) / 2, &mut out);
        }
        return out;
    };
    let lead = match &region {
        Region::Doc => count_nl(&src[..first.range.start]),
        Region::Quote(r) => count_nl(&src[r.start..first.range.start]),
        Region::Item { .. } => 0,
    };
    // Why: 할 일 목록 tokenizer는 앞의 빈 줄을 자기 것으로 가져간다.
    if first.kind != Kind::Task {
        empties(lead / 2, &mut out);
    }
    let mut prev: Option<(Kind, usize)> = None;
    for blk in blocks {
        if let Some((kind, end)) = prev
            && blk.kind != Kind::Task
        {
            let n = count_nl(&src[end..blk.range.start.max(end)]);
            empties(separators_after(kind, n).saturating_sub(1), &mut out);
        }
        prev = Some((blk.kind, content_end(src, &blk.range)));
        out.push(blk.node);
    }
    let (kind, end) = prev.expect("non-empty");
    let trailing = match &region {
        Region::Doc => separators_after(kind, count_nl(&src[end..])),
        Region::Quote(r) => {
            let stop = if src[..r.end].ends_with('\n') { r.end - 1 } else { r.end };
            separators_after(kind, count_nl(&src[end..stop.max(end)]))
        }
        Region::Item { range, last } => {
            if *last { 0 } else { count_nl(&src[end..range.end.max(end)]).saturating_sub(1) / 2 }
        }
    };
    empties(trailing, &mut out);
    out
}

/// 편집기 판정(왕복 뒤 토큰 종류별 개수가 줄면 미지원)과 같은 기준으로 비교할 구조 개수.
pub(crate) fn census(markdown: &str) -> HashMap<&'static str, usize> {
    let src = prepare(markdown);
    let events: Vec<(Event, Range<usize>)> = Parser::new_ext(&src, options()).into_offset_iter().collect();
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    // Why: 번호·할 일 목록 항목은 편집기가 항상 문단으로 읽으므로 붙은·느슨한 목록의 문단 개수 차이를 세지 않는다.
    let mut stack: Vec<Option<bool>> = Vec::new();
    let mut ordered_stack: Vec<bool> = Vec::new();
    let mut leaf_end = 0usize;
    for (i, (event, r)) in events.iter().enumerate() {
        let key: Option<&'static str> = match event {
            Event::Start(tag) => {
                let key = match tag {
                    Tag::Paragraph => match stack.last() {
                        Some(Some(true)) => None,
                        _ => Some("paragraph"),
                    },
                    Tag::Heading { .. } => Some("heading"),
                    Tag::BlockQuote(_) => Some("blockquote"),
                    Tag::CodeBlock(_) => Some("code"),
                    Tag::HtmlBlock => Some("html"),
                    Tag::List(start) => {
                        ordered_stack.push(start.is_some());
                        Some("list")
                    }
                    Tag::Item => Some("list_item"),
                    Tag::Table(_) => Some("table"),
                    Tag::TableHead | Tag::TableRow => Some("table_row"),
                    Tag::TableCell => Some("table_cell"),
                    Tag::Emphasis => Some("em"),
                    Tag::Strong => Some("strong"),
                    Tag::Strikethrough => Some("del"),
                    Tag::Link { .. } => Some("link"),
                    Tag::Image { .. } => Some("image"),
                    Tag::FootnoteDefinition(_) => Some("footnote"),
                    _ => Some("other"),
                };
                let frame = match tag {
                    Tag::Item => {
                        let task = matches!(events.get(i + 1), Some((Event::TaskListMarker(_), _)))
                            || matches!(
                                (events.get(i + 1), events.get(i + 2)),
                                (Some((Event::Start(Tag::Paragraph), _)), Some((Event::TaskListMarker(_), _)))
                            );
                        Some(task || ordered_stack.last().copied().unwrap_or(false))
                    }
                    Tag::BlockQuote(_) | Tag::TableCell | Tag::FootnoteDefinition(_) => Some(false),
                    _ => None,
                };
                stack.push(frame);
                key
            }
            Event::End(end) => {
                stack.pop();
                if matches!(end, TagEnd::List(_)) {
                    ordered_stack.pop();
                }
                None
            }
            Event::Text(_) => {
                let source = &src[r.clone()];
                let escaped = r.start > 0
                    && leaf_end < r.start
                    && src.as_bytes()[r.start - 1] == b'\\'
                    && source.len() == 1
                    && source.as_bytes()[0].is_ascii_punctuation();
                leaf_end = r.end;
                escaped.then_some("escape")
            }
            Event::Code(_) => Some("codespan"),
            Event::Html(_) | Event::InlineHtml(_) => Some("html"),
            Event::HardBreak => Some("br"),
            Event::Rule => Some("hr"),
            Event::TaskListMarker(_) => Some("task"),
            Event::FootnoteReference(_) => Some("footnote"),
            _ => None,
        };
        if !matches!(event, Event::Start(_) | Event::End(_)) {
            leaf_end = leaf_end.max(r.end);
        }
        if let Some(key) = key {
            *counts.entry(key).or_default() += 1;
        }
    }
    counts
}
