// SPDX-License-Identifier: Apache-2.0
//! helm-oxide: Rust port of helm. See KUBECTL_PARITY.md.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(kube_oxide::helm::run(args).await);
}
