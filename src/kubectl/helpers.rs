// SPDX-License-Identifier: Apache-2.0
//! Shared kubectl helpers: namespace scope, selectors, jsonpath,
//! table printing, and `--color` output.

use super::*;
mod color;
pub(crate) use color::*;
mod resolve;
pub(crate) use resolve::*;
mod filter_sort;
pub(crate) use filter_sort::*;
mod jsonpath;
pub(crate) use jsonpath::*;
mod print;
pub(crate) use print::*;
#[cfg(test)]
mod tests;
