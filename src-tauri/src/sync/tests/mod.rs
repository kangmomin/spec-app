//! sync 관리자 테스트. 가짜 서버(HTTP + WebSocket)는 axum으로 띄우고, 프레임은 공용 codec을 쓴다.
//! 가짜 서버는 문서 Y 상태·manifest·트리 조작·기록을 아주 단순하게 흉내 내고, 받은 프레임과 요청을 모두 기록한다.

mod live;
mod reconcile;
mod review;
mod roundtrip;
mod routing;
mod store;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use serde_json::{Value, json};
use spec_core::access::Role;
use spec_core::author::{Author, AuthorSources};
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::{self, ydoc};
use spec_core::docs::{DocMeta, DocStatus, EditableMeta, frontmatter};
use spec_core::project::{ProjectCtx, create_project};
use spec_core::vcs::record::record_changes;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{ReadTxn, StateVector, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim};

use super::store::{LocalDoc, SyncStore};
use super::{ChannelSink, CollabOpened, NoticeKind, NoticeReason, SyncEvent, SyncManager, SyncNotice, SyncOptions, SyncState};
use crate::account::{AccountOptions, AccountState, MemoryStore, Opener, StoredToken, TokenStore};
use crate::mcp::tests::isolate_git;
use crate::server::{LinkState, ServerClient, ServerLink, ServerOptions, write_link};

const APP_TOKEN_OK: &str = include_str!("../../../../contract/http/app_token_ok.json");

pub(super) const PROJECT_ID: &str = "Ab3dEf6hIj9kLm2nOp5qRs";
const NOT_FOUND_BODY: &str = r#"{"code":"NOT_FOUND","message":"찾을 수 없습니다"}"#;
// Why: 구현이 멈추면 테스트가 끝나지 않는 대신 실패하게 한다.
const WAIT: Duration = Duration::from_secs(15);
/// 서버 쪽 원래 상태를 만든 client id. 앱·다른 사람 편집과 겹치지 않는 값.
const SERVER_CLIENT: u64 = 1;
/// 다른 사람(다른 PC)의 편집 client id.
pub(super) const OTHER_CLIENT: u64 = 900;
/// 편집기(WebView)가 만든 편집의 client id.
pub(super) const EDITOR_CLIENT: u64 = 41;

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) async fn within<T>(fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, fut).await.expect("15초 안에 끝나야 한다")
}

/// 조건이 참이 될 때까지 기다린다. 끝까지 거짓이면 `what`으로 실패한다.
pub(super) async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        if cond() {
            return;
        }
        assert!(Instant::now() < deadline, "시간 안에 이루어지지 않음: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn issued_token() -> String {
    let body: Value = serde_json::from_str(APP_TOKEN_OK).unwrap();
    body["token"].as_str().unwrap().to_string()
}

pub(super) fn head_str(n: u64) -> String {
    format!("{n:040x}")
}

// ---------- Y 도우미 ----------

pub(super) fn sv_of(state: &[u8]) -> Vec<u8> {
    let doc = ydoc::doc_from_update(state).unwrap();
    doc.transact().state_vector().encode_v1()
}

pub(super) fn diff_of(state: &[u8], sv: &[u8]) -> Vec<u8> {
    let doc = ydoc::doc_from_update(state).unwrap();
    let sv = if sv.is_empty() { StateVector::default() } else { StateVector::decode_v1(sv).unwrap() };
    doc.transact().encode_diff_v1(&sv)
}

pub(super) fn merged(state: &[u8], update: &[u8]) -> Vec<u8> {
    let doc = ydoc::doc_from_update(state).unwrap();
    ydoc::apply_update(&doc, update).unwrap();
    ydoc::encode_state(&doc)
}

/// 본문 끝에 문단 1개를 더한다. 돌려주는 값 = (편집 뒤 전체 상태, 편집 update).
pub(super) fn edit(state: &[u8], client_id: u64, text: &str) -> (Vec<u8>, Vec<u8>) {
    let doc = ydoc::new_doc(Some(client_id));
    ydoc::apply_update(&doc, state).unwrap();
    let before = doc.transact().state_vector();
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        let paragraph = body.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        paragraph.push_back(&mut txn, XmlTextPrelim::new(text));
    }
    let update = doc.transact().encode_diff_v1(&before);
    (ydoc::encode_state(&doc), update)
}

