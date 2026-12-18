# Pinned toolchain (>= MSRV 1.95 in Cargo.toml); bump deliberately.
FROM rust:1.100.1-slim-bookworm@sha256:2894403668800b13e1f4fb1bc7ef3e24698c7521f25881f689eca511ee1a961e AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked \
      --bin k9s-oxide --bin kubectl-oxide --bin helm-oxide --bin krew-oxide
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
# curl + git: helm-oxide (repos/OCI) and krew-oxide install shell out to them.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git && rm -rf /var/lib/apt/lists/*
RUN useradd -m kube-oxide
COPY --from=build /src/target/release/k9s-oxide /src/target/release/kubectl-oxide /src/target/release/helm-oxide /src/target/release/krew-oxide /usr/local/bin/
RUN ln -s k9s-oxide /usr/local/bin/k9so \
 && ln -s kubectl-oxide /usr/local/bin/ko-ctl \
 && ln -s helm-oxide /usr/local/bin/h-o \
 && ln -s krew-oxide /usr/local/bin/k-o
USER kube-oxide
ENTRYPOINT ["k9s-oxide"]
