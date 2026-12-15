//! WebSocket·앱 channel 프레임 codec.
//! `[kind u8][docId 길이 u8][docId][u32 json_len][json][u32 bin_len][bin][u32 sv_len][sv]`
//! 길이 u32는 big-endian(네트워크 순서)이다. 없는 칸은 길이 0. 사례: `contract/ws/frames.json`.

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::codes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    Join = 1,
    Joined = 2,
    Update = 3,
    Ack = 4,
    Saved = 5,
    Leave = 6,
    Presence = 7,
    Access = 8,
    Gone = 9,
    Tree = 10,
    Error = 11,
    Ping = 12,
    Pong = 13,
    /// 앱 channel 전용(Rust → 편집기).
    Ready = 14,
    Reset = 15,
    Rejected = 16,
}

impl FrameKind {
    pub const ALL: [FrameKind; 16] = [
        FrameKind::Join,
        FrameKind::Joined,
        FrameKind::Update,
        FrameKind::Ack,
        FrameKind::Saved,
        FrameKind::Leave,
        FrameKind::Presence,
        FrameKind::Access,
        FrameKind::Gone,
        FrameKind::Tree,
        FrameKind::Error,
        FrameKind::Ping,
        FrameKind::Pong,
        FrameKind::Ready,
        FrameKind::Reset,
        FrameKind::Rejected,
    ];

    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| *k as u8 == value)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FrameKind::Join => "join",
            FrameKind::Joined => "joined",
            FrameKind::Update => "update",
            FrameKind::Ack => "ack",
            FrameKind::Saved => "saved",
            FrameKind::Leave => "leave",
            FrameKind::Presence => "presence",
            FrameKind::Access => "access",
            FrameKind::Gone => "gone",
            FrameKind::Tree => "tree",
            FrameKind::Error => "error",
            FrameKind::Ping => "ping",
            FrameKind::Pong => "pong",
            FrameKind::Ready => "ready",
            FrameKind::Reset => "reset",
            FrameKind::Rejected => "rejected",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }

    /// WebSocket에는 없고 앱 channel(Rust → 편집기)에만 쓰는 종류.
    pub fn app_channel_only(self) -> bool {
        matches!(self, FrameKind::Ready | FrameKind::Reset | FrameKind::Rejected)
    }
}

/// 문서 상태를 싣지 않는 프레임의 상한.
pub const SMALL_FRAME_MAX: usize = 64 * 1024;

/// 종류별 프레임 최대 바이트. `joined`·`update`(와 문서 전체를 싣는 channel `ready`·`reset`)는 `doc_max_bytes`×2 + 64 KiB.
pub fn max_frame_bytes(kind: FrameKind, doc_max_bytes: usize) -> usize {
    match kind {
        FrameKind::Joined | FrameKind::Update | FrameKind::Ready | FrameKind::Reset => {
            doc_max_bytes.saturating_mul(2).saturating_add(SMALL_FRAME_MAX)
        }
        _ => SMALL_FRAME_MAX,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("프레임이 비었습니다")]
    Empty,
    #[error("모르는 프레임 종류입니다: {0}")]
    UnknownKind(u8),
    #[error("프레임이 중간에 끝났습니다")]
    Truncated,
    #[error("프레임 끝에 남는 바이트가 있습니다")]
    TrailingBytes,
    #[error("docId 형식이 틀렸습니다")]
    InvalidDocId,
    #[error("프레임이 너무 큽니다: {len} > {max}")]
    TooLarge { len: usize, max: usize },
    #[error("JSON 칸을 읽을 수 없습니다: {0}")]
    InvalidJson(String),
}

