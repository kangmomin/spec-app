use spec_core::AppError;
use spec_core::docs::{self, CreatedDoc, DocFile, DocMeta, TreeNode, WriteResult};
use tauri::State;

use super::{ProjectState, with_project};

#[tauri::command]
pub async fn get_tree(state: State<'_, ProjectState>) -> Result<Vec<TreeNode>, AppError> {
    with_project(&state, docs::get_tree).await
}

#[tauri::command]
pub async fn create_folder(
    state: State<'_, ProjectState>,
    parent_path: String,
    name: String,
    prefix: String,
) -> Result<TreeNode, AppError> {
    with_project(&state, move |ctx| docs::create_folder(ctx, &parent_path, &name, &prefix)).await
}

#[tauri::command]
pub async fn create_doc(state: State<'_, ProjectState>, folder_path: String, title: String) -> Result<CreatedDoc, AppError> {
    with_project(&state, move |ctx| docs::create_doc(ctx, &folder_path, &title)).await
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
    with_project(&state, move |ctx| docs::write_doc(ctx, &path, &meta, &body, &base_hash)).await
}

#[tauri::command]
pub async fn rename_entry(state: State<'_, ProjectState>, path: String, new_name: String) -> Result<String, AppError> {
    with_project(&state, move |ctx| docs::rename_entry(ctx, &path, &new_name)).await
}

#[tauri::command]
pub async fn move_doc(state: State<'_, ProjectState>, path: String, target_folder_path: String) -> Result<String, AppError> {
    with_project(&state, move |ctx| docs::move_doc(ctx, &path, &target_folder_path)).await
}

#[tauri::command]
pub async fn delete_entry(state: State<'_, ProjectState>, path: String) -> Result<(), AppError> {
    with_project(&state, move |ctx| docs::delete_entry(ctx, &path)).await
}
