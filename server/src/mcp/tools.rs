use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use git2::Oid;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use spec_core::access::{Access, access};
use spec_core::collab::{self, Node};
use spec_core::docs::ids::folder_prefix;
use spec_core::docs::planning::{check_doc, check_planning};
use spec_core::docs::search::MAX_MATCHES_PER_DOC;
use spec_core::docs::{
    DocFile, DocStatus, EditableMeta, EntryKind as NodeKind, SearchHit, SearchMatch, TreeNode,
    frontmatter, is_doc_file_name, sha256_hex,
};
use spec_core::relpath::{RelPath, is_valid_segment};

use super::{INTERNAL_ERROR, INVALID_PARAMS, RpcError};
use crate::AppState;
use crate::error::{ApiError, ErrorCode, core_error, internal};
use crate::keys::{KeyPrincipal, Scope};
use crate::live::hub::{OpenError, Saved};
use crate::live::room::{Replaced, Replacement};
use crate::manifest::{DocEntry, EntryKind, HeadIndex, IndexEntry};
use crate::projects::{Membership, repo_dir};
use crate::records::{self, Skip, author_of, clean_reason, render};
use crate::store::{self, docs_relative};
use crate::tree_ops::{self, Op};
use crate::worktree::detached;

const TOOLS_JSON: &str = include_str!("../../../contract/mcp/tools.json");
const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 100;
// Why: 허용 목록이다. 새 도구를 더해도 여기 적지 않으면 읽기 전용 key에는 보이지도 실행되지도 않는다.
const READ_TOOLS: [&str; 4] = ["list_docs", "read_doc", "search_docs", "get_status"];

struct Info {
    name: &'static str,
    description: &'static str,
    destructive: bool,
}

const INFO: [Info; 11] = [
    Info {
        name: "list_docs",
        description: "List all folders and documents as a tree. Each node has kind, name, path, prefix (folders), id and title (documents), metaError, and children.",
        destructive: false,
    },
    Info {
        name: "read_doc",
        description: "Read a document as it is now, including edits that are not recorded yet. Returns path, meta (properties, or null when the front matter is invalid), body (Markdown), metaError, and hash.",
        destructive: false,
    },
    Info {
        name: "search_docs",
        description: "Search titles, ids, and bodies (case-insensitive substring) in the documents as they are now. Returns documents in tree order with matching body lines (line numbers are 1-based in the body from read_doc).",
        destructive: false,
    },
    Info {
        name: "get_status",
        description: "List documents with edits that are not recorded in the project history yet (changedDocs) and whether there are any (hasChanges).",
        destructive: false,
    },
    Info {
        name: "create_folder",
        description: "Create a folder and record it in the project history at once. Returns head and path. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        destructive: false,
    },
    Info {
        name: "create_doc",
        description: "Create an empty document with a new id and record it in the project history at once. Returns head, path, and id. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        destructive: false,
    },
    Info {
        name: "update_doc",
        description: "Replace the body and the properties status, version, features, related, and qa of a document. id and title do not change. The change goes into the live document at once, so people who have it open see it; it is recorded in the project history later. If the document changed after read_doc, returns error CONFLICT: read the document again and retry. A request larger than 4 MiB is rejected, so a document near that size may not fit. Returns the new hash and written (false when nothing changed). Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        destructive: true,
    },
    Info {
        name: "rename_entry",
        description: "Rename a document or folder and record it in the project history at once. A document keeps its id and gets the new name as its title. Returns head and the new path. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        destructive: false,
    },
    Info {
        name: "move_doc",
        description: "Move a document into another folder and record it in the project history at once. The document keeps its id. Returns head and the new path.",
        destructive: false,
    },
    Info {
        name: "delete_entry",
        description: "Delete a document, or a folder that contains only documents, and record it in the project history at once. Edits of a deleted document that were not recorded are lost.",
        destructive: true,
    },
    Info {
        name: "record_changes",
        description: "Record the edits that are not recorded yet in the project history with a reason. The author is this access key. Returns commitId and fileCount. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        destructive: false,
    },
];

struct ContractTool {
    name: String,
    read_only: bool,
    input_schema: Value,
}

