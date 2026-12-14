use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use spec_app_connect::{Client, ENV_VAR, run};
use spec_remote_proto::{ConnectionInfo, Network};
use tokio::io::BufReader;

// Why: stdout에는 MCP 메시지만 쓴다. 안내와 오류는 stderr에 쓰고, 연결 문자열은 어디에도 쓰지 않는다.
fn main() -> ExitCode {
    let value = std::env::var(ENV_VAR).unwrap_or_default();
    if value.trim().is_empty() {
        eprintln!("spec-app-connect: 환경 변수 {ENV_VAR}에 앱에서 만든 연결 문자열을 넣으세요");
        return ExitCode::from(2);
    }
    let info = match ConnectionInfo::decode(&value) {
        Ok(info) => info,
        Err(e) => {
            eprintln!("spec-app-connect: {e}");
            return ExitCode::from(2);
        }
    };
    drop(value);
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("spec-app-connect: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let endpoint = match (Network::N0 { relay: None }).builder().bind().await {
            Ok(endpoint) => endpoint,
            Err(e) => {
                eprintln!("spec-app-connect: 네트워크를 시작할 수 없습니다: {e}");
                return ExitCode::FAILURE;
            }
        };
        let client = Arc::new(Client::new(endpoint.clone(), info, None));
        let result = run(client, BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await;
        // Why: 앱이 연결 종료를 바로 알게 닫는다. 네트워크가 멈춰 있어도 프로그램 종료를 오래 막지 않는다.
        let _ = tokio::time::timeout(Duration::from_secs(3), endpoint.close()).await;
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("spec-app-connect: {e}");
                ExitCode::FAILURE
            }
        }
    })
}
