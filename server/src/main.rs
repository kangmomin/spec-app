use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    spec_app_server::run().await
}
