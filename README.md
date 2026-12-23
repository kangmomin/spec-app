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

## 최근 프로젝트

- 프로젝트를 만들거나 열면 그 폴더를 최근 목록에 저장합니다. 최대 10개입니다.
- 앱을 시작하면 마지막에 연 프로젝트를 바로 엽니다. 그 폴더를 열 수 없거나 (삭제, 이동, 드라이브 없음) 5초 안에 열지 못하면 시작 화면을 보여 줍니다. 다른 프로젝트를 대신 열지 않습니다.
- 시작 화면의 `최근 프로젝트`에서 항목을 누르면 엽니다. 프로젝트가 열려 있을 때는 사이드바 위쪽의 프로젝트 이름 메뉴에 있습니다 (5개까지).
- 시작 화면의 `목록에서 제거` (× 버튼)는 목록에서만 지웁니다. 폴더와 파일은 그대로입니다. 열 수 없는 폴더도 자동으로 지우지 않습니다.
- 목록은 앱 설정 폴더의 `recent.json`에 있습니다. 내용은 폴더 경로, 프로젝트 이름, 직접 만들거나 연 시각입니다.
- `AI 연결` 또는 `원격 연결`을 켜 두었으면, 앱을 시작하는 것만으로 마지막 프로젝트의 문서에 접근할 수 있습니다. `AI 연결`은 이 PC의 다른 프로그램도 접근할 수 있습니다 (아래 `보안 주의`).

## 서버 계정

앱과 웹에서 Google 계정으로 협업 서버에 로그인합니다. 지금은 로그인과 계정 확인만 됩니다. 프로젝트 공유와 권한은 다음 버전에서 추가합니다.

- 앱: `설정` > `서버 계정`에서 `Google로 로그인`을 누릅니다. 브라우저가 열립니다. 로그인을 마치면 앱으로 돌아오고 계정 이메일이 보입니다.
- 브라우저가 앱으로 돌아오지 못하면 10분 뒤에 로그인을 끝냅니다. 그 전에 끝내려면 `취소`를 누릅니다.
- 로그인 정보(토큰)는 Windows 자격 증명 관리자에 저장합니다. 파일에 저장하지 않습니다. 앱 설정 폴더의 `account.json`에는 서버 주소와 마지막으로 확인한 이메일·이름만 있습니다.
- `로그아웃`을 누르면 서버의 세션을 끝내고 이 PC의 토큰을 지웁니다. 서버에 연결할 수 없어도 이 PC의 토큰은 지웁니다.
- 서버 주소는 `서버 주소`에서 바꿀 수 있습니다. `https://` 주소만 받습니다. 주소를 바꾸면 그 전 서버에서 로그아웃합니다.
- 웹: 서버 주소를 브라우저로 열고 `Google로 로그인`을 누릅니다.

## 서버 (Railway)

서버 코드는 `server/`(Rust, axum, PostgreSQL), 웹 화면은 `web/`에 있습니다. 앱 빌드와 따로 빌드합니다.

### 로컬 실행

```sh
docker build -t spec-app-server .
docker run --rm -p 8080:8080 --env-file .env -e DATA_DIR=/data -v spec-data:/data spec-app-server
```

테스트: `TEST_DATABASE_URL=postgres://… cargo test --manifest-path server/Cargo.toml -- --include-ignored` (`--include-ignored`를 빼면 DB가 필요한 테스트를 건너뜁니다).

### 환경 변수

