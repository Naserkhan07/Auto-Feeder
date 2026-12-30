FROM rust:alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /app
COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src
COPY src ./src
COPY roles ./roles
COPY prompts ./prompts
RUN rm -rf target/release/multi-agent-factory* target/release/deps/multi_agent_factory* target/release/.fingerprint/multi-agent-factory* \
    && touch src/main.rs \
    && cargo build --release \
    && /app/target/release/multi-agent-factory 2>&1 | grep -F "[boot] multi-agent-factory starting up..."

FROM alpine:latest
RUN apk add --no-cache ca-certificates libgcc
WORKDIR /app
COPY --from=builder /app/target/release/multi-agent-factory /usr/local/bin/multi-agent-factory
ENV PORT=8080
EXPOSE 8080
CMD ["/bin/sh", "-c", "echo '[container] launching multi-agent-factory'; /usr/local/bin/multi-agent-factory 2>&1; code=$?; echo \"[container] exited with code=$code\"; sleep 3; exit $code"]