static CONTRACT: LazyLock<Vec<ContractTool>> = LazyLock::new(|| {
    let parsed: Value = serde_json::from_str(TOOLS_JSON).expect("contract/mcp/tools.json");
    parsed["tools"]
        .as_array()
        .expect("tools 배열")
        .iter()
        .map(|t| ContractTool {
            name: t["name"].as_str().expect("name").to_string(),
            read_only: t["readOnly"] == true,
            input_schema: t["inputSchema"].clone(),
        })
        .collect()
});

fn info(name: &str) -> Option<&'static Info> {
    INFO.iter().find(|i| i.name == name)
}

fn allowed(scope: Scope, name: &str) -> bool {
    scope == Scope::Full || READ_TOOLS.contains(&name)
}

pub(super) fn list(scope: Scope) -> Value {
    let tools: Vec<Value> = CONTRACT
        .iter()
        .filter(|t| allowed(scope, &t.name))
        .filter_map(|t| {
            let i = info(&t.name)?;
            let annotations = if t.read_only {
                json!({ "readOnlyHint": true, "openWorldHint": false })
            } else {
                json!({ "destructiveHint": i.destructive, "openWorldHint": false })
            };
            Some(json!({
                "name": t.name,
                "description": i.description,
                "inputSchema": t.input_schema,
                "annotations": annotations,
            }))
        })
        .collect();
    json!({ "tools": tools })
}

#[derive(Deserialize)]
struct CallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

#[derive(Deserialize)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFolderArgs {
    parent_path: String,
    name: String,
    prefix: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateDocArgs {
    folder_path: String,
    title: String,
}

#[derive(Deserialize)]
struct MetaArg {
    status: DocStatus,
    version: String,
    features: Vec<String>,
    related: Vec<String>,
    qa: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateDocArgs {
    path: String,
    base_hash: String,
    body: String,
    meta: MetaArg,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameArgs {
    path: String,
    new_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveArgs {
    path: String,
    target_folder_path: String,
}

#[derive(Deserialize)]
struct RecordArgs {
    reason: String,
}

fn args<T: DeserializeOwned>(arguments: Value) -> Result<T, RpcError> {
    serde_json::from_value(arguments)
        .map_err(|e| RpcError::new(INVALID_PARAMS, format!("Invalid arguments: {e}")))
}

fn text_result(value: &Value, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "isError": is_error,
    })
}

fn tool_error(e: &ApiError) -> Value {
    text_result(&json!(e.body()), true)
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|e| internal("도구 결과 변환 실패", e))
}

pub(super) async fn call(
    state: AppState,
    project_id: String,
    key: KeyPrincipal,
    params: Value,
) -> Result<Value, RpcError> {
    let CallParams { name, arguments } = args(params)?;
    if info(&name).is_none() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("Unknown tool: {name}"),
        ));
    }
    if !allowed(key.scope, &name) {
        let e = ApiError::with_message(
            ErrorCode::Forbidden,
            "읽기만 하는 access key로는 문서를 바꿀 수 없습니다",
        );
        return Ok(tool_error(&e));
    }
    let a = arguments.unwrap_or_else(|| json!({}));
    let ctx = Ctx {
        state,
        project_id,
        key,
    };
    let result = match name.as_str() {
        "list_docs" => ctx.list_docs().await,
        "read_doc" => ctx.read_doc(args(a)?).await,
        "search_docs" => ctx.search_docs(args(a)?).await,
        "get_status" => ctx.get_status().await,
        "update_doc" => ctx.update_doc(args(a)?).await,
        "record_changes" => ctx.record_changes(args(a)?).await,
        "create_folder" => {
            let a: CreateFolderArgs = args(a)?;
            if let Err(e) = check_planning([("name", a.name.as_str())]) {
                return Ok(tool_error(&core_error(e)));
            }
            ctx.tree_op(Op::CreateFolder {
                parent_path: a.parent_path,
                name: a.name,
                prefix: a.prefix,
            })
            .await
        }
        "create_doc" => {
            let a: CreateDocArgs = args(a)?;
            if let Err(e) = check_planning([("title", a.title.as_str())]) {
                return Ok(tool_error(&core_error(e)));
            }
            ctx.tree_op(Op::CreateDoc {
                folder_path: a.folder_path,
                title: a.title,
            })
            .await
        }
        "rename_entry" => {
            let a: RenameArgs = args(a)?;
            if let Err(e) = check_planning([("newName", a.new_name.as_str())]) {
                return Ok(tool_error(&core_error(e)));
            }
            ctx.tree_op(Op::Rename {
                path: a.path,
                new_name: a.new_name,
            })
            .await
        }
        "move_doc" => {
            let a: MoveArgs = args(a)?;
            ctx.tree_op(Op::Move {
                path: a.path,
                target_folder_path: a.target_folder_path,
            })
            .await
        }
        "delete_entry" => {
            let a: PathArgs = args(a)?;
            ctx.tree_op(Op::Delete { path: a.path }).await
        }
        _ => return Err(RpcError::new(INTERNAL_ERROR, "Tool is not implemented")),
    };
    Ok(match result {
        Ok(value) => text_result(&value, false),
        Err(e) => tool_error(&e),
    })
}

