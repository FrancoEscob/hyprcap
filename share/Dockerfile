# hyprcap-share — build from this directory (`share/`).
# Runtime includes ffmpeg for optional +faststart remux (copy only).

FROM rust:1-bookworm AS build
WORKDIR /app
COPY Cargo.toml ./
COPY src ./src
RUN cargo build --release --locked || cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/hyprcap-share /usr/local/bin/hyprcap-share
ENV LISTEN=0.0.0.0:8787 \
    DATA_DIR=/data
EXPOSE 8787
USER nobody
VOLUME ["/data"]
CMD ["hyprcap-share"]
