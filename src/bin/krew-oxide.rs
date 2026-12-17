// SPDX-License-Identifier: Apache-2.0
//! krew-oxide (k-o): Rust port of Krew. See KUBECTL_PARITY.md.

#[tokio::main]
async fn main() {
    let mut args = vec!["krew".to_string()];
    args.extend(std::env::args().skip(1));
    std::process::exit(kube_oxide::kubectl::run(args).await);
}
