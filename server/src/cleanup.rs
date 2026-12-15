use std::time::Duration;

use sqlx::PgPool;
use tokio::task::JoinHandle;

pub const INTERVAL: Duration = Duration::from_secs(600);

pub async fn delete_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let sessions = sqlx::query("DELETE FROM sessions WHERE expires_at <= now()")
        .execute(pool)
        .await?
        .rows_affected();
    let codes = sqlx::query("DELETE FROM app_codes WHERE expires_at <= now()")
        .execute(pool)
        .await?
        .rows_affected();
    Ok(sessions + codes)
}

pub fn spawn(pool: PgPool) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(err) = delete_expired(&pool).await {
                eprintln!("만료 행 정리 실패: {err}");
            }
        }
    })
}
