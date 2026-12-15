//! 로컬 Y → `.md`: 서버 기록과 같은 함수(`render_doc`)와 같은 입력을 쓴다.

use spec_core::{AppError, ErrorCode};

/// `render_doc(base, Y meta, to_markdown(Y body))`.
pub fn render_from_state(_base: &[u8], _state: &[u8]) -> Result<Vec<u8>, AppError> {
    Err(AppError::new(ErrorCode::Io, "아직 만들 수 없습니다"))
}