struct Ctx {
    state: AppState,
    project_id: String,
    key: KeyPrincipal,
}

#[derive(Clone)]
struct DocRef {
    rel: String,
    oid: Oid,
    live_id: Option<String>,
}

fn skip_error(skip: Skip) -> ApiError {
    match skip {
        Skip::TooLarge => ApiError::new(ErrorCode::TooLarge),
        Skip::Unsupported => ApiError::with_message(
            ErrorCode::Unsupported,
            "편집 중인 내용을 문서로 바꿀 수 없습니다",
        ),
    }
}

fn can(m: &Membership, rel: &str, need: Access) -> bool {
    access(m.role, &m.grants, rel) >= need
}

fn doc_ref(index: &HeadIndex, e: &IndexEntry, rel: &str) -> DocRef {
    let live_id = e
        .doc_id
        .as_deref()
        .and_then(|id| index.find_doc(id))
        .filter(|d| d.path == e.path)
        .map(|d| d.doc_id.clone());
    DocRef {
        rel: rel.to_string(),
        oid: e.oid,
        live_id,
    }
}

fn find(index: &HeadIndex, m: &Membership, path: &str) -> Result<DocRef, ApiError> {
    let not_found = || ApiError::new(ErrorCode::NotFound);
    let rel = RelPath::parse_non_empty(path).map_err(|_| not_found())?;
    if !is_doc_file_name(rel.name()) || !can(m, rel.as_str(), Access::View) {
        return Err(not_found());
    }
    match index.entry(&index.repo_path(rel.as_str())) {
        Some(e) if e.kind != EntryKind::Dir => Ok(doc_ref(index, e, rel.as_str())),
        _ => Err(not_found()),
    }
}

fn segments_valid(rel: &str) -> bool {
    rel.split('/').all(is_valid_segment)
}

fn build_tree(index: &HeadIndex, m: &Membership) -> Vec<TreeNode> {
    let root = &index.config.docs_root;
    let mut children: HashMap<String, Vec<TreeNode>> = HashMap::new();
    let mut folders: Vec<String> = Vec::new();
    for e in &index.entries {
        let Some(rel) = docs_relative(&e.path, root) else {
            continue;
        };
        if rel.is_empty() || !segments_valid(rel) || !can(m, rel, Access::View) {
            continue;
        }
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let node = match e.kind {
            EntryKind::Dir => {
                folders.push(rel.to_string());
                let Ok(path) = RelPath::parse_non_empty(rel) else {
                    continue;
                };
                TreeNode {
                    kind: NodeKind::Folder,
                    name: name.to_string(),
                    path: rel.to_string(),
                    prefix: Some(folder_prefix(&index.config, &path)),
                    id: None,
                    title: None,
                    meta_error: false,
                    children: Some(Vec::new()),
                }
            }
            _ if is_doc_file_name(name) => {
                let doc = e.kind == EntryKind::Doc;
                TreeNode {
                    kind: NodeKind::Doc,
                    name: name.to_string(),
                    path: rel.to_string(),
                    prefix: None,
                    id: e.doc_id.clone().filter(|_| doc),
                    title: doc
                        .then(|| index.doc_title(e.oid).map(str::to_string))
                        .flatten(),
                    meta_error: !doc,
                    children: None,
                }
            }
            _ => continue,
        };
        children.entry(parent.to_string()).or_default().push(node);
    }
    // Why: 깊은 폴더부터 채워야 부모에 넣을 때 자식이 이미 다 들어 있다.
    folders.sort_by_key(|f| std::cmp::Reverse(f.matches('/').count()));
    for folder in folders {
        let mut kids = children.remove(&folder).unwrap_or_default();
        sort_nodes(&mut kids);
        let (parent, _) = folder.rsplit_once('/').unwrap_or(("", &folder));
        if let Some(node) = children
            .get_mut(parent)
            .and_then(|nodes| nodes.iter_mut().find(|n| n.path == folder))
        {
            node.children = Some(kids);
        }
    }
    let mut top = children.remove("").unwrap_or_default();
    sort_nodes(&mut top);
    top
}