pub(super) fn markdown_of(state: &[u8]) -> String {
    collab::update_to_markdown(state).unwrap()
}

// ---------- 문서 파일 ----------

pub(super) fn doc_bytes(id: &str, title: &str, body: &str) -> Vec<u8> {
    let meta = DocMeta {
        id: id.into(),
        title: title.into(),
        status: DocStatus::Draft,
        version: String::new(),
        features: Vec::new(),
        related: Vec::new(),
        qa: Vec::new(),
    };
    frontmatter::render(false, &frontmatter::new_mapping(&meta), &frontmatter::to_file_body(body)).unwrap()
}

pub(super) fn retitled(bytes: &[u8], title: &str) -> Vec<u8> {
    let parsed = frontmatter::parse(bytes).unwrap();
    let mut mapping = parsed.mapping.clone();
    frontmatter::set_title(&mut mapping, title);
    parsed.with_mapping(&mapping, parsed.body).unwrap()
}

pub(super) fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// 백업 폴더 아래 모든 파일: (파일 이름, 내용).
pub(super) fn backup_files(store: &SyncStore) -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                out.push((name, text_of(&fs::read(&path).unwrap())));
            }
        }
    }
    let mut out = Vec::new();
    walk(&store.backup_root(), &mut out);
    out.sort();
    out
}

// ---------- 가짜 서버 ----------

#[derive(Clone)]
pub(super) struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub json: bool,
}

impl Reply {
    pub(super) fn json(status: u16, body: &str) -> Self {
        Self { status, body: body.as_bytes().to_vec(), json: true }
    }

    pub(super) fn text(status: u16, body: &str) -> Self {
        Self { status, body: body.as_bytes().to_vec(), json: false }
    }

