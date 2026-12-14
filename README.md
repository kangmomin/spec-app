# spec-app

기획 문서를 편집하고 변경을 기록하는 Windows 데스크톱 앱입니다 (임시 이름).

- 문서 원본: Markdown + YAML front matter
- 변경 기록: 내장 Git
- 기술: Tauri v2, React, TypeScript

## 개발

```sh
npm install
npm run tauri dev
```

## 자동 업데이트

- 릴리즈 빌드는 시작할 때 GitHub Release의 `latest.json`으로 새 버전을 확인합니다 (최대 5초).
- 새 버전이 있으면 묻지 않고 내려받아 설치합니다. 설치 프로그램이 앱을 끝내고 새 버전을 설치한 다음 앱을 다시 시작합니다.
- 확인에 실패하면 (오프라인 등) 그대로 앱을 시작합니다. 설치에 실패하면 알림을 표시하고 다음 시작 때 다시 시도합니다.
- 디버그 빌드 (`npm run tauri dev`, E2E)와 환경 변수 `SPEC_APP_NO_UPDATE`가 있는 실행에서는 확인하지 않습니다.
- 앱은 1개만 실행됩니다. 다시 실행하면 열린 창이 앞으로 옵니다.

## 릴리즈 방법

`v*` tag를 push 하면 `.github/workflows/release.yml`이 테스트를 실행하고 Windows 설치 파일 (NSIS)을 만들어 GitHub Release에 올립니다. 결과물은 `spec-app_{버전}_x64-setup.exe`, `.sig`, `latest.json`입니다.

1. 두 파일의 버전을 같은 값으로 올립니다. 다르면 workflow가 실패합니다.
   - `package.json`의 `version`: 앱 버전의 정본입니다. `src-tauri/tauri.conf.json`이 이 값을 읽습니다.
   - `src-tauri/Cargo.toml`의 `[package]` `version`
   - `npm version 0.2.0 --no-git-tag-version`과 `cargo check --manifest-path src-tauri/Cargo.toml`을 실행하면 lock 파일도 함께 바뀝니다.
2. 변경을 `main`에 merge 합니다.
3. tag를 만들고 push 합니다.

   ```sh
   git tag v0.2.0 && git push origin v0.2.0
   ```

### 준비 (처음 한 번)

저장소 secret 2개가 필요합니다.

- `TAURI_SIGNING_PRIVATE_KEY`: 업데이트 서명 비밀 키
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: 비밀 키의 비밀번호

공개 키는 `src-tauri/tauri.conf.json`의 `plugins.updater.pubkey`에 있습니다.

### 주의

- 비밀 키와 비밀번호는 저장소 밖에 보관하고 백업하십시오. 비밀 키를 잃으면 이미 설치된 앱에 업데이트를 보낼 수 없습니다. 사용자가 새 설치 파일을 직접 받아야 합니다.
- 코드 서명 인증서가 없어서 설치 파일을 처음 실행하면 Windows SmartScreen 경고가 나올 수 있습니다.