fn sort_nodes(nodes: &mut [TreeNode]) {
    nodes.sort_by(|a, b| {
        (a.kind != NodeKind::Folder, &a.name).cmp(&(b.kind != NodeKind::Folder, &b.name))
    });
}

fn collect_docs(nodes: &[TreeNode], out: &mut Vec<String>) {
    for n in nodes {
        match n.kind {
            NodeKind::Folder => collect_docs(n.children.as_deref().unwrap_or_default(), out),
            NodeKind::Doc => out.push(n.path.clone()),
        }
    }
}

fn doc_file(rel: &str, bytes: &[u8]) -> DocFile {
    let hash = sha256_hex(bytes);
    let path = rel.to_string();
    match frontmatter::parse(bytes) {
        Ok(p) => DocFile {
            path,
            meta: Some(p.meta),
            body: p.body.to_string(),
            meta_error: None,
            hash,
        },
        Err(reason) => DocFile {
            path,
            meta: None,
            body: String::from_utf8_lossy(bytes).into_owned(),
            meta_error: Some(reason),
            hash,
        },
    }
}

fn search_hit(file: DocFile, needle: &str) -> Option<SearchHit> {
    let contains = |s: &str| s.to_lowercase().contains(needle);
    let matches: Vec<SearchMatch> = file
        .body
        .lines()
        .enumerate()
        .filter(|(_, line)| contains(line))
        .take(MAX_MATCHES_PER_DOC)
        .map(|(i, line)| SearchMatch {
            line: i + 1,
            text: line.to_string(),
        })
        .collect();
    let (id, title) = file
        .meta
        .map(|m| (Some(m.id), Some(m.title)))
        .unwrap_or_default();
    let meta_hit = [&id, &title]
        .into_iter()
        .any(|v| v.as_deref().is_some_and(contains));
    (meta_hit || !matches.is_empty()).then_some(SearchHit {
        path: file.path,
        id,
        title,
        matches,
    })
}

fn meta_input_ok(meta: &EditableMeta) -> bool {
    records::text_ok(&meta.version)
        && records::list_ok(&meta.features)
        && records::list_ok(&meta.related)
        && records::list_ok(&meta.qa)
}

fn open_error(e: OpenError) -> ApiError {
    match e {
        OpenError::Busy => ApiError::new(ErrorCode::Busy),
        OpenError::Deleted => ApiError::new(ErrorCode::NotFound),
        OpenError::Unsupported => ApiError::with_message(
            ErrorCode::Unsupported,
            "이 문서는 실시간 편집으로 열 수 없습니다",
        ),
        OpenError::Failed => internal("MCP 문서 방 열기 실패", "open_room"),
    }
}

impl Ctx {
    async fn index(&self) -> Result<Arc<HeadIndex>, ApiError> {
        self.state
            .heads
            .get(&self.state.config, &self.project_id)
            .await
    }

    fn require_live(&self) -> Result<(), ApiError> {
        if self.state.config.live_enabled {
            Ok(())
        } else {
            Err(ApiError::new(ErrorCode::Unavailable))
        }
    }

