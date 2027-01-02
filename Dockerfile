FROM rust:1.95 AS build
WORKDIR /app
COPY . .
RUN cargo build --release -p sw

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/sw /usr/local/bin/sw
COPY config/ /app/config/
WORKDIR /app
ENTRYPOINT ["sw"]
