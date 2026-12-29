# Pinned toolchain, matching MSRV 1.101 (Cargo.toml). The digest
# is the multi-arch rust:1.101.0-slim-bookworm index (verified
# via the registry manifest list).
FROM rust:1.101.0-slim-bookworm@sha256:caa025454039d15b7ee1b7b546feda744fd691614fb9a9299c92b33459e0d7de AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin kube-oxide
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
# git: krew-oxide index update clones/pulls with it. Downloads
# (helm repos/OCI, krew plugins) are in-process HTTPS (#83).
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git && rm -rf /var/lib/apt/lists/*
RUN useradd -m kube-oxide
# One multicall binary (#86); the eight tool names are symlinks to it.
COPY --from=build /src/target/release/kube-oxide /usr/local/bin/
RUN for name in k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do \
      ln -s kube-oxide "/usr/local/bin/$name"; \
    done
USER kube-oxide
ENTRYPOINT ["kube-oxide"]