    // Why: 방이 있으면 방의 사본만 본다. save_room을 부르면 읽기가 DB 저장과 saved 알림을 일으킨다.
    async fn live_state(&self, doc_id: &str) -> Result<Option<Vec<u8>>, ApiError> {
        if let Some(room) = self.state.hub.loaded_room(&self.project_id, doc_id) {
            let snap = tokio::task::spawn_blocking(move || room.snapshot())
                .await
                .map_err(|e| internal("읽기용 상태 사본 실패", e))?;
            if let Some(s) = snap {
                return Ok((s.edit_seq > s.recorded_seq).then_some(s.state));
            }
        }
        let row: Option<(Vec<u8>,)> = sqlx::query_as(
            "SELECT state FROM doc_states \
             WHERE project_id = $1 AND doc_id = $2 AND edit_seq > recorded_seq",
        )
        .bind(&self.project_id)
        .bind(doc_id)
        .fetch_optional(&self.state.pool)
        .await?;
        Ok(row.map(|(s,)| s))
    }

    async fn read_bytes(
        &self,
        docs: Vec<DocRef>,
        dirty: &HashSet<String>,
    ) -> Result<Vec<Result<Vec<u8>, Skip>>, ApiError> {
        let mut jobs = Vec::with_capacity(docs.len());
        for d in docs {
            let live = match &d.live_id {
                Some(id) if dirty.contains(id) => self.live_state(id).await?,
                _ => None,
            };
            jobs.push((d, live));
        }
        let dir = repo_dir(&self.state.config, &self.project_id);
        let doc_max = self.state.config.doc_max_bytes;
        tokio::task::spawn_blocking(move || {
            let repo = store::open_bare(&dir).map_err(|e| format!("{e:?}"))?;
            let mut out = Vec::with_capacity(jobs.len());
            for (d, live) in jobs {
                let blob = repo.find_blob(d.oid).map_err(|e| e.to_string())?;
                out.push(match live {
                    Some(state) => render(blob.content(), &state, doc_max, &d.rel),
                    None => Ok(blob.content().to_vec()),
                });
            }
            Ok::<_, String>(out)
        })
        .await
        .map_err(|e| internal("문서 읽기 작업 실패", e))?
        .map_err(|e| internal("문서 읽기 실패", e))
    }

    async fn list_docs(&self) -> Result<Value, ApiError> {
        let index = self.index().await?;
        to_value(build_tree(&index, &self.key.membership()))
    }

    async fn read_doc(&self, a: PathArgs) -> Result<Value, ApiError> {
        let index = self.index().await?;
        let doc = find(&index, &self.key.membership(), &a.path)?;
        let dirty: HashSet<String> = doc.live_id.iter().cloned().collect();
        let rel = doc.rel.clone();
        let bytes = self.read_bytes(vec![doc], &dirty).await?;
        let bytes = bytes
            .into_iter()
            .next()
            .ok_or_else(|| internal("문서 읽기", "결과 없음"))?
            .map_err(skip_error)?;
        to_value(doc_file(&rel, &bytes))
    }

    async fn search_docs(&self, a: SearchArgs) -> Result<Value, ApiError> {
        let needle = a.query.trim().to_lowercase();
        if needle.is_empty() {
            return Err(ApiError::with_message(
                ErrorCode::NameInvalid,
                "찾을 글자를 입력하십시오",
            ));
        }
        let limit = a
            .limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .min(MAX_SEARCH_LIMIT);
        let index = self.index().await?;
        let m = self.key.membership();
        let mut paths = Vec::new();
        collect_docs(&build_tree(&index, &m), &mut paths);
        let docs: Vec<DocRef> = paths
            .iter()
            .filter_map(|p| find(&index, &m, p).ok())
            .collect();
        let dirty = records::dirty_ids(&self.state, &self.project_id).await?;
        let rels: Vec<String> = docs.iter().map(|d| d.rel.clone()).collect();
        let read = self.read_bytes(docs, &dirty).await?;
        let mut hits = Vec::new();
        for (rel, bytes) in rels.iter().zip(read) {
            if hits.len() >= limit {
                break;
            }
            let Ok(bytes) = bytes else { continue };
            hits.extend(search_hit(doc_file(rel, &bytes), &needle));
        }
        to_value(hits)
    }

