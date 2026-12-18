// SPDX-License-Identifier: Apache-2.0
//! helm-oxide (h-o): Rust port of Helm. See KUBECTL_PARITY.md.

#[tokio::main]
async fn main() {
    let mut args = vec!["helm".to_string()];
    args.extend(std::env::args().skip(1));
    std::process::exit(kube_oxide::kubectl::run(args).await);
}
