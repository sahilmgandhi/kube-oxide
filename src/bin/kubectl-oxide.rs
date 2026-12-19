// SPDX-License-Identifier: Apache-2.0
//! Multicall binary (#86): dispatch on argv[0]; see kube_oxide::multicall.

#[tokio::main]
async fn main() {
    std::process::exit(kube_oxide::multicall::run(kube_oxide::multicall::Tool::Kubectl).await);
}
