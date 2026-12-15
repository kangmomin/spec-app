use std::time::Duration;

use sqlx::PgPool;
use tokio::task::JoinHandle;

pub const INTERVAL: Duration = Duration::from_secs(600);

pub async fn delete_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let _ = pool;
    todo!()
}

pub fn spawn(pool: PgPool) -> JoinHandle<()> {
    let _ = pool;
    todo!()
}
