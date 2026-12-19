// SPDX-License-Identifier: Apache-2.0
//! krew-oxide entry point. Implementation lives in kubectl/krew_cmd.rs
//! (shared flag parsing/helpers); this module is the stable public
//! surface so the krew binaries do not route through kubectl::run.

pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run_krew(args).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn krew_entry_exists() {
        // run() is exercised via krew_cmd tests; assert signature compiles.
        let _f: fn(Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = i32>>> =
            |args| Box::pin(super::run(args));
    }
}