impl FrameError {
    pub fn code(&self) -> &'static str {
        match self {
            FrameError::TooLarge { .. } => codes::TOO_LARGE,
            _ => codes::BAD_REQUEST,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    /// 문서와 무관한 프레임(`ping`·`tree` 등)은 빈 문자열.
    pub doc_id: String,
    /// JSON 글자(UTF-8). 없으면 빈 값.
    pub json: Vec<u8>,
    /// yrs v1 update.
    pub bin: Vec<u8>,
    /// yrs state vector(v1).
    pub sv: Vec<u8>,
}

impl Frame {
    pub fn new(kind: FrameKind, doc_id: impl Into<String>) -> Self {
        Frame { kind, doc_id: doc_id.into(), json: Vec::new(), bin: Vec::new(), sv: Vec::new() }
    }

    pub fn with_json<T: Serialize + ?Sized>(mut self, value: &T) -> Self {
        self.json = serde_json::to_vec(value).expect("JSON 직렬화");
        self
    }

    pub fn with_bin(mut self, bin: Vec<u8>) -> Self {
        self.bin = bin;
        self
    }

    pub fn with_sv(mut self, sv: Vec<u8>) -> Self {
        self.sv = sv;
        self
    }

    /// JSON 칸을 읽는다. 칸이 비었으면 None.
    pub fn json<T: DeserializeOwned>(&self) -> Result<Option<T>, FrameError> {
        if self.json.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(&self.json).map(Some).map_err(|e| FrameError::InvalidJson(e.to_string()))
    }

    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        if !self.doc_id.is_empty() && !codes::is_valid_doc_id(&self.doc_id) {
            return Err(FrameError::InvalidDocId);
        }
        let len = |field: &[u8]| u32::try_from(field.len()).map_err(|_| FrameError::TooLarge { len: field.len(), max: u32::MAX as usize });
        let mut out = Vec::with_capacity(2 + self.doc_id.len() + 12 + self.json.len() + self.bin.len() + self.sv.len());
        out.push(self.kind as u8);
        out.push(self.doc_id.len() as u8);
        out.extend_from_slice(self.doc_id.as_bytes());
        for field in [&self.json, &self.bin, &self.sv] {
            out.extend_from_slice(&len(field)?.to_be_bytes());
            out.extend_from_slice(field);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Frame, FrameError> {
        let (&kind, mut rest) = bytes.split_first().ok_or(FrameError::Empty)?;
        let kind = FrameKind::from_u8(kind).ok_or(FrameError::UnknownKind(kind))?;
        let (&id_len, after) = rest.split_first().ok_or(FrameError::Truncated)?;
        rest = after;
        let (id, after) = take(rest, id_len as usize)?;
        rest = after;
        let doc_id = std::str::from_utf8(id).map_err(|_| FrameError::InvalidDocId)?.to_string();
        if !doc_id.is_empty() && !codes::is_valid_doc_id(&doc_id) {
            return Err(FrameError::InvalidDocId);
        }
        let mut fields: [Vec<u8>; 3] = Default::default();
        for field in &mut fields {
            let (len, after) = take(rest, 4)?;
            let len = u32::from_be_bytes(len.try_into().expect("4 bytes")) as usize;
            let (value, after) = take(after, len)?;
            *field = value.to_vec();
            rest = after;
        }
        if !rest.is_empty() {
            return Err(FrameError::TrailingBytes);
        }
        let [json, bin, sv] = fields;
        Ok(Frame { kind, doc_id, json, bin, sv })
    }

    /// 종류별 상한을 먼저 확인하고 읽는다(큰 프레임을 풀기 전에 거부).
    pub fn decode_limited(bytes: &[u8], doc_max_bytes: usize) -> Result<Frame, FrameError> {
        let &kind = bytes.first().ok_or(FrameError::Empty)?;
        let kind = FrameKind::from_u8(kind).ok_or(FrameError::UnknownKind(kind))?;
        let max = max_frame_bytes(kind, doc_max_bytes);
        if bytes.len() > max {
            return Err(FrameError::TooLarge { len: bytes.len(), max });
        }
        Frame::decode(bytes)
    }
}

fn take(bytes: &[u8], len: usize) -> Result<(&[u8], &[u8]), FrameError> {
    if bytes.len() < len {
        return Err(FrameError::Truncated);
    }
    Ok(bytes.split_at(len))
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// 서버·앱·편집기(TS)가 같은 바이트를 쓰는지 확인하는 사례.
    const FRAMES_PATH: &str = "../../contract/ws/frames.json";
    const FRAMES: &str = include_str!("../../../../contract/ws/frames.json");
    const DOC_MAX: usize = 4 * 1024 * 1024;

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    struct Contract {
        byte_order: String,
        layout: String,
        kinds: Vec<KindEntry>,
        limits: Limits,
        cases: Vec<FrameCase>,
        invalid: Vec<InvalidCase>,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    struct KindEntry {
        name: String,
        code: u8,
        app_channel_only: bool,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    struct Limits {
        small_frame_max: usize,
        doc_frame_kinds: Vec<String>,
        doc_frame_max: String,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    struct FrameCase {
        name: String,
        kind: String,
        doc_id: String,
        /// JSON 칸의 글자 그대로(키 순서까지 같은 바이트).
        json: Option<String>,
        bin: String,
        sv: String,
        hex: String,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    struct InvalidCase {
        name: String,
        hex: String,
        error: String,
    }

    fn case(name: &str, kind: FrameKind, doc_id: &str, json: Option<&str>, bin: &str, sv: &str) -> FrameCase {
        let frame = Frame {
            kind,
            doc_id: doc_id.into(),
            json: json.map(|j| j.as_bytes().to_vec()).unwrap_or_default(),
            bin: hex::decode(bin).expect("bin hex"),
            sv: hex::decode(sv).expect("sv hex"),
        };
        FrameCase {
            name: name.into(),
            kind: kind.as_str().into(),
            doc_id: doc_id.into(),
            json: json.map(str::to_string),
            bin: bin.into(),
            sv: sv.into(),
            hex: hex::encode(frame.encode().expect("encode")),
        }
    }

    fn error_name(e: &FrameError) -> &'static str {
        match e {
            FrameError::Empty => "Empty",
            FrameError::UnknownKind(_) => "UnknownKind",
            FrameError::Truncated => "Truncated",
            FrameError::TrailingBytes => "TrailingBytes",
            FrameError::InvalidDocId => "InvalidDocId",
            FrameError::TooLarge { .. } => "TooLarge",
            FrameError::InvalidJson(_) => "InvalidJson",
        }
    }

    fn contract() -> Contract {
        use FrameKind::*;
        // Why: 빈 Y 문서의 v1 update는 `00 00`, 빈 state vector는 `00`이다. 작은 실제 값으로 칸 경계를 보인다.
        let cases = vec![
            case("join", Join, "ENR-001", None, "", "00"),
            case("join background", Join, "ENR-001", Some(r#"{"background":true}"#), "", "010705"),
            case("joined", Joined, "ENR-001", Some(r#"{"gen":"7c9e6679-7425-40de-944b-e07fc1f90ae7","editable":true,"path":"정책/수강권.md","title":"수강권"}"#), "0000", "010705"),
            case("update from client", Update, "ENR-001", Some(r#"{"seq":12}"#), "0000", ""),
            case("update from server", Update, "ENR-001", None, "0000", ""),
            case("ack", Ack, "ENR-001", Some(r#"{"seq":12}"#), "", ""),
            case("saved", Saved, "ENR-001", None, "", "010705"),
            case("leave", Leave, "ENR-001", None, "", ""),
            case("presence", Presence, "ENR-001", Some(r#"{"users":[{"id":"u_1","name":"김기획"}]}"#), "", ""),
            case("access", Access, "ENR-001", Some(r#"{"editable":false}"#), "", ""),
            case("gone", Gone, "ENR-001", Some(r#"{"reason":"hidden"}"#), "", ""),
            case("tree", Tree, "", Some(r#"{"head":"0123abcd"}"#), "", ""),
            case("error with seq", Error, "ENR-001", Some(r#"{"code":"TOO_LARGE","message":"문서가 너무 큽니다","seq":13}"#), "", ""),
            case("error without doc", Error, "", Some(r#"{"code":"RATE_LIMITED","message":"잠시 뒤 다시 시도하십시오"}"#), "", ""),
            case("ping", Ping, "", None, "", ""),
            case("pong", Pong, "", None, "", ""),
            case("ready", Ready, "ENR-001", Some(r#"{"editable":true}"#), "0000", ""),
            case("reset", Reset, "ENR-001", Some(r#"{"session":"s2","editable":false}"#), "0000", ""),
            case("rejected", Rejected, "ENR-001", Some(r#"{"seq":13}"#), "", ""),
        ];
        let invalid = vec![
            InvalidCase { name: "empty".into(), hex: String::new(), error: "Empty".into() },
            InvalidCase { name: "unknown kind".into(), hex: "1100000000000000000000000000".into(), error: "UnknownKind".into() },
            InvalidCase { name: "truncated length".into(), hex: "0c00000000".into(), error: "Truncated".into() },
            InvalidCase { name: "truncated docId".into(), hex: "0103454e52".into(), error: "Truncated".into() },
            InvalidCase { name: "length past end".into(), hex: "0c0000000005007b7d".into(), error: "Truncated".into() },
            InvalidCase { name: "trailing bytes".into(), hex: "0c0000000000000000000000000000ff".into(), error: "TrailingBytes".into() },
            InvalidCase { name: "invalid docId".into(), hex: "0103612f62000000000000000000000000".into(), error: "InvalidDocId".into() },
        ];
        Contract {
            byte_order: "big-endian".into(),
            layout: "[kind u8][docId len u8][docId utf8][u32 json_len][json utf8][u32 bin_len][bin = yrs v1 update][u32 sv_len][sv = yrs v1 state vector]".into(),
            kinds: FrameKind::ALL
                .into_iter()
                .map(|k| KindEntry { name: k.as_str().into(), code: k as u8, app_channel_only: k.app_channel_only() })
                .collect(),
            limits: Limits {
                small_frame_max: SMALL_FRAME_MAX,
                doc_frame_kinds: ["joined", "update", "ready", "reset"].map(String::from).to_vec(),
                doc_frame_max: "DOC_MAX_BYTES * 2 + smallFrameMax".into(),
            },
            cases,
            invalid,
        }
    }

    fn contract_json() -> String {
        let mut text = serde_json::to_string_pretty(&contract()).expect("json");
        text.push('\n');
        text
    }

    /// `cargo test --manifest-path src-tauri/core/Cargo.toml --lib collab::frame::tests::write_frame_cases -- --ignored`
    #[test]
    #[ignore = "사례 파일을 다시 만들 때만 실행"]
    fn write_frame_cases() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FRAMES_PATH);
        std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
        std::fs::write(path, contract_json()).expect("write frames.json");
    }

    #[test]
    fn ct01_frames_file_is_current() {
        assert!(FRAMES.replace("\r\n", "\n") == contract_json(), "contract/ws/frames.json이 오래되었습니다. write_frame_cases를 실행하십시오");
    }

    #[test]
    fn ct01_frame_cases_encode_and_decode() {
        let file: Contract = serde_json::from_str(FRAMES).expect("frames.json");
        for case in &file.cases {
            let bytes = hex::decode(&case.hex).expect("hex");
            let frame = Frame::decode(&bytes).unwrap_or_else(|e| panic!("[{}] {e}", case.name));
            assert_eq!(frame.kind.as_str(), case.kind, "{}", case.name);
            assert_eq!(frame.doc_id, case.doc_id, "{}", case.name);
            assert_eq!(frame.json, case.json.as_deref().unwrap_or("").as_bytes(), "{}", case.name);
            assert_eq!(hex::encode(&frame.bin), case.bin, "{}", case.name);
            assert_eq!(hex::encode(&frame.sv), case.sv, "{}", case.name);
            assert_eq!(hex::encode(frame.encode().unwrap()), case.hex, "{}", case.name);
            assert!(Frame::decode_limited(&bytes, DOC_MAX).is_ok(), "{}", case.name);
        }
        for case in &file.invalid {
            let err = Frame::decode(&hex::decode(&case.hex).expect("hex")).expect_err(&case.name);
            assert_eq!(error_name(&err), case.error, "{}", case.name);
        }
    }

    #[test]
    fn ct01_length_fields_are_big_endian() {
        let bytes = Frame::new(FrameKind::Update, "a").with_bin(vec![9; 0x0102]).encode().unwrap();
        assert_eq!(&bytes[..3], &[3, 1, b'a']);
        assert_eq!(&bytes[3..7], &[0, 0, 0, 0]);
        assert_eq!(&bytes[7..11], &[0, 0, 0x01, 0x02]);
        assert_eq!(bytes.len(), 3 + 4 + 4 + 0x0102 + 4);
    }

    #[test]
    fn ct01_size_limits_depend_on_kind() {
        let doc_limit = DOC_MAX * 2 + SMALL_FRAME_MAX;
        for kind in FrameKind::ALL {
            let expected = if matches!(kind, FrameKind::Joined | FrameKind::Update | FrameKind::Ready | FrameKind::Reset) { doc_limit } else { SMALL_FRAME_MAX };
            assert_eq!(max_frame_bytes(kind, DOC_MAX), expected, "{}", kind.as_str());
        }
        let at_limit = Frame::new(FrameKind::Ack, "a").with_bin(vec![0; SMALL_FRAME_MAX - 15]).encode().unwrap();
        assert_eq!(at_limit.len(), SMALL_FRAME_MAX);
        assert!(Frame::decode_limited(&at_limit, DOC_MAX).is_ok());
        let over = Frame::new(FrameKind::Ack, "a").with_bin(vec![0; SMALL_FRAME_MAX - 14]).encode().unwrap();
        let err = Frame::decode_limited(&over, DOC_MAX).unwrap_err();
        assert_eq!(err, FrameError::TooLarge { len: SMALL_FRAME_MAX + 1, max: SMALL_FRAME_MAX });
        assert_eq!(err.code(), codes::TOO_LARGE);
        let big = Frame::new(FrameKind::Update, "a").with_bin(vec![0; 3 * 1024 * 1024]).encode().unwrap();
        assert!(Frame::decode_limited(&big, DOC_MAX).is_ok());
    }

    #[test]
    fn ct01_every_truncation_is_rejected() {
        let bytes = Frame::new(FrameKind::Joined, "ENR-001").with_json(&serde_json::json!({ "gen": 1 })).with_bin(vec![0, 0]).with_sv(vec![0]).encode().unwrap();
        for len in 0..bytes.len() {
            let err = Frame::decode(&bytes[..len]).unwrap_err();
            assert!(matches!(err, FrameError::Empty | FrameError::Truncated), "{len}: {err:?}");
        }
        assert!(Frame::decode(&bytes).is_ok());
    }

    #[test]
    fn ct01_invalid_doc_id_is_not_encoded() {
        assert_eq!(Frame::new(FrameKind::Join, "a/b").encode().unwrap_err(), FrameError::InvalidDocId);
        assert_eq!(Frame::new(FrameKind::Join, "x".repeat(65)).encode().unwrap_err(), FrameError::InvalidDocId);
    }

    #[test]
    fn ct01_json_field_round_trips() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Seq {
            seq: u64,
        }
        let frame = Frame::decode(&Frame::new(FrameKind::Ack, "a").with_json(&Seq { seq: 7 }).encode().unwrap()).unwrap();
        assert_eq!(frame.json::<Seq>().unwrap(), Some(Seq { seq: 7 }));
        assert_eq!(Frame::new(FrameKind::Ping, "").json::<Seq>().unwrap(), None);
        assert!(matches!(Frame::new(FrameKind::Ack, "a").with_bin(vec![]).json::<Seq>(), Ok(None)));
        let bad = Frame { json: b"{".to_vec(), ..Frame::new(FrameKind::Ack, "a") };
        assert!(matches!(bad.json::<Seq>(), Err(FrameError::InvalidJson(_))));
    }
}
