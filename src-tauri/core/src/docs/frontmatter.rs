use serde_yaml_ng::{Mapping, Value};

use super::{DocMeta, DocStatus, EditableMeta};
use crate::error::{AppError, ErrorCode, Result};

const BOM: &str = "\u{feff}";
const FENCE: &str = "---";

#[derive(Debug)]
pub struct Parsed<'a> {
    pub mapping: Mapping,
    pub meta: DocMeta,
    pub body: &'a str,
    head: &'a str,
    bom: bool,
}

impl Parsed<'_> {
    // Why: 속성 값이 그대로이면 front matter 원문(주석·표기)을 바꾸지 않는다.
    pub fn with_body(&self, body: &str) -> Vec<u8> {
        let mut out = String::with_capacity(self.head.len() + body.len() + 1);
        out.push_str(self.head);
        if !self.head.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(body);
        out.into_bytes()
    }

    pub fn with_mapping(&self, mapping: &Mapping, body: &str) -> Result<Vec<u8>> {
        render(self.bom, mapping, body)
    }
}

pub fn parse(bytes: &[u8]) -> std::result::Result<Parsed<'_>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "UTF-8 텍스트가 아닙니다".to_string())?;
    let (bom, rest) = match text.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let no_front_matter = || "front matter가 없습니다".to_string();
    let mut lines = line_spans(rest);
    let (_, first_end, first) = lines.next().ok_or_else(no_front_matter)?;
    if first.trim_end() != FENCE {
        return Err(no_front_matter());
    }
    let (yaml_end, head_end) = lines
        .find(|(_, _, line)| line.trim_end() == FENCE)
        .map(|(start, end, _)| (start, end))
        .ok_or_else(|| "front matter의 닫는 줄(---)이 없습니다".to_string())?;
    let yaml = &rest[first_end..yaml_end];
    let value: Value = serde_yaml_ng::from_str(yaml).map_err(|e| format!("YAML 형식 오류: {e}"))?;
    let mapping = match value {
        Value::Mapping(m) => m,
        _ => return Err(invalid_field("id")),
    };
    let meta = meta_from(&mapping)?;
    let head_len = text.len() - rest.len() + head_end;
    Ok(Parsed { mapping, meta, body: &rest[head_end..], head: &text[..head_len], bom })
}

// Why: 줄 끝(`\n`)을 포함한 바이트 범위가 있어야 원문을 그대로 잘라 붙일 수 있다.
fn line_spans(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= text.len() {
            return None;
        }
        let end = text[start..].find('\n').map_or(text.len(), |i| start + i + 1);
        let line = text[start..end].trim_end_matches('\n');
        let span = (start, end, line);
        start = end;
        Some(span)
    })
}

fn invalid_field(key: &str) -> String {
    format!("필수 속성이 없거나 값이 잘못되었습니다: {key}")
}

fn meta_from(m: &Mapping) -> std::result::Result<DocMeta, String> {
    let required = |key: &str| match m.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        _ => Err(invalid_field(key)),
    };
    let optional_text = |key: &str| match m.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(invalid_field(key)),
    };
    let list = |key: &str| match m.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Sequence(items)) => items
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(|| invalid_field(key)))
            .collect(),
        _ => Err(invalid_field(key)),
    };
    let status = DocStatus::parse(&required("status")?).ok_or_else(|| invalid_field("status"))?;
    Ok(DocMeta {
        id: required("id")?,
        title: required("title")?,
        status,
        version: optional_text("version")?,
        features: list("features")?,
        related: list("related")?,
        qa: list("qa")?,
    })
}

pub fn render(bom: bool, mapping: &Mapping, body: &str) -> Result<Vec<u8>> {
    let yaml = serde_yaml_ng::to_string(mapping).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    let mut out = String::with_capacity(yaml.len() + body.len() + 12);
    if bom {
        out.push_str(BOM);
    }
    out.push_str(FENCE);
    out.push('\n');
    out.push_str(&yaml);
    out.push_str(FENCE);
    out.push('\n');
    out.push_str(body);
    Ok(out.into_bytes())
}

pub fn new_mapping(meta: &DocMeta) -> Mapping {
    let mut m = Mapping::new();
    m.insert("id".into(), meta.id.clone().into());
    m.insert("title".into(), meta.title.clone().into());
    set_editable(&mut m, meta);
    m
}

