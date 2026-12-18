// SPDX-License-Identifier: Apache-2.0
//! kubectl-oxide: Rust port of kubectl. See KUBECTL_PARITY.md.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(kube_oxide::kubectl::run(args).await);
}