    pub(super) fn not_found() -> Self {
        Self::json(404, NOT_FOUND_BODY)
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let mut builder = Response::builder().status(StatusCode::from_u16(self.status).unwrap());
        if self.json {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        builder.body(axum::body::Body::from(self.body)).unwrap()
    }
}

pub(super) struct ServerDoc {
    pub generation: String,
    pub state: Vec<u8>,
    pub saved_sv: Vec<u8>,
    pub editable: bool,
}

struct Conn {
    id: usize,
    tx: mpsc::UnboundedSender<Message>,
    joined: HashSet<String>,
    joins: VecDeque<Instant>,
    messages: VecDeque<Instant>,
}

/// 가짜 서버 상태. 테스트가 직접 고친다.
pub(super) struct Live {
    /// 저장소 기준 경로 → HEAD 바이트.
    pub files: BTreeMap<String, Vec<u8>>,
    pub head: u64,
    /// 이 사용자가 볼 수 없는 저장소 경로.
    pub hidden: HashSet<String>,
    pub docs: HashMap<String, ServerDoc>,
    /// update를 받으면 바로 `saved`를 보낸다.
    pub auto_save: bool,
    /// 모든 update를 이 code의 `error{seq}`로 거부한다.
    pub reject: Option<&'static str>,
    pub access: Reply,
    /// Some이면 `/live`가 업그레이드하지 않고 이 응답을 준다.
    pub live: Option<Reply>,
    pub status: Reply,
    pub records: Reply,
    /// 연결당 초당 join·메시지 상한(넘으면 4429로 닫음).
    pub join_limit: usize,
    pub message_limit: usize,
    pub received: Vec<Frame>,
    pub live_requests: usize,
    pub rate_closed: usize,
    pub access_requests: usize,
    pub batch_paths: Vec<String>,
    pub tree_ops: Vec<Value>,
    pub record_bodies: Vec<Value>,
    /// 기록 요청이 왔을 때 모든 문서가 저장된 상태였는지.
    pub records_all_saved: Vec<bool>,
    /// 프레임을 기록만 하고 답하지 않는다(pong 없음).
    pub silent: bool,
    /// `files/batch` 한 번에 이보다 많은 경로를 물으면 413.
    pub batch_limit: Option<usize>,
    pub batch_requests: usize,
    /// join에 바로 답하지 않고 모아 둔다(`release_joins`).
    pub defer_joins: bool,
    deferred: Vec<(usize, Frame)>,
    pub manifest_requests: usize,
    /// 트리 조작에 답한 직후 다른 사람의 commit을 하나 더 만든다.
    pub commit_after_op: bool,
    conns: Vec<Conn>,
    next_conn: usize,
    next_gen: u64,
    next_number: u32,
}

impl Live {
    fn new() -> Self {
        Self {
            files: BTreeMap::new(),
            head: 1,
            hidden: HashSet::new(),
            docs: HashMap::new(),
            auto_save: true,
            reject: None,
            access: Reply::json(200, r#"{"role":"editor","grants":[]}"#),
            live: None,
            status: Reply::json(200, r#"{"hasChanges":false,"changedDocs":[]}"#),
            records: Reply::json(201, r#"{"commitId":"1111111111111111111111111111111111111111","fileCount":1}"#),
            join_limit: 5,
            message_limit: 50,
            received: Vec::new(),
            live_requests: 0,
            rate_closed: 0,
            access_requests: 0,
            batch_paths: Vec::new(),
            tree_ops: Vec::new(),
            record_bodies: Vec::new(),
            records_all_saved: Vec::new(),
            silent: false,
            batch_limit: None,
            batch_requests: 0,
            defer_joins: false,
            deferred: Vec::new(),
            manifest_requests: 0,
            commit_after_op: false,
            conns: Vec::new(),
            next_conn: 0,
            next_gen: 0,
            next_number: 100,
        }
    }

    fn new_gen(&mut self) -> String {
        self.next_gen += 1;
        format!("8f14e45f-ceea-467f-a0e6-{:012x}", self.next_gen)
    }

    fn doc_ids(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter(|(path, _)| path.starts_with("docs/") && path.ends_with(".md"))
            .filter_map(|(path, bytes)| frontmatter::parse(bytes).ok().map(|p| (p.meta.id.clone(), path.clone())))
            .collect()
    }

    pub(super) fn path_of(&self, doc_id: &str) -> Option<String> {
        self.doc_ids().into_iter().find(|(id, _)| id == doc_id).map(|(_, path)| path)
    }

    /// HEAD 바이트에서 서버 Y 상태를 새로 만든다(새 generation).
    pub(super) fn regen(&mut self, doc_id: &str) {
        let path = self.path_of(doc_id).expect("서버에 있는 문서");
        let bytes = self.files[&path].clone();
        let parsed = frontmatter::parse(&bytes).unwrap();
        let state = collab::initial_state(parsed.body, Some(&EditableMeta::from(&parsed.meta)), Some(SERVER_CLIENT)).unwrap();
        let generation = self.new_gen();
        let saved_sv = sv_of(&state);
        self.docs.insert(doc_id.to_string(), ServerDoc { generation, state, saved_sv, editable: true });
    }

    fn ensure_docs(&mut self) {
        for (id, _) in self.doc_ids() {
            if !self.docs.contains_key(&id) {
                self.regen(&id);
            }
        }
    }

    pub(super) fn doc(&self, doc_id: &str) -> &ServerDoc {
        self.docs.get(doc_id).expect("서버 문서 상태")
    }

    pub(super) fn doc_markdown(&self, doc_id: &str) -> String {
        markdown_of(&self.doc(doc_id).state)
    }

    pub(super) fn head_string(&self) -> String {
        head_str(self.head)
    }

    fn manifest(&self) -> Value {
        let entries: Vec<Value> = self
            .files
            .iter()
            .filter(|(path, _)| !self.hidden.contains(*path))
            .map(|(path, bytes)| {
                let oid = git2::Oid::hash_object(git2::ObjectType::Blob, bytes).unwrap().to_string();
                let doc = (path.starts_with("docs/") && path.ends_with(".md")).then(|| frontmatter::parse(bytes).ok()).flatten();
                match doc {
                    Some(p) => json!({
                        "path": path, "kind": "doc", "docId": p.meta.id, "oid": oid,
                        "size": bytes.len(), "syncable": collab::is_supported(p.body),
                    }),
                    None => json!({ "path": path, "kind": "file", "oid": oid, "size": bytes.len() }),
                }
            })
            .collect();
        let config: Value = self.files.get(".spec/config.json").and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
        json!({ "head": self.head_string(), "config": config, "entries": entries })
    }

    fn send_to(&self, conn_id: usize, frame: &Frame) {
        if let Some(conn) = self.conns.iter().find(|c| c.id == conn_id) {
            let _ = conn.tx.send(Message::Binary(frame.encode().unwrap().into()));
        }
    }

    /// 그 문서를 연(join한) 연결 모두에 보낸다. `except`는 보낸 사람.
    fn send_joined(&self, doc_id: &str, frame: &Frame, except: Option<usize>) {
        for conn in self.conns.iter().filter(|c| c.joined.contains(doc_id) && Some(c.id) != except) {
            let _ = conn.tx.send(Message::Binary(frame.encode().unwrap().into()));
        }
    }

    pub(super) fn send_all(&self, frame: &Frame) {
        for conn in &self.conns {
            let _ = conn.tx.send(Message::Binary(frame.encode().unwrap().into()));
        }
    }

    pub(super) fn close_all(&mut self, code: u16) {
        for conn in self.conns.drain(..) {
            let _ = conn.tx.send(Message::Close(Some(CloseFrame { code, reason: "".into() })));
        }
    }

    /// 다른 사람의 편집을 서버 상태에 넣고(저장까지) 그 문서를 연 연결에 보낸다.
    pub(super) fn remote_edit(&mut self, doc_id: &str, text: &str) {
        let doc = self.docs.get_mut(doc_id).expect("서버 문서 상태");
        let (state, update) = edit(&doc.state, OTHER_CLIENT, text);
        doc.state = state;
        doc.saved_sv = sv_of(&doc.state);
        self.send_joined(doc_id, &Frame::new(FrameKind::Update, doc_id).with_bin(update), None);
    }

    /// 지금 메모리 상태를 저장한 것으로 하고 `saved{sv}`를 보낸다.
    pub(super) fn save_now(&mut self, doc_id: &str) {
        let doc = self.docs.get_mut(doc_id).expect("서버 문서 상태");
        doc.saved_sv = sv_of(&doc.state);
        let frame = Frame::new(FrameKind::Saved, doc_id).with_sv(doc.saved_sv.clone());
        self.send_joined(doc_id, &frame, None);
    }

    /// 트리 변경을 commit한 것으로 하고 `tree{head}`를 보낸다.
    pub(super) fn commit_tree(&mut self) {
        self.head += 1;
        self.ensure_docs();
        let frame = Frame::new(FrameKind::Tree, "").with_json(&json!({ "head": self.head_string() }));
        self.send_all(&frame);
    }

    pub(super) fn move_file(&mut self, from: &str, to: &str) {
        let bytes = self.files.remove(from).expect("옮길 파일");
        self.files.insert(to.to_string(), bytes);
    }

    pub(super) fn received_of(&self, kind: FrameKind, doc_id: &str) -> Vec<Frame> {
        self.received.iter().filter(|f| f.kind == kind && f.doc_id == doc_id).cloned().collect()
    }

    /// 한 연결의 초당 상한을 넘으면 true(그 연결을 4429로 닫는다).
    fn over_limit(&mut self, conn_id: usize, is_join: bool) -> bool {
        let (join_limit, message_limit) = (self.join_limit, self.message_limit);
        let Some(conn) = self.conns.iter_mut().find(|c| c.id == conn_id) else { return false };
        let now = Instant::now();
        let window = Duration::from_secs(1);
        let over = |q: &mut VecDeque<Instant>, limit: usize| {
            q.push_back(now);
            while q.front().is_some_and(|t| now.duration_since(*t) > window) {
                q.pop_front();
            }
            q.len() > limit
        };
        let over_messages = over(&mut conn.messages, message_limit);
        let over_joins = is_join && over(&mut conn.joins, join_limit);
        if over_messages || over_joins {
            let _ = conn.tx.send(Message::Close(Some(CloseFrame { code: 4429, reason: "".into() })));
            self.conns.retain(|c| c.id != conn_id);
            self.rate_closed += 1;
            return true;
        }
        false
    }

    /// 모아 둔 join에 답한다.
    pub(super) fn release_joins(&mut self) {
        self.defer_joins = false;
        for (conn_id, frame) in std::mem::take(&mut self.deferred) {
            self.on_frame(conn_id, frame);
        }
    }

    fn on_frame(&mut self, conn_id: usize, frame: Frame) {
        self.received.push(frame.clone());
        if self.silent || self.over_limit(conn_id, frame.kind == FrameKind::Join) {
            return;
        }
        let doc_id = frame.doc_id.clone();
        match frame.kind {
            FrameKind::Join if self.defer_joins => self.deferred.push((conn_id, frame)),
            FrameKind::Join => {
                let visible = self.path_of(&doc_id).filter(|p| !self.hidden.contains(p));
                let Some(path) = visible else {
                    self.send_to(conn_id, &Frame::new(FrameKind::Gone, &doc_id).with_json(&json!({ "reason": "hidden" })));
                    return;
                };
                self.ensure_docs();
                let title = frontmatter::parse(&self.files[&path]).map(|p| p.meta.title).unwrap_or_default();
                let doc = self.doc(&doc_id);
                let joined = Frame::new(FrameKind::Joined, &doc_id)
                    .with_json(&json!({ "gen": doc.generation, "editable": doc.editable, "path": path, "title": title }))
                    .with_bin(diff_of(&doc.state, &frame.sv))
                    .with_sv(sv_of(&doc.state));
                let saved = Frame::new(FrameKind::Saved, &doc_id).with_sv(doc.saved_sv.clone());
                self.send_to(conn_id, &joined);
                self.send_to(conn_id, &saved);
                if let Some(conn) = self.conns.iter_mut().find(|c| c.id == conn_id) {
                    conn.joined.insert(doc_id);
                }
            }
            FrameKind::Update => {
                let seq = frame.json::<Value>().ok().flatten().and_then(|v| v.get("seq").cloned()).unwrap_or(Value::Null);
                let editable = self.docs.get(&doc_id).is_some_and(|d| d.editable);
                let refused = self.reject.or((!editable).then_some("FORBIDDEN"));
                if let Some(code) = refused {
                    let error = json!({ "code": code, "message": "거부", "seq": seq });
                    self.send_to(conn_id, &Frame::new(FrameKind::Error, &doc_id).with_json(&error));
                    return;
                }
                let auto_save = self.auto_save;
                let Some(doc) = self.docs.get_mut(&doc_id) else { return };
                doc.state = merged(&doc.state, &frame.bin);
                if auto_save {
                    doc.saved_sv = sv_of(&doc.state);
                }
                let saved_sv = doc.saved_sv.clone();
                self.send_to(conn_id, &Frame::new(FrameKind::Ack, &doc_id).with_json(&json!({ "seq": seq })));
                if auto_save {
                    self.send_to(conn_id, &Frame::new(FrameKind::Saved, &doc_id).with_sv(saved_sv));
                }
                self.send_joined(&doc_id, &Frame::new(FrameKind::Update, &doc_id).with_bin(frame.bin), Some(conn_id));
            }
            FrameKind::Leave => {
                if let Some(conn) = self.conns.iter_mut().find(|c| c.id == conn_id) {
                    conn.joined.remove(&doc_id);
                }
            }
            FrameKind::Ping => self.send_to(conn_id, &Frame::new(FrameKind::Pong, "")),
            _ => {}
        }
    }

    /// 트리 조작 요청 1개를 서버 파일에 적용한다. 요청 형식은 `{"op": 이름, ...}`과 `{이름: {...}}`을 모두 받는다.
    fn on_tree_op(&mut self, body: &Value) -> Reply {
        self.tree_ops.push(body.clone());
        let (op, args) = match body.get("op").and_then(Value::as_str) {
            Some(op) => (op.to_string(), body.clone()),
            None => match body.as_object().and_then(|o| o.iter().next()) {
                Some((k, v)) => (k.clone(), v.clone()),
                None => return Reply::json(400, r#"{"code":"INVALID_INPUT","message":"형식"}"#),
            },
        };
        let arg = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        // Why: 앱이 문서 폴더 기준 경로를 보내든 저장소 기준 경로를 보내든 같은 파일을 가리키게 한다.
        let repo = |p: String| {
            let p = p.strip_prefix("docs/").map(str::to_string).unwrap_or(p);
            if p.is_empty() || p == "docs" { "docs".to_string() } else { format!("docs/{p}") }
        };
        let rel = |p: &str| p.strip_prefix("docs/").unwrap_or("").to_string();
        let (path, id) = match op.as_str() {
            "createFolder" => {
                let dir = format!("{}/{}", repo(arg("parentPath")), arg("name"));
                self.files.insert(format!("{dir}/.gitkeep"), Vec::new());
                (rel(&dir), None)
            }
            "createDoc" => {
                self.next_number += 1;
                let id = format!("SP-{}", self.next_number);
                let path = format!("{}/{}.md", repo(arg("folderPath")), arg("title"));
                self.files.insert(path.clone(), doc_bytes(&id, &arg("title"), ""));
                (rel(&path), Some(id))
            }
            "rename" => {
                let from = repo(arg("path"));
                let to = format!("{}/{}.md", from.rsplit_once('/').unwrap().0, arg("newName"));
                let bytes = retitled(&self.files[&from], &arg("newName"));
                self.files.remove(&from);
                self.files.insert(to.clone(), bytes);
                (rel(&to), None)
            }
            "move" => {
                let from = repo(arg("path"));
                let name = from.rsplit_once('/').unwrap().1.to_string();
                let to = format!("{}/{name}", repo(arg("targetFolderPath")));
                self.move_file(&from, &to);
                (rel(&to), None)
            }
            "delete" => {
                let target = repo(arg("path"));
                self.files.retain(|p, _| p != &target && !p.starts_with(&format!("{target}/")));
                (rel(&target), None)
            }
            _ => return Reply::json(400, r#"{"code":"INVALID_INPUT","message":"모르는 조작"}"#),
        };
        self.commit_tree();
        let mut out = json!({ "head": self.head_string(), "path": path });
        if let Some(id) = id {
            out["id"] = json!(id);
        }
        if self.commit_after_op {
            self.commit_tree();
        }
        Reply::json(200, &out.to_string())
    }

    fn on_batch(&mut self, body: &Value) -> Reply {
        let paths: Vec<String> =
            body["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
        self.batch_requests += 1;
        if self.batch_limit.is_some_and(|limit| paths.len() > limit) {
            return Reply::json(413, r#"{"code":"TOO_LARGE","message":"너무 큽니다"}"#);
        }
        self.batch_paths.extend(paths.iter().cloned());
        let files: Vec<Value> = paths
            .iter()
            .filter(|p| !self.hidden.contains(*p))
            .filter_map(|p| self.files.get(p).map(|b| (p, b)))
            .map(|(p, b)| json!({ "path": p, "contentBase64": base64::engine::general_purpose::STANDARD.encode(b) }))
            .collect();
        Reply::json(200, &json!({ "files": files }).to_string())
    }
}

pub(super) struct FakeServer {
    pub url: String,
    pub live: Arc<Mutex<Live>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn bearer_ok(headers: &HeaderMap) -> bool {
    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    auth.and_then(|a| a.strip_prefix("Bearer ")) == Some(issued_token().as_str())
}

async fn live_route(State(live): State<Arc<Mutex<Live>>>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    {
        let mut l = lock(&live);
        l.live_requests += 1;
        if let Some(reply) = l.live.clone() {
            return reply.into_response();
        }
    }
    if !bearer_ok(&headers) {
        return Reply::json(401, r#"{"code":"UNAUTHENTICATED","message":"로그인"}"#).into_response();
    }
    ws.on_upgrade(move |socket| run_conn(live, socket))
}

async fn run_conn(live: Arc<Mutex<Live>>, mut socket: WebSocket) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let id = {
        let mut l = lock(&live);
        l.next_conn += 1;
        let id = l.next_conn;
        l.conns.push(Conn { id, tx, joined: HashSet::new(), joins: VecDeque::new(), messages: VecDeque::new() });
        id
    };
    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    if let Ok(frame) = Frame::decode(&bytes) {
                        lock(&live).on_frame(id, frame);
                    }
                }
                Some(Ok(_)) => {}
                _ => break,
            },
            outgoing = rx.recv() => match outgoing {
                Some(Message::Close(frame)) => {
                    let _ = socket.send(Message::Close(frame)).await;
                    break;
                }
                Some(message) => {
                    if socket.send(message).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    lock(&live).conns.retain(|c| c.id != id);
}

async fn http_route(State(live): State<Arc<Mutex<Live>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.map(|b| b.to_vec()).unwrap_or_default();
    if !bearer_ok(&parts.headers) {
        return Reply::json(401, r#"{"code":"UNAUTHENTICATED","message":"로그인"}"#).into_response();
    }
    let json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let prefix = format!("/api/projects/{PROJECT_ID}/");
    let Some(rest) = parts.uri.path().strip_prefix(&prefix) else { return Reply::not_found().into_response() };
    let mut l = lock(&live);
    let reply = match (parts.method.as_str(), rest) {
        ("GET", "access") => {
            l.access_requests += 1;
            l.access.clone()
        }
        ("GET", "manifest") => {
            l.manifest_requests += 1;
            l.ensure_docs();
            Reply::json(200, &l.manifest().to_string())
        }
        ("POST", "files/batch") => l.on_batch(&json),
        ("POST", "tree/ops") => l.on_tree_op(&json),
        ("GET", "status") => l.status.clone(),
        ("POST", "records") => {
            l.record_bodies.push(json);
            let all_saved = l.docs.values().all(|d| d.saved_sv == sv_of(&d.state));
            l.records_all_saved.push(all_saved);
            l.records.clone()
        }
        _ => Reply::not_found(),
    };
    reply.into_response()
}

impl FakeServer {
    async fn start(files: BTreeMap<String, Vec<u8>>) -> Self {
        let mut state = Live::new();
        state.files = files;
        state.ensure_docs();
        let live = Arc::new(Mutex::new(state));
        let router = Router::new()
            .route(&format!("/api/projects/{PROJECT_ID}/live"), get(live_route))
            .fallback(http_route)
            .with_state(live.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self { url, live, task }
    }

    pub(super) fn with<T>(&self, f: impl FnOnce(&mut Live) -> T) -> T {
        f(&mut lock(&self.live))
    }
}

// ---------- 편집기 channel ----------

/// 세션 channel로 온 프레임을 모은다.
#[derive(Clone, Default)]
pub(super) struct Captured(Arc<Mutex<Vec<Frame>>>);

impl Captured {
    pub(super) fn sink(&self) -> ChannelSink {
        let frames = self.0.clone();
        Arc::new(move |bytes: Vec<u8>| lock(&frames).push(Frame::decode(&bytes).expect("channel 프레임은 공용 codec 형식")))
    }

    pub(super) fn of(&self, kind: FrameKind) -> Vec<Frame> {
        lock(&self.0).iter().filter(|f| f.kind == kind).cloned().collect()
    }

    pub(super) fn has(&self, kind: FrameKind) -> bool {
        !self.of(kind).is_empty()
    }
}

// ---------- 테스트 환경 ----------

struct NoBrowser;

impl Opener for NoBrowser {
    fn open(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

pub(super) fn fast_options() -> SyncOptions {
    SyncOptions {
        reconnect_min: Duration::from_millis(100),
        reconnect_max: Duration::from_millis(400),
        ping_interval: Duration::from_secs(30),
        pending_display_after: Duration::from_millis(300),
        record_wait: Duration::from_millis(800),
        md_debounce: Duration::from_millis(50),
        joins_per_sec: 4,
        messages_per_sec: 40,
        log_sync_interval: Duration::from_millis(10),
        log_compact_bytes: 4 * 1024 * 1024,
    }
}

pub(super) struct Env {
    pub dir: tempfile::TempDir,
    pub fake: FakeServer,
    pub tokens: Arc<MemoryStore>,
    pub client: ServerClient,
    pub ctx: ProjectCtx,
    pub events: Arc<Mutex<Vec<SyncEvent>>>,
    pub account_notified: Arc<AtomicUsize>,
    pub options: SyncOptions,
}

/// 문서 폴더 기준 경로 → 파일 바이트.
pub(super) type Files<'a> = &'a [(&'a str, Vec<u8>)];

fn head_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let repo = git2::Repository::open(root).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let mut out = BTreeMap::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
        if entry.kind() == Some(git2::ObjectType::Blob) {
            let blob = repo.find_blob(entry.id()).unwrap();
            out.insert(format!("{dir}{}", entry.name().unwrap()), blob.content().to_vec());
        }
        git2::TreeWalkResult::Ok
    })
    .unwrap();
    out
}

impl Env {
    /// 로컬 프로젝트에 문서를 만들어 기록하고, 서버 HEAD를 그 기록과 같게 둔다. 링크 역할 = editor.
    pub(super) async fn new(docs: Files<'_>) -> Self {
        Self::with_role(docs, Some(Role::Editor)).await
    }

    pub(super) async fn with_role(docs: Files<'_>, role: Option<Role>) -> Self {
        Self::prepared(docs, role, |_| {}).await
    }

    /// `server_edit`로 서버 HEAD를 만든 뒤(로컬 기록과 다르게) 링크를 쓴다. 첫 sync 시험용.
    pub(super) async fn prepared(docs: Files<'_>, role: Option<Role>, server_edit: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) -> Self {
        isolate_git();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir(&root).unwrap();
        let config_dir = dir.path().join("app-config");
        let sources = AuthorSources { app_config_dir: config_dir.clone(), global_git_configs: Vec::new() };
        let author = Author { name: "테스트 작성자".into(), email: "tester@example.com".into() };
        let ctx = create_project(root.to_str().unwrap(), "수강 정책", "SP", Some(author.clone()), &sources).unwrap();
        for (path, bytes) in docs {
            let file = ctx.docs_dir().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        if !docs.is_empty() {
            record_changes(&ctx, "문서 추가", Some(&author)).unwrap();
        }
        let mut files = head_files(&root);
        server_edit(&mut files);
        let fake = FakeServer::start(files).await;
        let tokens = Arc::new(MemoryStore::default());
        tokens.save(&StoredToken { origin: fake.url.clone(), token: issued_token() }).unwrap();
        let options = AccountOptions {
            default_server_url: fake.url.clone(),
            login_timeout: Duration::from_secs(600),
            request_timeout: Duration::from_secs(5),
            logout_timeout: Duration::from_secs(3),
        };
        let account = AccountState::new(config_dir, tokens.clone(), Arc::new(NoBrowser), options);
        let account_notified = Arc::new(AtomicUsize::new(0));
        let counter = account_notified.clone();
        let server_options = ServerOptions {
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
            transfer_timeout: Duration::from_secs(30),
        };
        let client = ServerClient::new(
            account,
            server_options,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let link = ServerLink {
            server_url: fake.url.clone(),
            project_id: PROJECT_ID.to_string(),
            role,
            grants: Vec::new(),
            state: LinkState::Fresh,
        };
        write_link(&root, &link).unwrap();
        Self {
            dir,
            fake,
            tokens,
            client,
            ctx,
            events: Arc::new(Mutex::new(Vec::new())),
            account_notified,
            options: fast_options(),
        }
    }

    pub(super) fn root(&self) -> PathBuf {
        self.ctx.root().to_path_buf()
    }

    pub(super) fn doc_path(&self, rel: &str) -> PathBuf {
        self.ctx.docs_dir().join(rel)
    }

    pub(super) fn read(&self, rel: &str) -> Option<Vec<u8>> {
        fs::read(self.doc_path(rel)).ok()
    }

    pub(super) fn exists(&self, rel: &str) -> bool {
        self.doc_path(rel).exists()
    }

    pub(super) fn store(&self) -> SyncStore {
        SyncStore::new(&self.root(), PROJECT_ID)
    }

    pub(super) fn manager(&self) -> SyncManager {
        let events = self.events.clone();
        let sink = Arc::new(move |event: SyncEvent| lock(&events).push(event));
        SyncManager::new(self.ctx.clone(), self.client.clone(), self.options.clone(), sink)
    }

    /// 관리자를 시작하고 연결(`on`)될 때까지 기다린다.
    pub(super) async fn online(&self) -> SyncManager {
        let manager = self.manager();
        within(manager.start()).await.expect("sync 시작");
        eventually("sync 연결", || manager.status().state == SyncState::On).await;
        manager
    }

    pub(super) fn notices(&self) -> Vec<SyncNotice> {
        lock(&self.events)
            .iter()
            .filter_map(|e| match e {
                SyncEvent::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn has_notice(&self, kind: NoticeKind, reason: Option<NoticeReason>) -> bool {
        self.notices().iter().any(|n| n.kind == kind && n.reason == reason)
    }

    pub(super) fn token(&self) -> Option<String> {
        self.tokens.load().ok().flatten().map(|t| t.token)
    }

    pub(super) fn local_doc(&self, doc_id: &str) -> Option<LocalDoc> {
        self.store().load_doc(doc_id).ok().flatten()
    }
}

/// 문서를 열고 결과를 돌려준다(실패면 테스트 실패).
pub(super) async fn open(manager: &SyncManager, path: &str, channel: &Captured) -> CollabOpened {
    within(manager.open(path, None, channel.sink())).await.expect("collab_open")
}
