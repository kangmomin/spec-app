# spec-app 서버

`server/`는 협업 서버(Rust, axum, PostgreSQL)입니다. 로그인, 프로젝트 올리기·받기, 멤버 관리, 실시간 공동 편집, 서버 기록, 서버 트리 조작을 처리합니다. 공통 실행·배포 순서는 저장소 루트 `README.md`의 "서버 (Railway)" 절을 따릅니다.

## 환경 변수

루트 `README.md`의 표에 있는 값과 아래 값을 씁니다.

| 이름 | 필수 | 기본값 | 내용 |
|------|------|--------|------|
| `DATA_DIR` | 예 | - | 프로젝트 저장소를 두는 폴더. Railway에서는 volume mount 경로(`/data`) |
| `PROJECT_LIMIT` | 아니요 | `5` | 사용자 1명이 소유자인 프로젝트 수 상한 |
| `PROJECT_MAX_BYTES` | 아니요 | `100000000` (100 MB) | 올리기 본문(pack) 크기 상한. 넘으면 409 `QUOTA` |
| `DOC_MAX_BYTES` | 아니요 | `4194304` (4 MiB) | 파일 1개 크기 상한. 넘으면 413 `TOO_LARGE` |
| `OBJECT_MAX_BYTES` | 아니요 | `16777216` (16 MiB) | pack 안 객체 1개(delta 결과 포함) 크기 상한. 넘으면 409 `QUOTA` |
| `PACK_MAX_OBJECTS` | 아니요 | `1000000` | pack 1개의 객체 수 상한. 넘으면 409 `QUOTA` |
| `TREE_MAX_ENTRIES` | 아니요 | `100000` | 프로젝트 트리의 파일·폴더 수 상한. 같은 폴더를 여러 이름으로 가리키면 이름마다 따로 셉니다. 넘으면 409 `QUOTA` |
| `LIVE_ENABLED` | 아니요 | `true` | `false`면 실시간 편집(`/live`)·기록(`/records`)·트리 조작(`/tree/ops`)이 503 `UNAVAILABLE`이고 자동 기록도 멈춥니다. 변환기에 문제가 있을 때 서버에서 끄는 스위치입니다 |
| `AUTO_RECORD_IDLE_SECS` | 아니요 | `300` | 마지막 편집 뒤 이 시간(초)이 지나면 자동 기록합니다 |
| `AUTO_RECORD_SCAN_SECS` | 아니요 | `30` | 자동 기록 대상을 찾는 주기(초) |
| `LIVE_ROOM_IDLE_SECS` | 아니요 | `60` | 연결이 없는 문서 방을 메모리에서 내리기까지의 시간(초) |
| `LIVE_MAX_ROOMS` | 아니요 | `500` | 메모리에 둘 문서 방 수 상한. 넘으면 join이 `error RATE_LIMITED` |
| `LIVE_MAX_BYTES` | 아니요 | `536870912` (512 MiB) | 모든 문서 방 상태의 바이트 합 상한. 넘으면 join이 `error RATE_LIMITED` |
| `LINK_MAX_PER_PROJECT` | 아니요 | `100` | 프로젝트당 공유 링크 수 상한(만료된 링크 포함). 넘으면 409 `QUOTA` |
| `LINK_FAIL_LIMIT` | 아니요 | `30` | IP별 1분 동안 허용하는 공유 링크 토큰 실패(형식 오류·없음·만료) 수. 넘으면 그 IP의 `/api/s/*`가 1분 창이 끝날 때까지 429 `RATE_LIMITED` |

경로 1개의 길이는 4096 bytes(UTF-8)까지입니다. 넘으면 409 `QUOTA`입니다.

숫자 값이 0이거나 숫자가 아니면 서버가 시작하지 않고 변수 이름을 로그에 씁니다.

## 데이터 폴더 (volume)

```
{DATA_DIR}/
  projects/{id}.git   프로젝트 저장소(bare). cache/{head}.pack = 받기용 pack(최신 head만 남김)
                      spec.lock = 서버 쓰기 잠금 파일, spec-op.json = 진행 중인 쓰기 표시 파일
  work/{id}           서버 쓰기(기록·트리 조작)용 작업 폴더(git worktree). 버려도 되는 폴더입니다
  tmp/                올리기·받기 임시 파일(만드는 중인 받기용 pack 포함). 서버 시작 때 비웁니다
  orphans/            DB 행이 없는 저장소를 옮겨 두는 곳 (아래 참고)
```