// Why: id·title은 디스크 값을 유지한다(title은 이름 변경만 바꾼다). 기존 키의 자리는 insert가 유지한다.
pub fn set_editable(mapping: &mut Mapping, meta: &DocMeta) {
    let list = |items: &[String]| Value::Sequence(items.iter().cloned().map(Value::String).collect());
    mapping.insert("status".into(), meta.status.as_str().into());
    mapping.insert("version".into(), meta.version.clone().into());
    mapping.insert("features".into(), list(&meta.features));
    mapping.insert("related".into(), list(&meta.related));
    mapping.insert("qa".into(), list(&meta.qa));
}

pub fn set_title(mapping: &mut Mapping, title: &str) {
    mapping.insert("title".into(), title.into());
}

pub fn editable_equal(a: &DocMeta, b: &DocMeta) -> bool {
    a.status == b.status && a.version == b.version && a.features == b.features && a.related == b.related && a.qa == b.qa
}

/// 편집기 저장과 같은 본문 모양: 앞뒤 빈 줄을 지우고 `\n본문\n`(빈 본문은 "").
pub fn to_file_body(markdown: &str) -> String {
    // Why: 앞의 빈 줄이 2개 이상이면 다시 읽을 때 빈 문단이 되어 저장할 때마다 늘어난다.
    let trimmed = markdown.trim_start_matches('\n').trim_end_matches('\n');
    if trimmed.is_empty() { String::new() } else { format!("\n{trimmed}\n") }
}

