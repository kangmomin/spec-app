# 1) 웹 화면 빌드 (glibc 이미지: 네이티브 빌드 도구가 musl용 바이너리를 찾지 않게)
FROM node:24-slim AS web
WORKDIR /build
COPY package.json package-lock.json ./
RUN npm ci
COPY . .
RUN npm run build:web

# 2) 서버 빌드: 의존성만 먼저 빌드해 소스 변경 때 다시 받지 않게 한다
FROM rust:1-slim-bookworm AS server
WORKDIR /build
COPY server/Cargo.toml server/Cargo.lock server/build.rs ./
RUN mkdir -p src migrations \
    && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src
COPY server/src ./src
COPY server/migrations ./migrations
# 복사한 파일의 시각이 위 임시 빌드보다 오래되면 cargo가 다시 빌드하지 않으므로 시각을 갱신한다
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# 3) 실행 이미지
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin app
WORKDIR /app
COPY --from=server /build/target/release/spec-app-server /app/spec-app-server
COPY --from=web /build/dist-web /app/web
ENV WEB_DIR=/app/web \
    PORT=8080
EXPOSE 8080
USER app
CMD ["/app/spec-app-server"]
