# The web app. Its build output is plain files, so nothing of Node reaches the final image.
FROM node:22-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web ./
# Optional, and readable by every visitor: test secrets only. See web/.env.example.
ARG VITE_WEBHOOK_SECRET
RUN npm run build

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
COPY --from=web /web/dist /srv/web
# The service serves the app from here, at the same address as the API.
ENV PANNIER__SERVER__STATIC_DIR=/srv/web
USER pannier
EXPOSE 8080
CMD ["pannier"]
