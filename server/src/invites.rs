//! 초대 적용: `subject_email = 내 이메일(소문자)`인 tuple을 user tuple로 바꾼다
//! (같은 대상에 이미 있으면 높은 관계 유지). 로그인 upsert 트랜잭션과 `GET /api/projects` 시작에서 같은 SQL을 부른다.
//!
//! Phase 6.1(Red) 스텁. 구현은 Phase 6.2.

use sqlx::PgConnection;

/// 바꾼 tuple 수를 돌려준다.
pub async fn apply_invites(
    _conn: &mut PgConnection,
    _user_id: i64,
    _email: &str,
) -> Result<u64, sqlx::Error> {
    todo!("Phase 6.2: 초대 적용")
}