| 이름 | 필수 | 내용 |
|------|------|------|
| `DATABASE_URL` | 예 | PostgreSQL 연결 주소. Railway에서는 PostgreSQL 서비스의 변수를 참조합니다 |
| `GOOGLE_CLIENT_ID` | 예 | Google OAuth 클라이언트 ID |
| `GOOGLE_CLIENT_SECRET` | 예 | Google OAuth 클라이언트 비밀번호. 저장소와 로그에 쓰지 않습니다 |
| `DATA_DIR` | 예 | 올린 프로젝트(Git 저장소)를 두는 폴더. Railway에서는 volume을 `/data`에 붙이고 `/data`로 둡니다. 시작할 때 쓰기를 시험합니다 |
| `PUBLIC_URL` | 예 | 서버의 공개 주소 (예: `https://<도메인>`). 쿠키와 Google 리디렉션 주소의 기준입니다 |
| `PORT` | 아니요 | 기본 8080. Railway가 자동으로 넣습니다 |
| `WEB_DIR` | 아니요 | 웹 정적 파일 폴더. Docker 이미지에서는 `/app/web` |
| `IP_HEADER` | 아니요 | 클라이언트 IP를 담은 헤더 이름 (프록시가 넣는 헤더) |
| `TRUST_PROXY_HOPS` | 아니요 | `X-Forwarded-For`에서 믿을 프록시 수. `IP_HEADER`가 있으면 쓰지 않습니다 |
| `AUTH_RATE_LIMIT`, `API_RATE_LIMIT` | 아니요 | IP별 1분 요청 수 상한. 기본 30, 300 |
| `PROJECT_LIMIT`, `PROJECT_MAX_BYTES`, `DOC_MAX_BYTES`, `OBJECT_MAX_BYTES` | 아니요 | 계정별 프로젝트 수와 크기 상한. 자세한 내용은 [`server/README.md`](server/README.md) |

### Google OAuth 등록

1. Google Cloud Console에서 OAuth 클라이언트(웹 애플리케이션)를 만듭니다.
2. 승인된 리디렉션 URI에 `https://<도메인>/auth/google/callback`을 넣습니다. 로컬 확인에는 `http://localhost:8080/auth/google/callback`도 넣습니다.
3. 동의 화면이 "테스트" 상태이면 테스트 사용자로 등록한 계정만 로그인할 수 있습니다.

### 배포 순서

1. Railway 프로젝트에 PostgreSQL을 추가합니다.
2. 이 저장소로 서비스를 만듭니다. `railway.json`이 Dockerfile 빌드와 `/healthz` 확인을 정합니다. 서비스에 volume을 붙이고 mount 경로를 `/data`로 둡니다.
3. 위 환경 변수를 넣고 공개 도메인을 만듭니다.
4. 배포 뒤 `https://<도메인>/healthz`가 `ok`를 돌려주는지 확인합니다.

서버는 시작할 때 DB 마이그레이션을 실행합니다. 실패하면 시작하지 않습니다.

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

### 기획 내용만 쓰기

AI 도구에게 기획 내용만 쓰라고 알립니다. 코드, 파일 경로, PR 번호 같은 개발 내용은 쓰지 않게 합니다.
이 규칙은 앱 MCP, 원격 연결, 서버 MCP (`/mcp/{projectId}`)에 모두 같습니다.

AI 도구가 아래 내용을 쓰면 저장하지 않고 `INVALID_INPUT` 오류를 돌려줍니다. 오류에는 어느 필드의 몇 번째 줄인지 나옵니다.

| 막는 내용 | 예 |
|-----------|----|
| PR·이슈 번호 | `#12`, `owner/repo#12`, `PR 3`, `PR-7`, `pull request`, `merge request` |
| PR·커밋·이슈 링크 | `https://github.com/…/pull/4`, `…/issues/…`, `…/commit/…`, `…/merge_requests/…` |
| 커밋 해시 | 숫자와 `a`~`f`가 섞인 7~40자 소문자 단어 (`d03e23b`) |

- 검사하는 입력: `update_doc`의 본문과 속성(`version`, `features`, `related`, `qa`), `create_doc`의 제목, `create_folder`와 `rename_entry`의 이름, `record_changes`의 사유.
- 막지 않는 예: 색상 `#1A73E8`, 문서 안 위치 링크 `…/docs#1`, 숫자만 있는 단어 `5078997`, `related`의 문서 ID (`PR-001`).
- 앱 화면에서 사람이 쓰는 내용은 검사하지 않습니다. 사람이 쓴 `#12`가 본문에 있으면, AI 도구는 그 줄을 지워야 저장할 수 있습니다.

### 보안 주의

