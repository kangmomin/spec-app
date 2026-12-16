//! 실시간 편집·트리 조작·기록 테스트 도우미: 실제 TCP 서버, WebSocket 클라이언트, Y 문서 편집.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use git2::{Oid, Repository};
use serde_json::{Value, json};
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::{to_markdown, ydoc};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Doc, ReadTxn, StateVector, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim};

use super::*;

// ===== 프로젝트 모양 =====

pub const OVERVIEW_ID: &str = "SP-1";
pub const REFUND_ID: &str = "PAY-1";
pub const GUIDE_ID: &str = "CLS-1";
pub const MEMO_ID: &str = "SEC-1";

pub const REFUND_LIVE: &str = "---\nid: PAY-1\ntitle: 환불\nstatus: draft\n---\n\n환불 규칙\n";
pub const GUIDE_LIVE: &str = "---\nid: CLS-1\ntitle: 안내\nstatus: draft\n---\n\n수업 안내\n";
pub const OVERVIEW_LIVE: &str = "---\nid: SP-1\ntitle: 개요\nstatus: draft\n---\n\n개요\n";
pub const MEMO_LIVE: &str = "---\nid: SEC-1\ntitle: 메모\nstatus: draft\n---\n\n비공개 메모\n";

pub fn live_config() -> Value {
    json!({
        "version": 1,
        "name": PROJECT_NAME,
        "prefix": "SP",
        "docsRoot": "docs",
        "folderPrefixes": { "결제": "PAY", "수업": "CLS", "비공개": "SEC" },
        "lastNumbers": { "SP": 1, "PAY": 1, "CLS": 1, "SEC": 1 }
    })
}

/// 편집기가 지원하는 문서 4개(front matter 완전)와 폴더 `결제`·`수업`·`비공개`.
pub fn live_files() -> Files {
    vec![
        config_file(&live_config()),
        file(".gitignore", ".spec/*\n!.spec/config.json\n*.spec-tmp\n"),
        file(".gitattributes", "* text=auto eol=lf\n"),
        file("docs/.gitkeep", ""),
        file("docs/개요.md", OVERVIEW_LIVE),
        file("docs/결제/.gitkeep", ""),
        file("docs/결제/환불.md", REFUND_LIVE),
        file("docs/수업/.gitkeep", ""),
        file("docs/수업/안내.md", GUIDE_LIVE),
        file("docs/비공개/.gitkeep", ""),
        file("docs/비공개/메모.md", MEMO_LIVE),
    ]
}

// ===== 로그인 =====

