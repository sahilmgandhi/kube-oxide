FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git && rm -rf /var/lib/apt/lists/*
RUN useradd -m kube-oxide
COPY --from=build /src/target/release/k9s-oxide /src/target/release/k9so /src/target/release/kubectl-oxide /src/target/release/ko-ctl /src/target/release/helm-oxide /src/target/release/h-o /src/target/release/krew-oxide /src/target/release/k-o /usr/local/bin/
USER kube-oxide
ENTRYPOINT ["k9s-oxide"]