- 연결 키가 없습니다. 켜 두는 동안 이 PC의 다른 프로그램이 문서를 읽고, 바꾸고, 삭제하고, 변경을 기록할 수 있습니다. 쓰지 않을 때는 끄십시오.
- 서버는 `127.0.0.1`에서만 요청을 받습니다. 다른 PC에서는 연결할 수 없습니다.
- 웹 브라우저에서 온 요청 (`Origin` 헤더 있음)과, Host가 이 PC의 주소 (`127.0.0.1`, `localhost`)가 아닌 요청은 거부합니다.
- 기록하지 않은 문서를 삭제하면 되살릴 수 없습니다. 기록한 문서는 Git 이력에서 되살릴 수 있습니다.

## 원격 연결

다른 PC의 AI 도구가 이 PC의 앱에 MCP로 연결합니다. 포트 포워딩이 필요 없습니다.

```
[다른 PC] AI 도구 ─ 연결 프로그램 ══ 인터넷 (암호화) ══ [이 PC] spec-app
```

- 두 PC는 먼저 직접 연결을 시도합니다. 직접 연결이 안 되면 중계 서버를 거칩니다. 두 경우 모두 처음부터 끝까지 암호화합니다.
- 다른 PC에는 연결 프로그램이 필요합니다. AI 도구의 MCP 메시지를 앱에 전달합니다. 화면이 없는 터미널 프로그램입니다.

  | 다른 PC | 연결 프로그램 (GitHub Release의 파일) |
  |---------|--------------------------------------|
  | Windows x64 | `spec-app-connect.exe` |
  | Linux x86_64 | `spec-app-connect-linux-x86_64` |
  | Linux ARM64 | `spec-app-connect-linux-aarch64` |

- 위의 `AI 연결 (MCP)`와 별개입니다. `AI 연결 사용`이 꺼져 있어도 동작합니다.

### 켜는 방법

앱의 `설정` > `원격 연결`에서 `원격 연결 사용`을 켭니다. 처음에는 꺼져 있습니다. 켜 두면 다음에 앱을 시작할 때도 켭니다. 상태 문구가 `켜짐 · 연결 n개`이면 연결을 받을 수 있습니다.

### 다른 PC 설정

1. GitHub Release에서 위 표의 연결 프로그램을 내려받아 다른 PC에 둡니다. 설치는 필요 없습니다. Linux는 아래 `Linux (터미널만 있는 PC)`를 보십시오.
2. 이 PC의 앱에서 `설정` > `원격 연결` > `access key 만들기`를 누릅니다. 이름과 권한을 고르고 `만들기`를 누릅니다.
3. 연결 문자열 (`specapp1.`로 시작하는 1줄)을 복사합니다. **연결 문자열은 이때 1번만 보입니다.** 닫은 뒤 다시 필요하면 key를 새로 만듭니다.
4. 다른 PC에서 AI 도구에 등록합니다. 설정 화면에 연결 문자열이 들어간 명령이 있습니다 (`복사` 버튼). 경로는 1번에서 파일을 둔 곳으로 바꿉니다.

   ```sh
   claude mcp add --scope user spec-app-remote --env SPEC_APP_CONNECT=<연결 문자열> -- C:\tools\spec-app-connect.exe
   ```

   JSON으로 설정하는 AI 도구의 예입니다.

   ```json
   {
     "mcpServers": {
       "spec-app-remote": {
         "command": "C:\\tools\\spec-app-connect.exe",
         "env": { "SPEC_APP_CONNECT": "<연결 문자열>" }
       }
     }
   }
   ```

#### Linux (터미널만 있는 PC)

연결 프로그램은 정적 파일 1개입니다. 패키지를 설치하지 않습니다. 화면 (GUI)이 필요 없습니다.

