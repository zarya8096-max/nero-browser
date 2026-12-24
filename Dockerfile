FROM rust:bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --bin nero-browser

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m -d /data nero
COPY --from=builder /src/target/release/nero-browser /usr/local/bin/nero-browser
USER nero
WORKDIR /data
EXPOSE 9222
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD curl -fsS http://127.0.0.1:9222/healthz || exit 1
ENTRYPOINT ["nero-browser"]
CMD ["serve", "--host", "0.0.0.0", "--port", "9222", "--profile-dir", "/data/profile", "--block-private-ips"]