- 서버는 시작할 때 DB에 연결하기 전에 `DATA_DIR`에 파일을 써 보고, 실패하면 시작하지 않습니다(로그: `DATA_DIR에 쓸 수 없습니다`). 이때는 마이그레이션도 실행하지 않습니다. 성공하면 `DATA_DIR 쓰기 시험 통과`를 씁니다. 시작하지 않으면 `/healthz` 확인이 실패하므로 Railway는 이전 배포를 유지합니다.
- Docker 이미지는 root로 시작해 `docker-entrypoint.sh`가 `DATA_DIR`의 소유자를 uid 10001로 바꾼 뒤 `setpriv`로 uid 10001이 되어 서버를 실행합니다. 서버 프로세스는 root가 아닙니다. 데이터가 많으면 `chown -R` 때문에 시작이 조금 늦어질 수 있습니다. `DATA_DIR`가 비었거나, 절대 경로가 아니거나, 루트(`/`)이면 소유자를 바꾸지 않고 바로 종료합니다.
- Railway: 서비스에 volume을 추가하고 mount 경로를 `/data`로, 변수 `DATA_DIR=/data`를 넣습니다. volume이 있는 서비스는 다시 배포할 때 잠시 멈춥니다.
- 로컬 Docker 실행 예: `docker run --rm -p 8080:8080 --env-file .env -e DATA_DIR=/data -v spec-data:/data spec-app-server`

### `orphans/` 복구와 정리

올리기는 저장소 폴더를 `projects/{id}.git`으로 옮긴 뒤 DB에 행을 넣습니다. DB COMMIT 결과를 알 수 없을 때는 폴더를 지우지 않습니다. 서버가 시작할 때 DB 행이 없는 `projects/*.git`을 `orphans/{id}-{유닉스 시각}`으로 옮기고 로그(`DB 행이 없는 저장소를 옮겼습니다`)를 남깁니다. 지우지는 않습니다.

- DB 행이 없는 저장소 수가 DB의 프로젝트 행 수보다 많으면(행 0개 포함) 옮기지 않고 로그만 남깁니다. 서버가 다른 DB를 가리키는 경우를 보호합니다. 이 로그가 나오면 먼저 `DATABASE_URL`을 확인합니다.
- 복구: DB에 그 `id`의 `projects` 행과 owner tuple이 있다면, 서버를 멈추고 `orphans/{id}-{시각}`을 `projects/{id}.git`으로 이름을 되돌린 뒤 다시 시작합니다.
- 정리: 복구할 필요가 없는 항목은 서버를 멈춘 상태에서 `orphans/` 안의 폴더를 직접 지웁니다. 서버는 `orphans/`를 자동으로 지우지 않습니다.

## 받기의 한계

- 프로젝트 전체 권한(project 관계)이 있는 사람은 `GET /api/projects/{id}/pack`으로 이력 전체를 받습니다. 폴더·문서 권한만 있는 사람은 `GET /api/projects/{id}/files`로 현재 파일만 받습니다(이력 없음).
- `files`는 볼 수 있는 문서, 볼 수 있는 폴더의 `.gitkeep`, `.gitignore`, `.gitattributes`만 줍니다. `config`는 `remoteUrl`을 비우고, 볼 수 있는 폴더의 접두어와 프로젝트 접두어만 남깁니다.
- 문서 본문·front matter 안에 적힌 다른 문서 ID(링크, 참조)는 거르지 않습니다. 권한이 없는 문서의 ID나 제목을 본문에 적으면 그 글자는 그대로 보입니다.
- 크기 상한은 문서뿐 아니라 저장소의 모든 파일에 같이 적용합니다.
- 이름이 `.`으로 시작하는 항목(`.github`, `.vscode` 등)이 기록된 프로젝트는 올리기가 400 `INVALID_PROJECT`로 거부됩니다. 예외: 루트의 `.spec/config.json`, `.gitignore`, `.gitattributes`, 모든 깊이의 `.gitkeep`.

## 동시 처리와 알려진 한계

- 올리기는 서버 전체 2개, 사용자별 1개까지 동시에 처리합니다. 넘으면 503 `UNAVAILABLE`입니다. pack·files 받기는 따로 2개까지입니다.
- 올리기 본문은 최대 10분 동안 받습니다. 계정별 요청 수 제한은 아직 없습니다(IP별 제한만 있음). 그래서 계정 여러 개로 느리게 보내면 올리기 자리 2개를 10분씩 잡아 둘 수 있습니다. 계정별 제한은 다음 작업에서 추가합니다.
- 디스크 여유 공간은 검사하지 않습니다. 계정당 대략 프로젝트 5개 × 100 MB(받기용 pack 캐시로 약 2배), 올리기 임시 파일 2 × 100 MB, files 임시 파일 2 × 약 270 MB를 예상합니다.