1. 이 PC의 앱에서 access key를 만들고 연결 문자열을 복사합니다 (위의 2~3번).
2. 다른 PC에서 내려받고, 파일이 맞는지 확인하고, 실행 권한을 줍니다. `uname -m`이 CPU에 맞는 파일 이름을 고릅니다 (`x86_64` 또는 `aarch64`).

   ```sh
   F=spec-app-connect-linux-$(uname -m)
   mkdir -p ~/.local/bin
   (
     cd ~/.local/bin &&
     curl -fLO "https://github.com/kangmomin/spec-app/releases/latest/download/$F" &&
     curl -fLO "https://github.com/kangmomin/spec-app/releases/latest/download/$F.sha256" &&
     sha256sum -c "$F.sha256" &&
     chmod +x "$F"
   )
   ```

3. AI 도구에 등록합니다. 경로는 전체 경로로 씁니다.

   ```sh
   claude mcp add --scope user spec-app-remote --env SPEC_APP_CONNECT=<연결 문자열> -- "$HOME/.local/bin/$F"
   ```

- Linux용 파일은 `v0.2.1`부터 있습니다.
- 방화벽이 나가는 UDP를 막으면 직접 연결이 안 됩니다. 이때는 중계 서버 (HTTPS)를 거칩니다.

#### 공통

- `--scope user`는 그 PC의 모든 폴더에서 이 연결을 쓰게 합니다. 빼면 명령을 실행한 폴더에서만 쓸 수 있습니다.
- 연결 프로그램은 연결 문자열을 환경 변수 `SPEC_APP_CONNECT`로만 받습니다. 명령 인자로는 받지 않습니다.
- 이 PC의 앱이 실행 중이고, 원격 연결이 켜져 있고, 프로젝트를 연 상태여야 합니다.

### 권한

key를 만들 때 고릅니다. 앱이 권한을 확인합니다. 도구 목록에서 숨기는 것만으로 끝내지 않습니다.

| 권한 | 쓸 수 있는 도구 |
|------|----------------|
| `읽기만` (기본) | `list_docs`, `read_doc`, `search_docs`, `get_status` |
| `전체` | 도구 11개 모두. 문서 삭제 (`delete_entry`)와 변경 기록 (`record_changes`)도 할 수 있습니다 |

### 외부 서버

- 연결에 쓰는 라이브러리 iroh의 운영사 n0의 공개 서버 2종을 씁니다. ① 앱의 현재 주소를 찾는 서버 ② 중계 서버.
- 원격 연결을 켜면 이 PC의 IP 주소와 앱의 공개 키가 그 서버에 전달됩니다. 문서 내용과 access key는 암호화되어 그 서버가 읽을 수 없습니다.
- n0는 공개 중계 서버를 개발·취미용이라고 설명하고, 사용량 제한이 있습니다. 동작을 보장하지 않습니다. 그 서버가 멈추면 새 연결을 만들 수 없습니다.
- 처음 켤 때 Windows 방화벽이 허용을 물을 수 있습니다.

### 보안 주의

- 연결 문자열은 비밀번호처럼 다루십시오. 연결 문자열을 가진 사람은 그 key의 권한으로 문서를 읽거나 바꿀 수 있습니다. `전체` key는 문서를 삭제하고 변경을 기록할 수도 있습니다.
- 다른 PC에서는 연결 문자열이 AI 도구의 설정 파일에 평문으로 저장됩니다. 그 PC의 다른 사용자나 프로그램이 읽을 수 있습니다. 위의 등록 명령을 터미널에 입력하면 명령 기록에도 남을 수 있습니다.
- 연결 문자열이 유출되었거나 그 PC를 더 쓰지 않으면 설정에서 그 key를 `삭제`하십시오. 그 key로 열린 연결은 바로 끊기고, 다시 연결할 수 없습니다. 이미 시작한 작업 1개는 끝까지 실행될 수 있습니다.
- access key는 프로젝트에 묶이지 않습니다. 연결한 AI 도구는 앱이 지금 연 프로젝트에 접근합니다.
- 원격 연결이 켜져 있으면, 앱의 공개 키를 아는 사람은 access key 없이도 이 PC의 IP 주소를 알 수 있습니다. 공개 키는 모든 연결 문자열에 들어 있으므로, 전에 연결 문자열을 받은 사람도 압니다 (그 key를 삭제해도 마찬가지입니다).
- 앱은 key의 해시만 저장합니다. 원문은 저장하지 않습니다. 앱의 신원 키는 Windows 자격 증명 관리자에 저장합니다. 회사 도메인의 로밍 프로필 환경에서는 이 신원 키가 다른 PC로 복사될 수 있습니다.
- 연결 프로그램은 연결 문자열에 든 앱의 공개 키를 확인합니다. 다른 앱에는 key를 보내지 않습니다.
- 틀린 key로 같은 상대 (실행 중인 연결 프로그램 1개)가 1분에 5번 실패하면 앱이 그 상대를 5분 동안 거부합니다. access key는 256비트 난수라서 추측할 수 없으므로, 모든 상대를 한꺼번에 거부하지는 않습니다.
### 오류 문구

