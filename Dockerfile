FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked && strip target/release/kube-oxide
FROM debian:bookworm-slim
RUN useradd -m kube-oxide
COPY --from=build /src/target/release/kube-oxide /usr/local/bin/kube-oxide
RUN ln -s kube-oxide /usr/local/bin/ko
USER kube-oxide
ENTRYPOINT ["kube-oxide"]
