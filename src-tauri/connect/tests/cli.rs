use std::process::{Command, Output, Stdio};

fn run_with(value: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_spec-app-connect"));
    command.env_remove(spec_app_connect::ENV_VAR).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(value) = value {
        command.env(spec_app_connect::ENV_VAR, value);
    }
    command.output().unwrap()
}

#[test]
fn connect_without_env_var_exits_with_error_and_no_stdout() {
    for value in [None, Some(""), Some("   ")] {
        let out = run_with(value);

        assert!(!out.status.success(), "{value:?}");
        assert!(out.stdout.is_empty(), "{value:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("SPEC_APP_CONNECT"), "{value:?}");
    }
}

#[test]
fn connect_with_broken_connection_string_exits_without_echoing_it() {
    let secret = "specapp1.SECRETxVALUExTHATxMUSTxNOTxLEAK";

    let out = run_with(Some(secret));

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(stderr.contains("연결 문자열"), "{stderr}");
    assert!(!stderr.contains("SECRETxVALUE"), "{stderr}");
}
