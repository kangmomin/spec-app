//! 초대 적용: `subject_email = 내 이메일(소문자)`인 tuple을 user tuple로 바꾼다
//! (같은 대상에 이미 있으면 높은 관계 유지). 로그인 upsert 트랜잭션과 `GET /api/projects` 시작에서 같은 SQL을 부른다.

use sqlx::PgConnection;

const APPLY_SQL: &str = "\
    WITH moved AS ( \
      DELETE FROM tuples WHERE subject_email = $2 \
      RETURNING project_id, object_type, object_path, relation \
    ) \
    INSERT INTO tuples (project_id, object_type, object_path, relation, subject_user_id) \
    SELECT project_id, object_type, object_path, relation, $1 FROM moved \
    ON CONFLICT (project_id, object_type, object_path, subject_user_id) \
      WHERE subject_user_id IS NOT NULL \
    DO UPDATE SET relation = CASE \
      WHEN (CASE EXCLUDED.relation WHEN 'owner' THEN 4 WHEN 'admin' THEN 3 WHEN 'editor' THEN 2 ELSE 1 END) \
         > (CASE tuples.relation WHEN 'owner' THEN 4 WHEN 'admin' THEN 3 WHEN 'editor' THEN 2 ELSE 1 END) \
      THEN EXCLUDED.relation ELSE tuples.relation END";

/// 바꾼 tuple 수를 돌려준다.
pub async fn apply_invites(
    conn: &mut PgConnection,
    user_id: i64,
    email: &str,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(APPLY_SQL)
        .bind(user_id)
        .bind(email.trim().to_lowercase())
        .execute(conn)
        .await?;
    Ok(done.rows_affected())
}