    async fn get_status(&self) -> Result<Value, ApiError> {
        let index = self.index().await?;
        let m = self.key.membership();
        let dirty = records::dirty_ids(&self.state, &self.project_id).await?;
        let mut changed: Vec<&DocEntry> = dirty
            .iter()
            .filter_map(|id| index.find_doc(id))
            .filter(|d| can(&m, &d.rel, Access::View))
            .collect();
        changed.sort_by(|a, b| a.rel.cmp(&b.rel));
        let docs: Vec<Value> = changed
            .iter()
            .map(|d| json!({ "path": d.rel, "title": d.title }))
            .collect();
        Ok(json!({ "hasChanges": !docs.is_empty(), "changedDocs": docs }))
    }

    async fn tree_op(self, op: Op) -> Result<Value, ApiError> {
        self.require_live()?;
        let m = self.key.membership();
        tree_ops::check(&m, &op)?;
        let author = author_of(&self.key.name, &self.key.email)?;
        let done = detached(tree_ops::tree_op_write(
            self.state,
            self.project_id,
            op,
            author,
        ))
        .await?;
        to_value(done)
    }

    async fn record_changes(self, a: RecordArgs) -> Result<Value, ApiError> {
        self.require_live()?;
        let m = self.key.membership();
        let editable = records::editable_ids(&self.state, &self.project_id, &m).await?;
        check_planning([("reason", a.reason.as_str())]).map_err(core_error)?;
        let reason = clean_reason(&a.reason)?;
        let targets = records::dirty_targets(&self.state, &self.project_id, &editable).await?;
        let author = author_of(&self.key.name, &self.key.email)?;
        let done = detached(records::record_write(
            self.state,
            self.project_id,
            m,
            targets,
            reason,
            author,
        ))
        .await?;
        to_value(done)
    }

    async fn update_doc(self, a: UpdateDocArgs) -> Result<Value, ApiError> {
        self.require_live()?;
        let meta = EditableMeta {
            status: a.meta.status,
            version: a.meta.version,
            features: a.meta.features,
            related: a.meta.related,
            qa: a.meta.qa,
        };
        // Why: 앱 MCP와 같은 오류를 내도록 Markdown 검사보다 먼저 한다.
        check_doc(&a.body, &meta).map_err(core_error)?;
        let body = collab::check(&a.body).map_err(|e| {
            ApiError::with_message(
                ErrorCode::Unsupported,
                format!("편집기에서 쓸 수 없는 Markdown입니다: {}", e.0),
            )
        })?;
        if !meta_input_ok(&meta) {
            return Err(ApiError::with_message(
                ErrorCode::InvalidInput,
                format!(
                    "속성 글자는 {}자, 목록은 {}개까지 쓸 수 있습니다",
                    records::META_TEXT_MAX_CHARS,
                    records::META_LIST_MAX_ITEMS
                ),
            ));
        }
        let index = self.index().await?;
        let doc = find(&index, &self.key.membership(), &a.path)?;
        if !can(&self.key.membership(), &doc.rel, Access::Edit) {
            return Err(ApiError::new(ErrorCode::Forbidden));
        }
        if doc.live_id.is_none() {
            return Err(ApiError::with_message(
                ErrorCode::Unsupported,
                "속성(front matter)이 틀렸거나 id가 겹친 문서는 고칠 수 없습니다",
            ));
        }
        let job = UpdateJob {
            ctx: self,
            path: a.path,
            base_hash: a.base_hash,
            body_len: a.body.len(),
            body: Arc::new(body),
            meta: Arc::new(meta),
        };
        detached(job.run()).await
    }
}

struct UpdateJob {
    ctx: Ctx,
    path: String,
    base_hash: String,
    body_len: usize,
    body: Arc<Node>,
    meta: Arc<EditableMeta>,
}

