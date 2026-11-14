# Hoard server image. Build from the repo root:
#   docker build -f deploy/Dockerfile -t hoard .
FROM rust:1.99.1-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p hoard-local

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /var/lib/hoard hoard
COPY --from=build /src/target/release/hoard /usr/local/bin/hoard
USER hoard
ENV HOARD_HOME=/var/lib/hoard
VOLUME /var/lib/hoard
EXPOSE 7777
CMD ["hoard", "serve", "--public", "--bind", "0.0.0.0:7777"]
