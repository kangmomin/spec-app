use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{ErrorData, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use spec_core::author::AuthorSources;
use spec_core::docs::planning::{check_doc, check_planning};
use spec_core::docs::{self, DocMeta, DocStatus, EditableMeta};
use spec_core::project::ProjectCtx;
use spec_core::vcs::record;
use spec_core::{AppError, ErrorCode};
use spec_remote_proto::Scope;

use crate::commands::vcs::record_with_author;
use crate::commands::{ProjectState, with_project};
use crate::server::read_link;
use crate::sync;

pub type Notify = Arc<dyn Fn(Vec<String>) + Send + Sync>;

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 100;
// Why: 허용 목록이다. 새 도구를 더해도 여기 적지 않으면 읽기 전용 key에는 보이지도 실행되지도 않는다.
pub const READ_TOOLS: [&str; 4] = ["list_docs", "read_doc", "search_docs", "get_status"];

#[derive(Clone)]
pub struct ToolDeps {
    pub project: ProjectState,
    pub sources: AuthorSources,
    pub notify: Notify,
}

#[derive(Clone)]
pub struct SpecTools {
    deps: ToolDeps,
    scope: Scope,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PathArgs {
    #[schemars(description = "Document or folder path relative to the docs folder, for example 'billing/refund.md'")]
    path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    #[schemars(description = "Text to find (case-insensitive) in titles, ids, and bodies")]
    query: String,
    #[schemars(description = "Maximum number of documents to return. Default 20, maximum 100")]
    limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateFolderArgs {
    #[schemars(description = "Parent folder path. '' for the docs folder")]
    parent_path: String,
    #[schemars(description = "New folder name")]
    name: String,
    #[schemars(description = "Document id prefix for this folder: 2-5 uppercase letters A-Z, unique in the project")]
    prefix: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateDocArgs {
    #[schemars(description = "Folder path. '' for the docs folder")]
    folder_path: String,
    #[schemars(description = "Document title. Also the file name without '.md'")]
    title: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum StatusArg {
    Draft,
    Review,
    Approved,
    Undecided,
}

// Why: DocMeta는 Tauri·MCP에 의존하지 않는 spec_core 타입이라 입력 형식(JSON Schema)을 여기서 같은 모양으로 둔다.
#[derive(Deserialize, schemars::JsonSchema)]
struct MetaArg {
    #[schemars(description = "Kept as is. Send the value from read_doc")]
    id: String,
    #[schemars(description = "Kept as is. Use rename_entry to change the title")]
    title: String,
    status: StatusArg,
    version: String,
    features: Vec<String>,
    related: Vec<String>,
    qa: Vec<String>,
}

impl From<MetaArg> for DocMeta {
    fn from(m: MetaArg) -> Self {
        let status = match m.status {
            StatusArg::Draft => DocStatus::Draft,
            StatusArg::Review => DocStatus::Review,
            StatusArg::Approved => DocStatus::Approved,
            StatusArg::Undecided => DocStatus::Undecided,
        };
        DocMeta { id: m.id, title: m.title, status, version: m.version, features: m.features, related: m.related, qa: m.qa }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDocArgs {
    #[schemars(description = "Document path")]
    path: String,
    #[schemars(description = "The hash from the latest read_doc of this document")]
    base_hash: String,
    #[schemars(description = "New Markdown body (whole body, without front matter)")]
    body: String,
    #[schemars(description = "All properties. Send the meta from read_doc with your changes")]
    meta: MetaArg,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenameArgs {
    #[schemars(description = "Document or folder path")]
    path: String,
    #[schemars(description = "New name. For a document: without '.md'; it also becomes the title")]
    new_name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveArgs {
    #[schemars(description = "Document path")]
    path: String,
    #[schemars(description = "Target folder path. '' for the docs folder")]
    target_folder_path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct RecordArgs {
    #[schemars(description = "Reason for the change. Becomes the record message")]
    reason: String,
}

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| format!("{{\"code\":\"IO\",\"message\":\"{e}\"}}"))
}

// Why: 쓰기 도구에서 이 오류들은 파일·기록을 바꾸기 전의 검사에서만 나온다. 새 코드를 더하면 여기서 다시 판단하도록 모든 코드를 적는다.
fn fails_before_change(code: ErrorCode) -> bool {
    match code {
        ErrorCode::NotAProject
        | ErrorCode::PathOutsideProject
        | ErrorCode::NotFound
        | ErrorCode::NameInvalid
        | ErrorCode::Conflict
        | ErrorCode::FrontmatterInvalid
        | ErrorCode::PrefixInvalid
        | ErrorCode::PrefixDuplicate
        | ErrorCode::PathNotEmpty
        | ErrorCode::ConfigInvalid
        | ErrorCode::NoChanges
        | ErrorCode::ReasonEmpty
        | ErrorCode::AuthorMissing
        | ErrorCode::AuthorInvalid
        | ErrorCode::SyncRequired => true,
        // Why: 문서 만들기는 번호를 config에 저장한 뒤 같은 이름 파일을 만나면 PATH_EXISTS를 돌려준다.
        ErrorCode::PathExists | ErrorCode::Io => false,
        // Why: 서버 계정 오류는 문서 도구에서 나오지 않는다. 나온다면 변경 여부를 모르므로 바뀌었을 수 있다고 본다.
        ErrorCode::ServerUrlInvalid
        | ErrorCode::ServerUnreachable
        | ErrorCode::LoginInProgress
        | ErrorCode::LoginCancelled
        | ErrorCode::LoginTimeout
        | ErrorCode::LoginDenied
        | ErrorCode::LoginFailed
        | ErrorCode::EmailNotVerified
        | ErrorCode::RateLimited
        | ErrorCode::OpenBrowserFailed
        | ErrorCode::NotSignedIn
        | ErrorCode::Forbidden
        | ErrorCode::Quota
        | ErrorCode::TooLarge
        | ErrorCode::AlreadyUploaded
        | ErrorCode::UnrecordedChanges
        | ErrorCode::OwnerRequired
        | ErrorCode::InvalidInput
        | ErrorCode::Unsupported => false,
    }
}

// Why: AI가 오류 원인을 코드로 구분하도록 기존 AppError JSON을 그대로 도구 오류로 돌려준다.
fn to_result<T: Serialize>(result: Result<T, AppError>) -> Result<CallToolResult, ErrorData> {
    Ok(match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(json_text(&value))]),
        Err(e) => CallToolResult::error(vec![ContentBlock::text(json_text(&e))]),
    })
}

impl SpecTools {
    pub fn new(deps: ToolDeps) -> Self {
        Self::with_scope(deps, Scope::Full)
    }

    pub fn with_scope(deps: ToolDeps, scope: Scope) -> Self {
        Self { deps, scope }
    }

    // Why: 도구 목록·실행·조회가 모두 이 라우터를 거친다. 라우터에 없는 도구는 목록에 없고 실행하면 JSON-RPC 오류가 된다.
    fn router(&self) -> ToolRouter<Self> {
        let mut router = Self::tool_router();
        if self.scope == Scope::Read {
            router.map.retain(|name, _| READ_TOOLS.contains(&name.as_ref()));
        }
        router
    }

    async fn read<T, F>(&self, f: F) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&ProjectCtx) -> Result<T, AppError> + Send + 'static,
        T: Serialize + Send + 'static,
    {
        self.run(f, |_| None, false).await
    }

    async fn write<T, F, P>(&self, f: F, changed: P) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&ProjectCtx) -> Result<T, AppError> + Send + 'static,
        T: Serialize + Send + 'static,
        P: FnOnce(&T) -> Option<Vec<String>> + Send + 'static,
    {
        self.run(f, changed, true).await
    }

    /// 열린 프로젝트가 서버에 연결된 프로젝트면 그 폴더.
    async fn linked_root(&self) -> Option<std::path::PathBuf> {
        let root = self.deps.project.0.lock().await.as_ref().map(|ctx| ctx.root().to_path_buf())?;
        matches!(read_link(&root), Ok(Some(_)) | Err(_)).then_some(root)
    }

    // Why: 연결이 끊겨 도구 실행이 취소되어도 파일 작업이 끝날 때까지 잠금을 쥐고, 바뀐 뒤에는 화면에 알리도록 별도 작업으로 실행한다.
    async fn run<T, F, P>(&self, f: F, changed: P, writes: bool) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&ProjectCtx) -> Result<T, AppError> + Send + 'static,
        T: Serialize + Send + 'static,
        P: FnOnce(&T) -> Option<Vec<String>> + Send + 'static,
    {
        // Why: 연결된 프로젝트의 파일을 도구가 바꾸면 서버 상태와 갈라진다. 바꾸기 전에 거부하므로 화면에 알리지 않는다.
        if writes && let Some(root) = self.linked_root().await {
            return to_result::<()>(sync::reject_tool_write(&root));
        }
        let project = self.deps.project.clone();
        let notify = self.deps.notify.clone();
        let task = tauri::async_runtime::spawn(async move {
            let result = with_project(&project, f).await;
            let paths = match &result {
                Ok(value) => changed(value),
                // Why: 일부만 바꾼 채 실패했을 수 있다(예: 폴더를 지운 뒤 설정 저장 실패). 무엇이 바뀌었는지 모르므로 화면이 전체를 다시 읽게 한다.
                Err(e) if writes && !fails_before_change(e.code) => Some(Vec::new()),
                Err(_) => None,
            };
            if let Some(paths) = paths {
                notify(paths);
            }
            result
        });
        let result = task.await.unwrap_or_else(|e| Err(AppError::new(ErrorCode::Io, e.to_string())));
        to_result(result)
    }
}

#[tool_router]
impl SpecTools {
    #[tool(
        description = "List all folders and documents as a tree. Each node has kind, name, path, prefix (folders), id and title (documents), metaError, and children.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_docs(&self) -> Result<CallToolResult, ErrorData> {
        self.read(docs::get_tree).await
    }

    #[tool(
        description = "Read a document. Returns path, meta (properties, or null when the front matter is invalid), body (Markdown), metaError, and hash.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn read_doc(&self, Parameters(args): Parameters<PathArgs>) -> Result<CallToolResult, ErrorData> {
        self.read(move |ctx| docs::read_doc(ctx, &args.path)).await
    }

    #[tool(
        description = "Search titles, ids, and bodies (case-insensitive substring). Returns documents in tree order with matching body lines (line numbers are 1-based in the body from read_doc).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn search_docs(&self, Parameters(args): Parameters<SearchArgs>) -> Result<CallToolResult, ErrorData> {
        let limit = args.limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(MAX_SEARCH_LIMIT);
        self.read(move |ctx| docs::search(ctx, &args.query, limit)).await
    }

    #[tool(
        description = "List documents changed since the last record (changedDocs) and whether any file changed (hasChanges).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_status(&self) -> Result<CallToolResult, ErrorData> {
        // Why: 연결된 프로젝트의 기록 상태 출처는 서버다(화면 get_status와 같은 값).
        if let Some(root) = self.linked_root().await {
            let result = match sync::active_for(&root) {
                Some(manager) => manager.get_status().await,
                None => Err(sync::offline_error()),
            };
            return to_result(result);
        }
        self.read(record::get_status).await
    }

    #[tool(
        description = "Create a folder. Returns the new folder node. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_folder(&self, Parameters(args): Parameters<CreateFolderArgs>) -> Result<CallToolResult, ErrorData> {
        if let Err(e) = check_planning([("name", args.name.as_str())]) {
            return to_result::<()>(Err(e));
        }
        self.write(move |ctx| docs::create_folder(ctx, &args.parent_path, &args.name, &args.prefix), |node| {
            Some(vec![node.path.clone()])
        })
        .await
    }

    #[tool(
        description = "Create an empty document with a new id. Returns path and meta. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_doc(&self, Parameters(args): Parameters<CreateDocArgs>) -> Result<CallToolResult, ErrorData> {
        if let Err(e) = check_planning([("title", args.title.as_str())]) {
            return to_result::<()>(Err(e));
        }
        self.write(move |ctx| docs::create_doc(ctx, &args.folder_path, &args.title), |doc| Some(vec![doc.path.clone()])).await
    }

    #[tool(
        description = "Replace the body and the properties status, version, features, related, and qa of a document. id and title do not change. If the file changed after read_doc, returns error CONFLICT: read the document again and retry. Returns the new hash and written (false when nothing changed). Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn update_doc(&self, Parameters(args): Parameters<UpdateDocArgs>) -> Result<CallToolResult, ErrorData> {
        let path = args.path.clone();
        let meta = DocMeta::from(args.meta);
        if let Err(e) = check_doc(&args.body, &EditableMeta::from(&meta)) {
            return to_result::<()>(Err(e));
        }
        self.write(move |ctx| docs::write_doc(ctx, &args.path, &meta, &args.body, &args.base_hash), move |r| {
            r.written.then(|| vec![path])
        })
        .await
    }

    #[tool(
        description = "Rename a document or folder. A document keeps its id and gets the new name as its title. Returns the new path. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn rename_entry(&self, Parameters(args): Parameters<RenameArgs>) -> Result<CallToolResult, ErrorData> {
        if let Err(e) = check_planning([("newName", args.new_name.as_str())]) {
            return to_result::<()>(Err(e));
        }
        let old = args.path.clone();
        self.write(move |ctx| docs::rename_entry(ctx, &args.path, &args.new_name), move |new| Some(vec![old, new.clone()])).await
    }

    #[tool(
        description = "Move a document into another folder. The document keeps its id. Returns the new path.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn move_doc(&self, Parameters(args): Parameters<MoveArgs>) -> Result<CallToolResult, ErrorData> {
        let old = args.path.clone();
        self.write(move |ctx| docs::move_doc(ctx, &args.path, &args.target_folder_path), move |new| {
            Some(vec![old, new.clone()])
        })
        .await
    }

    #[tool(
        description = "Delete a document, or a folder that contains only documents. A deleted document that was never recorded cannot be restored.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_entry(&self, Parameters(args): Parameters<PathArgs>) -> Result<CallToolResult, ErrorData> {
        let path = args.path.clone();
        self.write(move |ctx| docs::delete_entry(ctx, &args.path), move |_| Some(vec![path])).await
    }

    #[tool(
        description = "Record all current changes in the project history (a local Git commit) with a reason. The author comes from the app settings. Returns commitId and fileCount. Planning content only. PR or issue numbers, PR/issue/commit links, and commit hashes are refused with INVALID_INPUT.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn record_changes(&self, Parameters(args): Parameters<RecordArgs>) -> Result<CallToolResult, ErrorData> {
        if let Err(e) = check_planning([("reason", args.reason.as_str())]) {
            return to_result::<()>(Err(e));
        }
        let sources = self.deps.sources.clone();
        self.write(move |ctx| record_with_author(ctx, &sources, &args.reason), |_| Some(Vec::new())).await
    }
}

#[tool_handler(
    router = self.router(),
    name = "spec-app",
    instructions = "Planning documents of the project that is open in the spec-app desktop app. \
        Paths are relative to the docs folder, use '/', and '' means the docs folder itself. \
        Call read_doc before update_doc and pass its hash as baseHash. \
        Documents are planning documents. Write planning content only: goals, user scenarios, rules, screens, and policies. \
        Do not write development details such as code, file paths, function or API names, PR or issue numbers, \
        links to PRs, issues, or commits, or commit hashes. \
        Saves that contain PR or issue numbers, such links, or commit hashes are refused with INVALID_INPUT. \
        Changes are saved to files at once; call record_changes to record them in the project history. \
        Tool errors are JSON with code and message."
)]
impl ServerHandler for SpecTools {}
