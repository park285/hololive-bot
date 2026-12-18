# syntax=docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183
ARG ALPINE_VERSION=3.25
ARG NODE_VERSION=26.15.1

FROM --platform=$BUILDPLATFORM docker.io/library/node:${NODE_VERSION}-alpine${ALPINE_VERSION}@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS youtubejs-build
WORKDIR /app/youtubejs
COPY hololive/hololive-collector/youtubejs/package.json hololive/hololive-collector/youtubejs/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm chmod u=rwX,go=rX package.json package-lock.json && \
    npm exec --yes --package=corepack@0.37.0 -- corepack npm ci --omit=dev --no-audit --no-fund --ignore-scripts
COPY hololive/hololive-collector/youtubejs/src ./src
RUN chmod -R u=rwX,go=rX ./src && rm -f ./src/*.test.mjs

FROM --platform=$BUILDPLATFORM docker.io/library/node:${NODE_VERSION}-alpine${ALPINE_VERSION}@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS eventgrade-build
ARG NODE_VERSION
WORKDIR /app/eventgrade
COPY hololive/hololive-collector/eventgrade/server.mjs ./
RUN test "$(node --version)" = "v${NODE_VERSION}" && chmod -R u=rwX,go=rX /app/eventgrade

FROM --platform=$TARGETPLATFORM docker.io/library/node:${NODE_VERSION}-alpine${ALPINE_VERSION}@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS youtubejs-runtime

FROM --platform=$TARGETPLATFORM gcr.io/distroless/cc-debian13@sha256:d3060f1f46d2e4b2e11b5dfc1244df4402ec9f3e3cc2ecca5eae6bd1ee76890a AS glibc-runtime

FROM --platform=$BUILDPLATFORM docker.io/library/rust:1.100.1-slim-trixie@sha256:996ea1f6b13cbc7c6af06cca5e109a178aadc9717bfcd58ca64240f9bbc15e7c AS builder
ARG TARGETARCH
ARG BUILDARCH
ARG CARGO_AUDITABLE_VERSION=0.7.8
WORKDIR /workspace/hololive-bot
COPY --link rust-toolchain.toml ./
COPY --link scripts/build/cross-toolchain.sh /usr/local/bin/cross-toolchain
COPY --link scripts/build/runtime-root.sh /usr/local/bin/runtime-root
RUN cross-toolchain "$TARGETARCH" "$BUILDARCH" /usr/local/share/hololive/target.env
COPY --from=glibc-runtime --link / /glibc-source/
RUN runtime-root /glibc-source /runtime-root "$TARGETARCH" && rm -rf /glibc-source
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo install --locked --version "$CARGO_AUDITABLE_VERSION" cargo-auditable
COPY --link Cargo.toml Cargo.lock ./
COPY --link hololive/hololive-process ./hololive/hololive-process
COPY --link hololive/hololive-shared ./hololive/hololive-shared
COPY --link hololive/hololive-model ./hololive/hololive-model
COPY --link hololive/hololive-db ./hololive/hololive-db
COPY --link hololive/hololive-store ./hololive/hololive-store
COPY --link hololive/hololive-holodex ./hololive/hololive-holodex
COPY --link hololive/hololive-valkey ./hololive/hololive-valkey
COPY --link hololive/hololive-http ./hololive/hololive-http
COPY --link hololive/hololive-dbtest ./hololive/hololive-dbtest
COPY --link hololive/hololive-api ./hololive/hololive-api
COPY --link hololive/hololive-api-shared ./hololive/hololive-api-shared
COPY --link hololive/hololive-admin ./hololive/hololive-admin
COPY --link hololive/hololive-schedule-poster ./hololive/hololive-schedule-poster
COPY --link hololive/hololive-alarm-youtube ./hololive/hololive-alarm-youtube
COPY --link hololive/hololive-bot-commands ./hololive/hololive-bot-commands
COPY --link hololive/hololive-bot-durability ./hololive/hololive-bot-durability
COPY --link hololive/hololive-youtube ./hololive/hololive-youtube
COPY --link hololive/hololive-youtube-canonical ./hololive/hololive-youtube-canonical
COPY --link hololive/hololive-youtube-reconcile ./hololive/hololive-youtube-reconcile
COPY --link hololive/hololive-youtube-observation ./hololive/hololive-youtube-observation
COPY --link hololive/hololive-youtube-projection ./hololive/hololive-youtube-projection
COPY --link hololive/hololive-alarm-worker ./hololive/hololive-alarm-worker
COPY --link hololive/hololive-alarm-core ./hololive/hololive-alarm-core
COPY --link hololive/hololive-alarm-dispatch ./hololive/hololive-alarm-dispatch
COPY --link hololive/hololive-alarm-checker ./hololive/hololive-alarm-checker
COPY --link hololive/hololive-alarm-sources ./hololive/hololive-alarm-sources
COPY --link hololive/hololive-collector ./hololive/hololive-collector
COPY --link hololive/hololive-collector-core ./hololive/hololive-collector-core
COPY --link hololive/hololive-collector-youtubejs ./hololive/hololive-collector-youtubejs
COPY --link hololive/hololive-collector-providers ./hololive/hololive-collector-providers
COPY --link hololive/hololive-collector-lease ./hololive/hololive-collector-lease
COPY --link hololive/hololive-po-broker ./hololive/hololive-po-broker
COPY --link hololive/hololive-render ./hololive/hololive-render
COPY --link hololive/hololive-render-schedule ./hololive/hololive-render-schedule
COPY --link hololive/hololive-render-calendar ./hololive/hololive-render-calendar
COPY --link hololive/hololive-scripttest ./hololive/hololive-scripttest
COPY --link scripts/build/build-rust-artifact.sh scripts/build/build-hololive-collector.sh ./scripts/build/
ARG VERSION=dev
ARG REVISION=unknown
ARG TARGET_CPU=
RUN if [ "${REVISION}" != "unknown" ]; then test "${#REVISION}" -eq 40 && case "${REVISION}" in *[!0-9a-f]*) exit 1;; esac; fi
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/workspace/hololive-bot/target,sharing=locked \
    find hololive -type f -exec touch -- {} + && \
    . /usr/local/share/hololive/target.env && \
    cpu="${TARGET_CPU}" && \
    if [ -z "${cpu}" ]; then case "${CARGO_BUILD_TARGET}" in x86_64-*) cpu=x86-64 ;; *) cpu=neoverse-n1 ;; esac; fi && \
    extra= && if [ "${REVISION}" = "unknown" ]; then extra=--allow-unknown-revision; fi && \
    sh scripts/build/build-hololive-collector.sh \
      --output-dir /dist \
      --version "${VERSION}" \
      --revision "${REVISION}" \
      --target "${CARGO_BUILD_TARGET}" \
      --target-cpu "${cpu}" \
      --auditable \
      $extra && \
    printf 'app:x:1000:1000:app:/tmp:/sbin/nologin\n' > /runtime-root/etc/passwd && \
    printf 'app:x:1000:\n' > /runtime-root/etc/group

FROM scratch

ARG VERSION=dev
ARG REVISION=unknown
LABEL org.opencontainers.image.title="hololive-collector" \
      org.opencontainers.image.source="https://github.com/park285/hololive-bot" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}"

ENV TZ=Asia/Seoul \
    USER=app \
    HOME=/tmp \
    HEALTHCHECK_CA_CERT_FILE=/run/hololive-bot/certs/iris-ca.pem \
    HEALTHCHECK_SERVER_NAME=127.0.0.1 \
    YOUTUBEJS_NODE=/usr/local/bin/node \
    YOUTUBEJS_SCRIPT=/app/youtubejs/src/server.mjs

WORKDIR /app

COPY --from=builder --link /runtime-root/ /
COPY --from=youtubejs-runtime --link /lib/ld-musl-*.so.1 /lib/
COPY --from=youtubejs-runtime --link /usr/lib/libgcc_s.so.1 /usr/lib/
COPY --from=youtubejs-runtime --link /usr/lib/libstdc++.so.6* /usr/lib/
COPY --from=youtubejs-runtime --link /usr/lib/libatomic.so.1* /usr/lib/
COPY --from=youtubejs-runtime --link /usr/local/bin/node /usr/local/bin/node
COPY --from=builder --link --chown=1000:1000 /dist ./
COPY --from=youtubejs-build --chown=1000:1000 /app/youtubejs ./youtubejs
COPY --from=eventgrade-build --chown=1000:1000 /app/eventgrade ./eventgrade

EXPOSE 30025/tcp 30025/udp 30096/tcp

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["./bin/healthcheck", "--container", "https://127.0.0.1:30025/ready"]

USER 1000:1000

ENTRYPOINT ["./bin/hololive-collector"]
