// SPDX-License-Identifier: Apache-2.0
//! krew-oxide: Rust port of krew. See KUBECTL_PARITY.md.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(kube_oxide::krew::run(args).await);
}