## 실시간 편집·서버 기록 운영

- 문서의 편집 상태는 `doc_states` 표에 1초 디바운스(계속 입력 중이면 최대 2초)로 저장합니다. 마지막 연결이 문서에서 나가면 바로 저장합니다. 서버가 종료 신호를 받으면 모든 WebSocket을 1012로 닫고 5초 안에 모든 방을 저장합니다.
- 서버 쓰기(기록·트리 조작)는 프로젝트마다 1개씩 차례로 처리합니다. 순서: 잠금 → 표시 파일 `spec-op.json{old_head, op_id}` → DB 작업과 git commit → `tree_op_log` 행 → DB COMMIT → 표시 파일 삭제 → 행 삭제. 중간에 멈추면 다음 쓰기 잠금 또는 서버 시작 때 표시 파일을 보고 복구합니다(행이 있으면 유지, 없으면 `main`을 `old_head`로 되돌림).
- `work/{id}`는 서버가 시작한 뒤 프로젝트를 처음 쓸 때, 그리고 쓰기가 실패한 뒤에 지우고 다시 만듭니다. 서버 시작 때 저장소가 없는 `work/` 폴더는 지웁니다.
- 내부 오류의 자세한 내용은 로그에만 쓰고, 응답은 고정 문구(500 `INTERNAL`)입니다.

## 실시간 편집·서버 기록의 한계

- 프로젝트 크기 상한(`PROJECT_MAX_BYTES`)은 서버 쓰기에서 **현재 HEAD 트리의 파일 크기 합**으로 셉니다. 이력(이전 commit)이 늘어나는 양은 세지 않으므로 디스크 사용량은 상한보다 클 수 있습니다. 삭제는 상한을 넘어도 됩니다.
- 문서를 처음 서버에서 기록할 때 변환기가 본문 표기를 정규 형식으로 바꿀 수 있습니다(예: 목록 기호, 빈 줄). 내용은 같습니다.
- 기록 결과가 `DOC_MAX_BYTES`보다 큰 문서는 기록에서 뺍니다(수동 기록 응답의 `skipped`, 자동 기록은 30분 뒤 다시 시도).
- git ref·객체 쓰기는 libgit2의 fsync 옵션을 켭니다. 그래도 전원이 갑자기 꺼지면 디스크 캐시에 따라 마지막 commit이 사라질 수 있습니다. 이때 DB(`doc_states`)에는 기록한 것으로 남을 수 있습니다. 편집 상태는 DB에 남아 있으므로, 그 문서를 다시 편집하면 다음 기록에 그 내용이 같이 들어갑니다.
- 편집 상태는 지운 글자의 흔적 때문에 본문보다 커질 수 있습니다. 연결 없는 방을 내릴 때 기록할 것이 없고 상태가 `DOC_MAX_BYTES`보다 크면 `doc_states` 행을 지우고 다음에 HEAD에서 새 계보(`gen`)로 다시 만듭니다.
- 서버 인스턴스는 1개를 전제로 합니다(Railway replica 1). 배포가 겹치는 동안에도 문서 상태의 출처는 DB 행 1개입니다.

## 마이그레이션 되돌리기

서버는 `ignore_missing = true`로 마이그레이션을 실행하므로, 이 버전 이후의 바이너리는 DB에 모르는 마이그레이션이 있어도 시작합니다. 이 버전보다 이전 바이너리로 되돌릴 때는 먼저 volume 데이터를 보관하고 아래 SQL을 실행합니다(이전 바이너리는 모르는 마이그레이션이 있으면 시작하지 않습니다).

```sql
DELETE FROM _sqlx_migrations WHERE version = 2;
DROP TABLE tuples, projects;
```

`0003_collab`(`doc_states`, `tree_op_log`)을 적용한 뒤 그 앞 버전(0002를 아는 바이너리)으로 되돌릴 때는 SQL이 필요 없습니다. 그 바이너리는 `ignore_missing`으로 시작하고 두 표를 쓰지 않습니다.

`DATA_DIR` 쓰기 시험에서 실패해 시작하지 못한 배포는 DB에 연결하기 전에 종료하므로 마이그레이션을 실행하지 않습니다. 그 배포만 있었다면 `SELECT version FROM _sqlx_migrations`에 2가 없으므로, 위 SQL 없이 이전 바이너리로 되돌립니다.

## 테스트

```sh
TEST_DATABASE_URL=postgres://… cargo test --manifest-path server/Cargo.toml -- --include-ignored
cargo clippy --manifest-path server/Cargo.toml --all-targets -- -D warnings
```
