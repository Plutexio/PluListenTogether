# Build from the repository root:
#   docker build -f crates/server/Dockerfile .
FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p plulistentogether-server

FROM debian:trixie-slim AS ytdlp
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
# The standalone build: no Python needed, and it can update itself (`yt-dlp -U`).
RUN mkdir -p /opt/yt-dlp \
    && curl -fsSL -o /opt/yt-dlp/yt-dlp \
       https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux \
    && chmod 755 /opt/yt-dlp/yt-dlp

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /home/plt --shell /usr/sbin/nologin plt \
    && mkdir -p /cache /opt/yt-dlp \
    && chown plt:plt /cache /opt/yt-dlp
COPY --from=ytdlp --chown=plt:plt /opt/yt-dlp/yt-dlp /opt/yt-dlp/yt-dlp
COPY --from=build /src/target/release/plulistentogether-server /usr/local/bin/plulistentogether-server
COPY crates/server/docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod 755 /usr/local/bin/docker-entrypoint.sh

ENV PLT_YTDLP=/opt/yt-dlp/yt-dlp \
    PLT_CACHE_DIR=/cache
VOLUME /cache
EXPOSE 7878
USER plt
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
