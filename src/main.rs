// SPDX-License-Identifier: Apache-2.0
//! Thin shim; logic lives in kube_oxide::tui so k9s-oxide and k9so cannot drift.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    kube_oxide::tui::run().await
}
