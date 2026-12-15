//! 서버 쓰기 작업 폴더(`{DATA_DIR}/work/{id}`)와 쓰기 순서(트리 조작·기록 공통).

use std::path::Path;

use sqlx::PgPool;

/// 쓰기 순서 중간의 실패를 흉내 내는 지점(통합 테스트 전용, `Config::fault_point`).
/// "멈춘 것처럼"은 정리(ROLLBACK 뒤 되돌림, 표시 파일 삭제)를 하지 않고 요청을 실패로 끝낸다는 뜻이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    /// git commit 직후 멈춘 것처럼 끝낸다.
    AfterGitCommit,
    /// 크기 계산이 `Err`를 돌려준다(일반 실패 경로를 탄다).
    SizeCheckError,
    /// DB COMMIT 직전에 멈춘 것처럼 끝낸다.
    BeforeDbCommit,
    /// QUOTA 되돌림 중(ROLLBACK 뒤, main 되돌리기 전)에 멈춘 것처럼 끝낸다.
    DuringQuotaRollback,
    /// DB COMMIT 뒤, 표시 파일 삭제 전에 멈춘 것처럼 끝낸다.
    AfterDbCommit,
}

/// 서버 시작 때 `projects/*.git/spec-op.json` 표시 파일을 모두 복구 검사한다. 아직 아무것도 하지 않는다.
pub async fn recover_markers(_pool: &PgPool, _data_dir: &Path) -> std::io::Result<()> {
    Ok(())
}
