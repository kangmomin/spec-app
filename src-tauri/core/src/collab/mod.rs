//! 실시간 공동 편집의 공용 기반: Markdown ⇄ 편집기 문서 ⇄ Y 문서, 프레임 codec, 오류 코드.
//! 기준은 편집기(`@tiptap/markdown`)다. 사례 `contract/collab/cases.json`과 결과가 같아야 한다.

pub mod codes;
pub mod frame;
pub mod markdown;
pub mod ydoc;

#[cfg(test)]
mod tests;

use yrs::Doc;

use crate::docs::EditableMeta;
pub use markdown::{Mark, Node, Unsupported};
pub use ydoc::CollabError;

/// 편집기 문서로 읽은 뒤 다시 써도 내용이 줄지 않는 Markdown이면 그 문서를 돌려준다.
pub fn check(markdown: &str) -> Result<Node, Unsupported> {
    let doc = markdown::parse(markdown)?;
    let canonical = markdown::serialize(&doc);
    // Why: 다시 읽은 문서가 다르면 저장할 때마다 내용이 바뀐다.
    if markdown::parse(&canonical).ok().as_ref() != Some(&doc) {
        return Err(Unsupported("다시 읽으면 달라지는 표기".into()));
    }
    let before = markdown::census(markdown);
    let after = markdown::census(&canonical);
    if let Some((key, _)) = before.iter().find(|(key, count)| after.get(*key).copied().unwrap_or(0) < **count) {
        return Err(Unsupported(format!("저장하면 사라지는 구조: {key}")));
    }
    Ok(doc)
}

pub fn is_supported(markdown: &str) -> bool {
    check(markdown).is_ok()
}

/// Markdown 본문 → Y 문서 전체 상태(v1 update). 지원하지 않는 Markdown이면 오류.
pub fn from_markdown(markdown: &str) -> Result<Vec<u8>, CollabError> {
    initial_state(markdown, None, None)
}

/// 본문과 meta로 새 Y 문서 상태를 만든다. `client_id`는 고정 사례를 만들 때만 준다.
pub fn initial_state(markdown: &str, meta: Option<&EditableMeta>, client_id: Option<u64>) -> Result<Vec<u8>, CollabError> {
    let node = check(markdown)?;
    let doc = ydoc::new_doc(client_id);
    ydoc::write_body(&doc, &node);
    if let Some(meta) = meta {
        ydoc::write_meta(&doc, meta);
    }
    Ok(ydoc::encode_state(&doc))
}

/// Y 문서 body → 정규 Markdown(편집기 직렬화와 같은 결과). 파일 본문 모양은 `render_doc`이 맞춘다.
pub fn to_markdown(doc: &Doc) -> String {
    markdown::serialize(&ydoc::body_node(doc))
}

/// Y 상태(v1 update) → 정규 Markdown.
pub fn update_to_markdown(update: &[u8]) -> Result<String, CollabError> {
    Ok(to_markdown(&ydoc::doc_from_update(update)?))
}
