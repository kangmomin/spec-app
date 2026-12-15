fn main() {
    // Why: sqlx::migrate!()는 SQL 파일을 바이너리에 넣으므로, 파일이 바뀌면 다시 빌드해야 한다.
    println!("cargo:rerun-if-changed=migrations");
}
