// SPDX-License-Identifier: Apache-2.0
//! krew-oxide entry point. Implementation lives in kubectl/krew_cmd.rs
//! (shared flag parsing/helpers); this module is the stable public
//! surface so krew-oxide does not route through kubectl::run directly.

pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run_krew(args).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn krew_entry_exists() {
        // run() is exercised via krew_cmd tests; assert signature compiles.
        let _ = super::run;
    }
}
