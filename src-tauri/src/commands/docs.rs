use spec_core::docs::{self, CreatedDoc, DocFile, DocMeta, TreeNode, WriteResult};
use spec_core::{AppError, ErrorCode};
use tauri::{AppHandle, State};

use super::sync::linked_manager;
use super::{ProjectState, with_project};
use crate::sync::{self, TreeOp, TreeOpOutput};

fn unexpected() -> AppError {
    AppError::new(ErrorCode::Io, "서버 응답을 읽을 수 없습니다")
}

// Why: 연결된 프로젝트의 트리 조작은 서버가 하고, 반환 head까지 로컬을 맞춘 뒤 돌아온다. 연결 안 된 프로젝트는 지금과 같다.
async fn server_op(app: &AppHandle, state: &ProjectState, op: TreeOp) -> Result<Option<TreeOpOutput>, AppError> {
    match linked_manager(app, state).await? {
        Some(manager) => manager.tree_op(op).await.map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
pub async fn get_tree(state: State<'_, ProjectState>) -> Result<Vec<TreeNode>, AppError> {
    with_project(&state, docs::get_tree).await
}

#[tauri::command]
pub async fn create_folder(
    app: AppHandle,
    state: State<'_, ProjectState>,
    parent_path: String,
    name: String,
    prefix: String,
) -> Result<TreeNode, AppError> {
    let op = TreeOp::CreateFolder { parent_path: parent_path.clone(), name: name.clone(), prefix: prefix.clone() };
    match server_op(&app, &state, op).await? {
        Some(TreeOpOutput::Folder(node)) => Ok(node),
        Some(_) => Err(unexpected()),
        None => with_project(&state, move |ctx| docs::create_folder(ctx, &parent_path, &name, &prefix)).await,
    }
}

#[tauri::command]
pub async fn create_doc(
    app: AppHandle,
    state: State<'_, ProjectState>,
    folder_path: String,
    title: String,
) -> Result<CreatedDoc, AppError> {
    let op = TreeOp::CreateDoc { folder_path: folder_path.clone(), title: title.clone() };
    match server_op(&app, &state, op).await? {
        Some(TreeOpOutput::Doc(doc)) => Ok(doc),
        Some(_) => Err(unexpected()),
        None => with_project(&state, move |ctx| docs::create_doc(ctx, &folder_path, &title)).await,
    }
}

#[tauri::command]
pub async fn read_doc(state: State<'_, ProjectState>, path: String) -> Result<DocFile, AppError> {
    with_project(&state, move |ctx| docs::read_doc(ctx, &path)).await
}

#[tauri::command]
pub async fn write_doc(
    state: State<'_, ProjectState>,
    path: String,
    meta: DocMeta,
    body: String,
    base_hash: String,
) -> Result<WriteResult, AppError> {
    with_project(&state, move |ctx| {
        // Why: 연결된 프로젝트의 문서 내용은 공동 편집기(Y)만 바꾼다. 파일을 직접 쓰면 서버 상태와 갈라진다.
        sync::reject_local_write(ctx.root())?;
        docs::write_doc(ctx, &path, &meta, &body, &base_hash)
    })
    .await
}

#[tauri::command]
pub async fn rename_entry(app: AppHandle, state: State<'_, ProjectState>, path: String, new_name: String) -> Result<String, AppError> {
    let op = TreeOp::Rename { path: path.clone(), new_name: new_name.clone() };
    match server_op(&app, &state, op).await? {
        Some(TreeOpOutput::Path(path)) => Ok(path),
        Some(_) => Err(unexpected()),
        None => with_project(&state, move |ctx| docs::rename_entry(ctx, &path, &new_name)).await,
    }
}

#[tauri::command]
pub async fn move_doc(
    app: AppHandle,
    state: State<'_, ProjectState>,
    path: String,
    target_folder_path: String,
) -> Result<String, AppError> {
    let op = TreeOp::Move { path: path.clone(), target_folder_path: target_folder_path.clone() };
    match server_op(&app, &state, op).await? {
        Some(TreeOpOutput::Path(path)) => Ok(path),
        Some(_) => Err(unexpected()),
        None => with_project(&state, move |ctx| docs::move_doc(ctx, &path, &target_folder_path)).await,
    }
}

#[tauri::command]
pub async fn delete_entry(app: AppHandle, state: State<'_, ProjectState>, path: String) -> Result<(), AppError> {
    match server_op(&app, &state, TreeOp::Delete { path: path.clone() }).await? {
        Some(_) => Ok(()),
        None => with_project(&state, move |ctx| docs::delete_entry(ctx, &path)).await,
    }
}
