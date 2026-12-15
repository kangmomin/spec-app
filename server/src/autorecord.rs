//! 유휴 문서 자동 기록 주기 작업.

use tokio::task::JoinHandle;

use crate::AppState;

/// 자동 기록 주기 작업을 띄운다. 아직 아무것도 하지 않는다.
pub fn spawn(_state: AppState) -> JoinHandle<()> {
    tokio::spawn(async {})
}
