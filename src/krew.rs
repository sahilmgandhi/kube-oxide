// SPDX-License-Identifier: Apache-2.0
//! krew-oxide entry point. Implementation lives in kubectl/krew_cmd.rs
//! (shared flag parsing/helpers); this module is the stable public
//! surface; dispatch still routes through kubectl::run (shared
//! GlobalOpts, see crate::cli_shared).

pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run(crate::cli_shared::prefixed_args("krew", args)).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn krew_entry_exists() {
        // run() is exercised via krew_cmd tests; assert signature compiles.
        let _ = super::run;
    }
}
