// SPDX-License-Identifier: Apache-2.0
//! The single multicall binary (#86): dispatch on argv[0] / first
//! argument; see kube_oxide::multicall.

#[tokio::main]
async fn main() {
    std::process::exit(kube_oxide::multicall::run().await);
}