impl UpdateJob {
    // Why: 쓰기 차례(slot)를 쥔 채 HEAD를 다시 읽어야, 읽은 HEAD와 적용 사이에 기록·트리 조작이 끼지 않는다.
    async fn run(self) -> Result<Value, ApiError> {
        let state = &self.ctx.state;
        let id = &self.ctx.project_id;
        let slot = state.writes.slot(id);
        let _turn = slot.lock().await;
        let index = self.ctx.index().await?;
        let doc = find(&index, &self.ctx.key.membership(), &self.path)?;
        let entry = doc
            .live_id
            .as_deref()
            .and_then(|d| index.find_doc(d))
            .cloned()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound))?;
        let dir = repo_dir(&state.config, id);
        let oid = entry.oid;
        let head = tokio::task::spawn_blocking(move || {
            let repo = store::open_bare(&dir).map_err(|e| format!("{e:?}"))?;
            let blob = repo.find_blob(oid).map_err(|e| e.to_string())?;
            Ok::<_, String>(Arc::new(blob.content().to_vec()))
        })
        .await
        .map_err(|e| internal("HEAD 문서 읽기 작업 실패", e))?
        .map_err(|e| internal("HEAD 문서 읽기 실패", e))?;

        for _ in 0..2 {
            let room = state.hub.open_room(id, &entry).await.map_err(open_error)?;
            let r = room.clone();
            let (head, body, meta) = (head.clone(), self.body.clone(), self.meta.clone());
            let base_hash = self.base_hash.clone();
            let user_id = self.ctx.key.user_id;
            let body_len = self.body_len;
            let doc_max = state.config.doc_max_bytes;
            let max_state = usize::try_from(doc_max)
                .unwrap_or(usize::MAX)
                .saturating_mul(2);
            let replaced = tokio::task::spawn_blocking(move || {
                r.replace_doc(&Replacement {
                    user_id,
                    base_hash: &base_hash,
                    body: &body,
                    body_len,
                    meta: &meta,
                    head: &head,
                    doc_max,
                    max_state,
                })
            })
            .await
            .map_err(|e| internal("문서 고치기 작업 실패", e))?;
            let mut written_now = false;
            let out = match replaced {
                // Why: 다른 MCP 요청이 그 사이 방을 내렸다. 새로 열어 1번 더 한다.
                Replaced::Gone => continue,
                Replaced::Done { written, hash } => {
                    written_now = written;
                    Ok(json!({ "written": written, "hash": hash }))
                }
                Replaced::Conflict => Err(ApiError::new(ErrorCode::Conflict)),
                Replaced::TooLarge => Err(ApiError::new(ErrorCode::TooLarge)),
                Replaced::Unsupported => Err(skip_error(Skip::Unsupported)),
                Replaced::Broken => {
                    state.hub.room_broken(&room);
                    Err(internal("문서 고치기 실패", "방이 깨졌습니다"))
                }
            };
            let idle = room.member_count() == 0;
            // Why: 종료 중이면 방 작업이 마지막 저장을 이미 끝냈을 수 있어 적용한 내용을 직접 한 번 더 저장한다.
            if idle || state.hub.cancel_token().is_cancelled() {
                let saved = state.hub.save_room(&room).await;
                if idle {
                    state.hub.unload_now(&room).await;
                }
                // Why: 방 작업이 먼저 저장하다 행을 잃었으면 이 저장은 Nothing이고 방만 닫혀 있다.
                if written_now && (saved == Saved::Lost || room.is_deleted()) {
                    return Err(ApiError::new(ErrorCode::Conflict));
                }
            }
            return out;
        }
        Err(ApiError::new(ErrorCode::Busy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_tools_have_descriptions_and_read_list_matches() {
        let names: Vec<&str> = CONTRACT.iter().map(|t| t.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        let mut expected: Vec<&str> = INFO.iter().map(|i| i.name).collect();
        expected.sort();
        assert_eq!(sorted, expected);
        let mut read: Vec<&str> = CONTRACT
            .iter()
            .filter(|t| t.read_only)
            .map(|t| t.name.as_str())
            .collect();
        read.sort();
        let mut allow = READ_TOOLS.to_vec();
        allow.sort();
        assert_eq!(read, allow);
    }

    #[test]
    fn read_scope_lists_only_read_tools() {
        let listed = list(Scope::Read);
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), READ_TOOLS.len());
        assert!(names.iter().all(|n| READ_TOOLS.contains(n)));
        assert_eq!(list(Scope::Full)["tools"].as_array().unwrap().len(), 11);
    }
}
