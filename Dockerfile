FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY config config
COPY migrations migrations
COPY src src
RUN cargo build --release --locked --bin pannier

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --no-create-home pannier
COPY --from=build /src/target/release/pannier /usr/local/bin/pannier
USER pannier
EXPOSE 8080
CMD ["pannier"]
