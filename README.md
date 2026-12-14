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

## AI 연결 (MCP)

Claude Code 같은 AI 도구가 앱에서 연 프로젝트의 문서를 읽고, 찾고, 만들고, 고치고, 변경을 기록할 수 있습니다.

- 켜는 방법: 앱의 `설정` > `AI 연결 (MCP)`에서 `AI 연결 사용`을 켭니다. 처음에는 꺼져 있습니다. 켜 두면 다음에 앱을 시작할 때도 켭니다.
- 주소: `http://127.0.0.1:47600/mcp` (기본 포트 47600). 다른 프로그램이 그 포트를 쓰고 있으면 설정 화면에 오류가 나옵니다. 다른 포트(1024~65535)를 입력하고 `적용`을 누릅니다.
- 앱이 실행 중이고 프로젝트를 연 상태에서만 동작합니다. 프로젝트를 열지 않았으면 도구가 `NOT_A_PROJECT` 오류를 돌려줍니다.
- AI가 바꾼 문서는 앱 화면이 바로 다시 읽습니다. 열린 문서에 저장하지 않은 입력이 있으면 다시 읽지 않고, 다음 저장 때 충돌 대화 상자가 나옵니다.

Claude Code에 등록하는 명령입니다. 설정 화면에 현재 주소로 된 명령과 설정 JSON이 있습니다 (`복사` 버튼).

```sh
claude mcp add --transport http spec-app http://127.0.0.1:47600/mcp
```

| 도구 | 설명 |
|------|------|
| `list_docs` | 폴더와 문서의 트리를 돌려줍니다 |
| `read_doc` | 문서의 본문, 속성, `hash`를 읽습니다 |
| `search_docs` | 제목, 문서 ID, 본문에서 글자를 찾습니다 (대소문자 구분 없음) |
| `get_status` | 마지막 기록 뒤에 바뀐 문서를 돌려줍니다 |
| `create_folder` | 폴더를 만듭니다 (문서 ID 접두어 지정) |
| `create_doc` | 새 문서 ID로 빈 문서를 만듭니다 |
| `update_doc` | 본문과 속성을 바꿉니다. `read_doc` 뒤에 파일이 바뀌었으면 `CONFLICT`를 돌려줍니다 |
| `rename_entry` | 문서나 폴더의 이름을 바꿉니다 |
| `move_doc` | 문서를 다른 폴더로 옮깁니다 |
| `delete_entry` | 문서나, 문서만 있는 폴더를 삭제합니다 |
| `record_changes` | 사유를 붙여 변경을 기록합니다 (로컬 Git commit, 작성자는 앱 설정의 값) |

### 보안 주의

- 연결 키가 없습니다. 켜 두는 동안 이 PC의 다른 프로그램이 문서를 읽고, 바꾸고, 삭제하고, 변경을 기록할 수 있습니다. 쓰지 않을 때는 끄십시오.
- 서버는 `127.0.0.1`에서만 요청을 받습니다. 다른 PC에서는 연결할 수 없습니다.
- 웹 브라우저에서 온 요청 (`Origin` 헤더 있음)과, Host가 이 PC의 주소 (`127.0.0.1`, `localhost`)가 아닌 요청은 거부합니다.
- 기록하지 않은 문서를 삭제하면 되살릴 수 없습니다. 기록한 문서는 Git 이력에서 되살릴 수 있습니다.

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