/// 표시 이름을 정해서 앱 로그인한다(이메일 `name@example.com`).
pub async fn login_as(app: &TestApp, name: &str, display: &str) -> String {
    let code = app_code(
        app,
        claims(
            &format!("sub-{name}"),
            &format!("{name}@example.com"),
            Some(display),
        ),
    )
    .await;
    let resp = send(
        &app.router,
        post_json(
            "/auth/app/token",
            &json!({ "code": code, "verifier": VERIFIER }),
        ),
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    resp.json()["token"].as_str().expect("token").to_string()
}

pub async fn post_as(app: &TestApp, uri: &str, token: &str, body: &Value) -> Resp {
    send(
        &app.router,
        bearer(Method::POST, uri, token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

// ===== 트리 조작 본문 =====

pub fn op_create_folder(parent: &str, name: &str, prefix: &str) -> Value {
    json!({ "op": "createFolder", "parentPath": parent, "name": name, "prefix": prefix })
}

pub fn op_create_doc(folder: &str, title: &str) -> Value {
    json!({ "op": "createDoc", "folderPath": folder, "title": title })
}

pub fn op_rename(path: &str, new_name: &str) -> Value {
    json!({ "op": "rename", "path": path, "newName": new_name })
}

pub fn op_move(path: &str, target: &str) -> Value {
    json!({ "op": "move", "path": path, "targetFolderPath": target })
}

pub fn op_delete(path: &str) -> Value {
    json!({ "op": "delete", "path": path })
}

// ===== 프로젝트 =====

pub struct LiveProj {
    pub app: TestApp,
    pub owner: String,
    pub id: String,
}

pub struct CommitInfo {
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub parents: Vec<Oid>,
}

/// owner("주인")가 `live_files()` 프로젝트를 올린 상태.
pub async fn live_setup(adjust: impl FnOnce(&mut Config)) -> LiveProj {
    live_setup_files(live_files(), adjust).await
}

/// owner("주인")가 `files` 프로젝트를 올린 상태.
pub async fn live_setup_files(files: Files, adjust: impl FnOnce(&mut Config)) -> LiveProj {
    let app = project_app(adjust).await;
    let owner = login_as(&app, "owner", "주인").await;
    let resp = upload_files(&app, &owner, &files, &idem_key(1)).await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let id = resp.json()["id"].as_str().expect("id").to_string();
    LiveProj { app, owner, id }
}

impl LiveProj {
    /// 같은 DB·DATA_DIR로 서버를 다시 시작한다(실패 주입은 꺼짐).
    pub fn restart(&self, adjust: impl FnOnce(&mut Config)) -> LiveProj {
        LiveProj {
            app: self.app.restart(adjust),
            owner: self.owner.clone(),
            id: self.id.clone(),
        }
    }

    pub async fn serve(&self) -> Server {
        serve(&self.app).await
    }

    /// 같은 DB·DATA_DIR로, 실시간 메모리 상한을 바꿔 서버를 다시 시작한다.
    pub fn restart_with_limits(
        &self,
        limits: spec_app_server::LiveLimits,
        adjust: impl FnOnce(&mut Config),
    ) -> LiveProj {
        let mut cfg = (*self.app.state.config).clone();
        cfg.fault_point = None;
        adjust(&mut cfg);
        let google = std::sync::Arc::new(FakeGoogle::default());
        let state = spec_app_server::AppState::with_live_limits(
            cfg,
            self.app.pool.clone(),
            google.clone(),
            limits,
        );
        let app = TestApp {
            router: spec_app_server::router(state.clone()),
            state,
            google,
            pool: self.app.pool.clone(),
            data_dir: self.app.data_dir.clone(),
            web_dir: self.app.web_dir.clone(),
        };
        LiveProj {
            app,
            owner: self.owner.clone(),
            id: self.id.clone(),
        }
    }

    /// 로그인하고 tuple `(object_type, path, relation)`들을 준다.
    pub async fn member(&self, name: &str, display: &str, grants: &[(&str, &str, &str)]) -> String {
        let token = login_as(&self.app, name, display).await;
        let uid = self.uid(name).await;
        for (ty, path, relation) in grants {
            grant(&self.app, &self.id, uid, ty, path, relation).await;
        }
        token
    }

    pub async fn uid(&self, name: &str) -> i64 {
        user_id(&self.app, &format!("{name}@example.com")).await
    }

    pub async fn tuple_id(&self, name: &str, ty: &str, path: &str) -> i64 {
        let (id,): (i64,) = sqlx::query_as(
            "SELECT id FROM tuples WHERE project_id = $1 AND subject_user_id = $2 \
             AND object_type = $3 AND object_path = $4",
        )
        .bind(&self.id)
        .bind(self.uid(name).await)
        .bind(ty)
        .bind(path)
        .fetch_one(&self.app.pool)
        .await
        .expect("tuple");
        id
    }

    /// 한 사람의 tuple `(object_type, path, relation)` 목록(정렬).
    pub async fn tuples_of(&self, name: &str) -> Vec<(String, String, String)> {
        let mut rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT object_type, object_path, relation FROM tuples \
             WHERE project_id = $1 AND subject_user_id = $2",
        )
        .bind(&self.id)
        .bind(self.uid(name).await)
        .fetch_all(&self.app.pool)
        .await
        .expect("tuples");
        rows.sort();
        rows
    }

    pub fn uri(&self, suffix: &str) -> String {
        format!("/api/projects/{}/{suffix}", self.id)
    }

    pub async fn tree_op(&self, token: &str, body: &Value) -> Resp {
        post_as(&self.app, &self.uri("tree/ops"), token, body).await
    }

    pub async fn records(&self, token: &str, reason: &str) -> Resp {
        post_as(
            &self.app,
            &self.uri("records"),
            token,
            &json!({ "reason": reason }),
        )
        .await
    }

    pub async fn status(&self, token: &str) -> Resp {
        get_as(&self.app, &self.uri("status"), token).await
    }

    pub async fn manifest(&self, token: &str) -> Resp {
        get_as(&self.app, &self.uri("manifest"), token).await
    }

    pub async fn files_batch(&self, token: &str, paths: &[String]) -> Resp {
        post_as(
            &self.app,
            &self.uri("files/batch"),
            token,
            &json!({ "paths": paths }),
        )
        .await
    }

    pub async fn access(&self, token: &str) -> Resp {
        get_as(&self.app, &self.uri("access"), token).await
    }

    /// owner가 멤버 끝점으로 역할을 바꾼다.
    pub async fn set_role(&self, email: &str, role: &str, ty: &str, path: &str) -> Resp {
        let body = json!({ "email": email, "role": role, "target": { "type": ty, "path": path } });
        post_as(&self.app, &self.uri("members"), &self.owner, &body).await
    }

    /// owner가 멤버 끝점으로 tuple 1개를 지운다.
    pub async fn remove_tuple(&self, tuple_id: i64) -> Resp {
        send(
            &self.app.router,
            bearer(
                Method::DELETE,
                &self.uri(&format!("members/{tuple_id}")),
                &self.owner,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
    }

    pub fn repo_dir(&self) -> PathBuf {
        repo_dir(&self.app, &self.id)
    }

    /// 쓰기 순서의 표시 파일.
    pub fn marker(&self) -> PathBuf {
        self.repo_dir().join("spec-op.json")
    }

    pub fn bare(&self) -> Repository {
        Repository::open_bare(self.repo_dir()).expect("bare 저장소")
    }

    pub fn head(&self) -> Oid {
        self.bare().refname_to_id("refs/heads/main").expect("main")
    }

    pub fn blob_at(&self, commit: Oid, path: &str) -> Option<Vec<u8>> {
        let repo = self.bare();
        let tree = repo.find_commit(commit).ok()?.tree().ok()?;
        let entry = tree.get_path(Path::new(path)).ok()?;
        let blob = repo.find_blob(entry.id()).ok()?;
        Some(blob.content().to_vec())
    }

    pub fn text_at(&self, commit: Oid, path: &str) -> Option<String> {
        self.blob_at(commit, path)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    pub fn commit(&self, oid: Oid) -> CommitInfo {
        let repo = self.bare();
        let c = repo.find_commit(oid).expect("commit");
        CommitInfo {
            message: c.message().unwrap_or_default().to_string(),
            author_name: c.author().name().unwrap_or_default().to_string(),
            author_email: c.author().email().unwrap_or_default().to_string(),
            parents: c.parent_ids().collect(),
        }
    }

    pub async fn doc_state_rows(&self, doc_id: &str) -> i64 {
        let (n,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM doc_states WHERE project_id = $1 AND doc_id = $2")
                .bind(&self.id)
                .bind(doc_id)
                .fetch_one(&self.app.pool)
                .await
                .expect("doc_states");
        n
    }
}

// ===== 실제 TCP 서버 =====

pub struct Server {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve(app: &TestApp) -> Server {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let svc = app
        .router
        .clone()
        .into_make_service_with_connect_info::<SocketAddr>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, svc).await;
    });
    Server { addr, task }
}

// ===== WebSocket 클라이언트 =====

pub enum Auth<'a> {
    Bearer(&'a str),
    Cookie {
        sid: &'a str,
        origin: Option<&'a str>,
    },
}

/// 서버 1곳에 붙은 클라이언트. 받은 프레임은 모두 `frames`에 쌓고, update·joined는 문서에 바로 적용한다.
pub struct Peer {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub docs: HashMap<String, Doc>,
    pub frames: Vec<Frame>,
    /// 닫힘을 받았으면 Some(닫기 코드).
    pub closed: Option<Option<u16>>,
    seq: u64,
}

pub const WAIT: Duration = Duration::from_secs(5);

pub fn new_doc() -> Doc {
    ydoc::new_doc(None)
}

pub fn sv_of(doc: &Doc) -> Vec<u8> {
    doc.transact().state_vector().encode_v1()
}

/// 상대 sv 이후 이 문서에만 있는 변경.
pub fn diff_since(doc: &Doc, sv: &[u8]) -> Vec<u8> {
    let sv = StateVector::decode_v1(sv).expect("sv");
    doc.transact().encode_state_as_update_v1(&sv)
}

pub fn state_len(doc: &Doc) -> usize {
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
        .len()
}

/// 본문 끝에 문단 1개를 더하고 그 update를 돌려준다.
pub fn append_paragraph(doc: &Doc, text: &str) -> Vec<u8> {
    let before = doc.transact().state_vector();
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        let at = body.len(&txn);
        let p = body.insert(&mut txn, at, XmlElementPrelim::empty("paragraph"));
        p.push_back(&mut txn, XmlTextPrelim::new(text));
    }
    doc.transact().encode_state_as_update_v1(&before)
}

/// 본문 마지막 블록을 지우고 그 update를 돌려준다.
pub fn remove_last_block(doc: &Doc) -> Vec<u8> {
    let before = doc.transact().state_vector();
    let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
    {
        let mut txn = doc.transact_mut();
        let len = body.len(&txn);
        assert!(len > 0, "지울 블록이 없음");
        body.remove_range(&mut txn, len - 1, 1);
    }
    doc.transact().encode_state_as_update_v1(&before)
}

pub fn apply(doc: &Doc, update: &[u8]) {
    ydoc::apply_update(doc, update).expect("update 적용");
}

pub fn json_of(frame: &Frame) -> Value {
    frame
        .json::<Value>()
        .expect("프레임 JSON")
        .unwrap_or(Value::Null)
}

pub fn is_kind(frame: &Frame, kind: FrameKind, doc_id: &str) -> bool {
    frame.kind == kind && frame.doc_id == doc_id
}

pub async fn try_connect(
    server: &Server,
    project: &str,
    auth: Auth<'_>,
) -> Result<Peer, (u16, String)> {
    let url = format!("ws://{}/api/projects/{project}/live", server.addr);
    let mut req = url.into_client_request().expect("ws 요청");
    let headers = req.headers_mut();
    match auth {
        Auth::Bearer(t) => {
            headers.insert(
                tungstenite::http::header::AUTHORIZATION,
                format!("Bearer {t}").parse().unwrap(),
            );
        }
        Auth::Cookie { sid, origin } => {
            headers.insert(
                tungstenite::http::header::COOKIE,
                format!("{SID}={sid}").parse().unwrap(),
            );
            if let Some(o) = origin {
                headers.insert(tungstenite::http::header::ORIGIN, o.parse().unwrap());
            }
        }
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(Peer {
            ws,
            docs: HashMap::new(),
            frames: Vec::new(),
            closed: None,
            seq: 0,
        }),
        Err(tungstenite::Error::Http(resp)) => Err((
            resp.status().as_u16(),
            String::from_utf8_lossy(resp.body().as_deref().unwrap_or_default()).into_owned(),
        )),
        Err(e) => Err((0, e.to_string())),
    }
}

/// Bearer로 붙는다. 업그레이드가 안 되면 상태와 본문을 보이며 실패한다.
pub async fn connect(server: &Server, project: &str, token: &str) -> Peer {
    match try_connect(server, project, Auth::Bearer(token)).await {
        Ok(p) => p,
        Err((status, body)) => panic!("WebSocket 업그레이드 실패: {status} {body}"),
    }
}

impl Peer {
    pub fn doc(&self, doc_id: &str) -> &Doc {
        self.docs
            .get(doc_id)
            .unwrap_or_else(|| panic!("{doc_id} 문서 없음"))
    }

    pub fn markdown(&self, doc_id: &str) -> String {
        to_markdown(self.doc(doc_id))
    }

    pub fn mark(&self) -> usize {
        self.frames.len()
    }

    /// 프레임을 보낸다. 연결이 이미 닫혔으면 false(닫힘 확인은 `wait_close`로).
    pub async fn send(&mut self, frame: Frame) -> bool {
        let bytes = frame.encode().expect("프레임 encode");
        self.ws.send(Message::Binary(bytes.into())).await.is_ok()
    }

    /// WebSocket 메시지를 그대로 보낸다(글자·ping·상한을 넘는 바이트 등).
    pub async fn send_message(&mut self, msg: Message) -> bool {
        self.ws.send(msg).await.is_ok()
    }

    async fn handle(&mut self, msg: Message) {
        match msg {
            Message::Binary(bytes) => {
                let frame = Frame::decode(&bytes).expect("서버 프레임 decode");
                match frame.kind {
                    FrameKind::Joined | FrameKind::Update if !frame.bin.is_empty() => {
                        let doc = self
                            .docs
                            .entry(frame.doc_id.clone())
                            .or_insert_with(new_doc);
                        apply(doc, &frame.bin);
                    }
                    FrameKind::Ping => {
                        let _ = self
                            .ws
                            .send(Message::Binary(
                                Frame::new(FrameKind::Pong, "").encode().unwrap().into(),
                            ))
                            .await;
                    }
                    _ => {}
                }
                self.frames.push(frame);
            }
            Message::Close(cf) => self.closed = Some(cf.map(|c| u16::from(c.code))),
            _ => {}
        }
    }

    /// 메시지 1개를 받는다. 시간이 지났거나 닫혔으면 false.
    async fn pump(&mut self, deadline: Instant) -> bool {
        if self.closed.is_some() {
            return false;
        }
        match tokio::time::timeout_at(deadline, self.ws.next()).await {
            Err(_) => false,
            Ok(None) | Ok(Some(Err(_))) => {
                self.closed.get_or_insert(None);
                false
            }
            Ok(Some(Ok(msg))) => {
                self.handle(msg).await;
                true
            }
        }
    }

    /// `from` 이후 받은 프레임 중 조건에 맞는 첫 프레임(없으면 `wait` 동안 기다림).
    pub async fn wait_for(
        &mut self,
        from: usize,
        wait: Duration,
        pred: impl Fn(&Frame) -> bool,
    ) -> Option<Frame> {
        let deadline = Instant::now() + wait;
        let mut i = from;
        loop {
            while i < self.frames.len() {
                if pred(&self.frames[i]) {
                    return Some(self.frames[i].clone());
                }
                i += 1;
            }
            if !self.pump(deadline).await {
                return None;
            }
        }
    }

    /// `wait` 동안 받기만 한다(그 사이 문서 update를 적용).
    pub async fn drain(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while self.pump(deadline).await {}
    }

    /// 닫힐 때까지 기다린다. 반환: Some(닫기 코드) — 닫히지 않았으면 None.
    pub async fn wait_close(&mut self, wait: Duration) -> Option<Option<u16>> {
        let deadline = Instant::now() + wait;
        while self.closed.is_none() && self.pump(deadline).await {}
        self.closed
    }

    /// 문서 Markdown이 조건을 만족할 때까지 받는다.
    pub async fn wait_doc(
        &mut self,
        doc_id: &str,
        wait: Duration,
        pred: impl Fn(&str) -> bool,
    ) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if self.docs.get(doc_id).is_some_and(|d| pred(&to_markdown(d))) {
                return true;
            }
            if !self.pump(deadline).await {
                return self.docs.get(doc_id).is_some_and(|d| pred(&to_markdown(d)));
            }
        }
    }

    /// join을 보내고 그 문서의 `joined` 또는 `gone`을 돌려준다. 로컬 문서가 없으면 빈 문서로 시작한다.
    pub async fn join_with(&mut self, doc_id: &str, json: Option<Value>) -> Option<Frame> {
        let doc = self.docs.entry(doc_id.to_string()).or_insert_with(new_doc);
        let mut frame = Frame::new(FrameKind::Join, doc_id).with_sv(sv_of(doc));
        if let Some(j) = json {
            frame = frame.with_json(&j);
        }
        let from = self.mark();
        self.send(frame).await;
        let got = self
            .wait_for(from, WAIT, |f| {
                f.doc_id == doc_id && matches!(f.kind, FrameKind::Joined | FrameKind::Gone)
            })
            .await;
        if got.as_ref().is_some_and(|f| f.kind == FrameKind::Joined) {
            // Why: 서버는 joined 바로 뒤에 `saved{savedSv}`를 보낸다. 여기서 먼저 받아 두어야
            // 뒤의 `edit_saved`가 이 saved를 자기 편집의 saved로 잘못 잡지 않는다.
            let at = self
                .frames
                .iter()
                .rposition(|f| is_kind(f, FrameKind::Joined, doc_id))
                .unwrap_or(from);
            self.wait_saved(at, doc_id, WAIT).await;
        }
        got
    }

    /// join하고 `joined`를 확인한다. 반환: joined 프레임.
    pub async fn join(&mut self, doc_id: &str) -> Frame {
        let frame = self
            .join_with(doc_id, None)
            .await
            .unwrap_or_else(|| panic!("{doc_id}: joined 없음 (closed: {:?})", self.closed));
        assert_eq!(
            frame.kind,
            FrameKind::Joined,
            "{doc_id}: {}",
            json_of(&frame)
        );
        frame
    }

    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// update 프레임을 보낸다. 반환: seq.
    pub async fn push(&mut self, doc_id: &str, update: Vec<u8>) -> u64 {
        let seq = self.next_seq();
        self.send(
            Frame::new(FrameKind::Update, doc_id)
                .with_json(&json!({ "seq": seq }))
                .with_bin(update),
        )
        .await;
        seq
    }

    /// 로컬 문서에 문단을 더하고 보낸다. 반환: seq.
    pub async fn edit(&mut self, doc_id: &str, text: &str) -> u64 {
        let update = append_paragraph(self.doc(doc_id), text);
        self.push(doc_id, update).await
    }

    pub async fn wait_ack(&mut self, from: usize, doc_id: &str, seq: u64) -> bool {
        self.wait_for(from, WAIT, |f| {
            is_kind(f, FrameKind::Ack, doc_id) && json_of(f)["seq"] == seq
        })
        .await
        .is_some()
    }

    pub async fn wait_saved(&mut self, from: usize, doc_id: &str, wait: Duration) -> Option<Frame> {
        self.wait_for(from, wait, |f| is_kind(f, FrameKind::Saved, doc_id))
            .await
    }

    /// 문단을 보내고 `saved`(DB 저장)까지 기다린다.
    pub async fn edit_saved(&mut self, doc_id: &str, text: &str) {
        let from = self.mark();
        self.edit(doc_id, text).await;
        assert!(
            self.wait_saved(from, doc_id, WAIT).await.is_some(),
            "{doc_id}: saved 없음"
        );
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// 조건이 참이 될 때까지 0.2초마다 다시 본다. 반환: `wait` 안에 참이 되었는지.
pub async fn eventually<F, Fut>(wait: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + wait;
    loop {
        if check().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
