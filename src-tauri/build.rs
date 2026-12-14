fn main() {
    // Why: tauri.conf.json의 version은 package.json을 가리킨다. tauri-build는 그 파일을 감시하지 않아서 버전만 바꾸면 다시 빌드하지 않는다.
    println!("cargo:rerun-if-changed=../package.json");
    tauri_build::build()
}