/// 현재 파일 바이트에 새 속성·본문을 넣은 파일 바이트. 서버 기록과 앱 기록이 같은 결과를 내도록 둘 다 이 함수를 쓴다.
pub fn render_doc(current: &[u8], meta: &EditableMeta, body: &str) -> Result<Vec<u8>> {
    let parsed = parse(current).map_err(|reason| AppError::new(ErrorCode::FrontmatterInvalid, reason))?;
    let body = to_file_body(body);
    let next = meta.apply_to(&parsed.meta);
    if editable_equal(&parsed.meta, &next) {
        return Ok(parsed.with_body(&body));
    }
    let mut mapping = parsed.mapping.clone();
    set_editable(&mut mapping, &next);
    parsed.with_mapping(&mapping, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "---\nid: ENR-001\ntitle: 수강권 관리 정책\nstatus: review\nversion: v1.1.0\nfeatures: [결제, 강의, 알림]\nrelated: [PAY-001, LEC-002]\nqa: [TC-021, TC-022]\n---\n\n본문 (Markdown)\n";

    fn meta() -> DocMeta {
        DocMeta {
            id: "ENR-001".into(),
            title: "수강권 관리 정책".into(),
            status: DocStatus::Review,
            version: "v1.1.0".into(),
            features: vec!["결제".into(), "강의".into(), "알림".into()],
            related: vec!["PAY-001".into(), "LEC-002".into()],
            qa: vec!["TC-021".into(), "TC-022".into()],
        }
    }

    fn err_of(text: &[u8]) -> String {
        parse(text).unwrap_err()
    }

    #[test]
    fn ac06_parse_reads_seven_fields_and_body() {
        let p = parse(DOC.as_bytes()).unwrap();
        assert_eq!(p.meta, meta());
        assert_eq!(p.body, "\n본문 (Markdown)\n");
    }

    #[test]
    fn ac06_parse_applies_defaults_for_optional_fields() {
        let p = parse("---\nid: NSI-001\ntitle: 개요\nstatus: draft\n---\n".as_bytes()).unwrap();
        assert_eq!(p.meta.version, "");
        assert!(p.meta.features.is_empty() && p.meta.related.is_empty() && p.meta.qa.is_empty());
        let p = parse("---\nid: NSI-001\ntitle: 개요\nstatus: draft\nversion:\nfeatures:\n---\n".as_bytes()).unwrap();
        assert_eq!(p.meta.version, "");
        assert!(p.meta.features.is_empty());
        assert_eq!(p.body, "");
    }

    #[test]
    fn ac06_parse_accepts_bom_and_crlf() {
        let crlf = DOC.replace('\n', "\r\n");
        let text = format!("\u{feff}{crlf}");
        let p = parse(text.as_bytes()).unwrap();
        assert_eq!(p.meta, meta());
        assert_eq!(p.body, "\r\n본문 (Markdown)\r\n");
        let head_len = crlf.find("---\r\n\r\n").unwrap() + "---\r\n".len();
        assert_eq!(p.with_body("새 본문"), format!("\u{feff}{}새 본문", &crlf[..head_len]).into_bytes());
    }

    #[test]
    fn ac06_parse_reads_special_values_as_strings() {
        let p = parse("---\nid: '001'\ntitle: no\nstatus: draft\nversion: 001\nfeatures: ['a: b', yes]\n---\n".as_bytes()).unwrap();
        assert_eq!(p.meta.id, "001");
        assert_eq!(p.meta.title, "no");
        assert_eq!(p.meta.version, "001");
        assert_eq!(p.meta.features, vec!["a: b", "yes"]);
    }

    #[test]
    fn ac06_render_round_trips_special_values() {
        let mut m = meta();
        m.title = "no".into();
        m.id = "001".into();
        m.version = "001".into();
        m.features = vec!["a: b".into(), "- 목록".into(), "#주석 아님".into(), "true".into(), "null".into(), "".into()];
        m.related = vec!["[x]".into(), "{y}".into()];
        let bytes = render(false, &new_mapping(&m), "본문\n").unwrap();
        let p = parse(&bytes).unwrap();
        assert_eq!(p.meta, m);
        assert_eq!(p.body, "본문\n");
    }

    #[test]
    fn ac04_render_new_doc_front_matter_format() {
        let m = DocMeta {
            id: "ENR-001".into(),
            title: "수강권".into(),
            status: DocStatus::Draft,
            version: String::new(),
            features: vec![],
            related: vec![],
            qa: vec![],
        };
        let text = String::from_utf8(render(false, &new_mapping(&m), "").unwrap()).unwrap();
        assert_eq!(text, "---\nid: ENR-001\ntitle: 수강권\nstatus: draft\nversion: ''\nfeatures: []\nrelated: []\nqa: []\n---\n");
    }

    #[test]
    fn ac06_set_editable_changes_only_five_keys_and_keeps_order() {
        let text = "---\nauthor: 김기획\nstatus: draft\nid: ENR-001\ntitle: 수강권\nextra: [1, 2]\n---\n";
        let p = parse(text.as_bytes()).unwrap();
        let mut changed = meta();
        changed.id = "BAD-999".into();
        changed.title = "바꾸면 안 됨".into();
        let mut mapping = p.mapping.clone();
        set_editable(&mut mapping, &changed);
        let out = String::from_utf8(p.with_mapping(&mapping, "").unwrap()).unwrap();
        let again = parse(out.as_bytes()).unwrap();
        assert_eq!(again.meta.id, "ENR-001");
        assert_eq!(again.meta.title, "수강권");
        assert_eq!(again.meta.status, DocStatus::Review);
        assert_eq!(again.meta.qa, changed.qa);
        let keys: Vec<&str> = again.mapping.keys().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(keys, ["author", "status", "id", "title", "extra", "version", "features", "related", "qa"]);
        assert_eq!(again.mapping.get("extra"), p.mapping.get("extra"));
    }

    #[test]
    fn ac06_editable_equal_ignores_id_and_title() {
        let mut other = meta();
        other.id = "X-1".into();
        other.title = "다른 제목".into();
        assert!(editable_equal(&meta(), &other));
        other.qa.push("TC-1".into());
        assert!(!editable_equal(&meta(), &other));
    }

    #[test]
    fn ec17_parse_without_front_matter_is_meta_error() {
        assert!(!err_of("# 제목만 있다\n".as_bytes()).is_empty());
        assert!(!err_of(b"").is_empty());
        assert!(!err_of("---\nid: ENR-001\n닫는 줄 없음\n".as_bytes()).is_empty());
    }

    #[test]
    fn ec17_parse_yaml_error_is_meta_error() {
        assert!(!err_of("---\nid: [ENR-001\ntitle: x\n---\n".as_bytes()).is_empty());
        assert!(!err_of("---\ntitle: a: b\n---\n".as_bytes()).is_empty());
    }

    #[test]
    fn ec17_parse_missing_or_invalid_required_field_is_meta_error() {
        let cases = [
            "---\ntitle: 제목\nstatus: draft\n---\n",
            "---\nid: ENR-001\nstatus: draft\n---\n",
            "---\nid: ENR-001\ntitle: 제목\n---\n",
            "---\nid: ENR-001\ntitle: 제목\nstatus: done\n---\n",
            "---\nid: 1\ntitle: 제목\nstatus: draft\n---\n",
            "---\nid: ''\ntitle: 제목\nstatus: draft\n---\n",
            "---\nid: ENR-001\ntitle: 제목\nstatus: draft\nfeatures: 결제\n---\n",
            "---\nid: ENR-001\ntitle: 제목\nstatus: draft\nqa: [1, 2]\n---\n",
            "---\nid: ENR-001\ntitle: 제목\nstatus: draft\nversion: [v1]\n---\n",
            "---\n---\n",
            "---\n- 목록\n---\n",
        ];
        for text in cases {
            assert!(parse(text.as_bytes()).is_err(), "{text}");
        }
    }

    #[test]
    fn ec17_parse_non_utf8_is_meta_error() {
        let mut bytes = b"---\nid: ENR-001\ntitle: ".to_vec();
        bytes.extend_from_slice(&[0xC1, 0xA6, 0xB8, 0xF1]);
        bytes.extend_from_slice(b"\nstatus: draft\n---\n");
        assert!(!err_of(&bytes).is_empty());
    }

    #[test]
    fn ac06_with_body_keeps_front_matter_text_including_comments() {
        let text = "---\nid: ENR-001 # 주석\ntitle: 수강권\nstatus: draft\nfeatures: [결제, 강의]\n---\n옛 본문\n";
        let p = parse(text.as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(p.with_body("새 본문\n")).unwrap(),
            "---\nid: ENR-001 # 주석\ntitle: 수강권\nstatus: draft\nfeatures: [결제, 강의]\n---\n새 본문\n"
        );
    }

    #[test]
    fn ac06_with_body_adds_newline_when_closing_line_is_last() {
        let p = parse("---\nid: ENR-001\ntitle: 수강권\nstatus: draft\n---".as_bytes()).unwrap();
        assert_eq!(p.body, "");
        assert_eq!(
            String::from_utf8(p.with_body("본문")).unwrap(),
            "---\nid: ENR-001\ntitle: 수강권\nstatus: draft\n---\n본문"
        );
    }

    #[test]
    fn render_doc_keeps_front_matter_bytes_when_meta_is_same() {
        let text = "\u{feff}---\r\nid: ENR-001 # 주석\r\ntitle: 수강권\r\nstatus: review\r\nfeatures: [결제]\r\n---\r\n옛 본문\r\n";
        let p = parse(text.as_bytes()).unwrap();
        let same = EditableMeta::from(&p.meta);
        let out = render_doc(text.as_bytes(), &same, "\n\n새 본문\n\n").unwrap();
        let head_len = text.find("---\r\n옛").unwrap() + "---\r\n".len();
        assert_eq!(out, format!("{}\n새 본문\n", &text[..head_len]).into_bytes());
    }

    #[test]
    fn render_doc_rewrites_front_matter_when_meta_changes() {
        let text = "---\nauthor: 김기획\nid: ENR-001\ntitle: 수강권\nstatus: draft\n---\n옛 본문\n";
        let mut changed = EditableMeta::from(&parse(text.as_bytes()).unwrap().meta);
        changed.status = DocStatus::Approved;
        changed.qa = vec!["TC-1".into()];
        let out = render_doc(text.as_bytes(), &changed, "본문").unwrap();
        let again = parse(&out).unwrap();
        assert_eq!(again.meta.id, "ENR-001");
        assert_eq!(again.meta.title, "수강권");
        assert_eq!(EditableMeta::from(&again.meta), changed);
        assert_eq!(again.mapping.get("author"), Some(&Value::from("김기획")));
        assert_eq!(again.body, "\n본문\n");
    }

    #[test]
    fn render_doc_empty_body_and_invalid_front_matter() {
        let text = "---\nid: ENR-001\ntitle: 수강권\nstatus: draft\n---\n옛 본문\n";
        let meta = EditableMeta::from(&parse(text.as_bytes()).unwrap().meta);
        assert_eq!(render_doc(text.as_bytes(), &meta, "\n\n").unwrap(), "---\nid: ENR-001\ntitle: 수강권\nstatus: draft\n---\n".as_bytes());
        let err = render_doc("# 제목만\n".as_bytes(), &meta, "본문").unwrap_err();
        assert_eq!(err.code, ErrorCode::FrontmatterInvalid);
    }

    #[test]
    fn to_file_body_matches_editor_save_shape() {
        assert_eq!(to_file_body(""), "");
        assert_eq!(to_file_body("\n\n"), "");
        assert_eq!(to_file_body("a"), "\na\n");
        assert_eq!(to_file_body("\n\na\n\nb\n\n"), "\na\n\nb\n");
        assert_eq!(to_file_body(&to_file_body("  a  ")), "\n  a  \n");
    }
}