연결 프로그램이 AI 도구에 돌려주는 주요 문구입니다.

| 문구 | 뜻 |
|------|----|
| `앱에 연결할 수 없습니다` | 이 PC의 앱이 꺼져 있거나, 원격 연결이 꺼져 있거나, 네트워크 문제로 앱을 찾지 못했습니다 |
| `access key가 맞지 않거나 삭제되었습니다` | 앱에 닿았지만 key가 없습니다. key가 삭제되었거나 연결 문자열을 잘못 옮겼습니다 |
| `이 연결 프로그램이 연결에 여러 번 실패해서 앱이 잠시 거부합니다. 연결 문자열이 맞는지 확인하고 몇 분 뒤 다시 시도하세요` | 이 연결 프로그램이 틀린 key로 연결에 여러 번 실패해서 앱이 5분 동안 거부합니다 (위의 실패 제한) |
| `access key가 삭제되어 연결이 끊겼습니다` | 연결 중에 이 PC에서 그 key를 삭제했습니다 |

### 한계

- 이 PC의 앱이 실행 중일 때만 연결할 수 있습니다.
- 앱은 원격 연결을 4개까지 받고, access key 1개로는 2개까지 받습니다.
- 연결 프로그램은 Windows x64, Linux x86_64, Linux ARM64용이 있습니다. macOS용은 없습니다. Linux ARM64용은 빌드와 자동 테스트만 확인했습니다.
- 코드 서명 인증서가 없어서 `spec-app-connect.exe`를 처음 실행하면 Windows SmartScreen 경고가 나올 수 있습니다.
- 서로 다른 네트워크에 있는 PC 2대 사이의 연결은 아직 확인하지 못했습니다. 일부 네트워크 (UDP 차단 등)에서는 중계 서버를 거쳐서 느릴 수 있습니다.

## 자동 업데이트

- 릴리즈 빌드는 시작할 때 GitHub Release의 `latest.json`으로 새 버전을 확인합니다 (최대 5초).
- 새 버전이 있으면 묻지 않고 내려받아 설치합니다. 설치 프로그램이 앱을 끝내고 새 버전을 설치한 다음 앱을 다시 시작합니다.
- 확인에 실패하면 (오프라인 등) 그대로 앱을 시작합니다. 설치에 실패하면 알림을 표시하고 다음 시작 때 다시 시도합니다.
- 디버그 빌드 (`npm run tauri dev`, E2E)와 환경 변수 `SPEC_APP_NO_UPDATE`가 있는 실행에서는 확인하지 않습니다.
- 앱은 1개만 실행됩니다. 다시 실행하면 열린 창이 앞으로 옵니다.

## 릴리즈 방법

`v*` tag를 push 하면 `.github/workflows/release.yml`이 테스트를 실행하고 Windows 설치 파일 (NSIS)을 만들어 GitHub Release에 올립니다. 결과물은 `spec-app_{버전}_x64-setup.exe`, `.sig`, `latest.json`과 연결 프로그램 3개 (`spec-app-connect.exe`, `spec-app-connect-linux-x86_64`, `spec-app-connect-linux-aarch64`), 각각의 `.sha256`입니다. Linux용은 `.github/workflows/connect-linux.yml`이 만듭니다. 이 빌드가 실패하면 릴리즈를 만들지 않습니다.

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
