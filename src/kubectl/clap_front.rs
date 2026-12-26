// SPDX-License-Identifier: Apache-2.0
//! Clap front-end (#84).
//!
//! Every command's argv is parsed by a clap `Command` built from
//! the typed per-command structs in [`super::typed`]: local flags
//! are generated from the struct's clap definition, global flags
//! are added at every level of the subcommand tree (so they may
//! appear before or after the (sub)command, like kubectl/helm),
//! and unknown commands / helm plugins fall through clap external
//! subcommands verbatim.
//!
//! The result is the shared [`GlobalOpts`] surface: globals are
//! read from the clap matches, `rest` is reconstructed from the
//! matched local-flag/positional occurrences in argv order
//! (subcommand words first, local flags normalized to
//! `--long[=value]`), and `after_dashdash` is clap's `last`
//! positional. Typed dispatch (`GlobalOpts::typed`) is then built
//! from that, unchanged.
//!
//! A few pflag spellings clap cannot model directly are rewritten
//! before parsing (see `rewrite_args`): optional-value
//! `--color`/`--dry-run`/`--cascade` space forms, conform's
//! single-dash long flags, `-output`, and helm's
//! `-s FILE template` show-only form. Validation that is not
//! flag-shape (inapplicable globals, subcommand names, positional
//! arity, value semantics) stays in `opts::validate_globals` /
//! `opts::validate_args`, run after the clap parse.

use super::typed::*;
use super::*;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, ArgMatches, Command, CommandFactory};

mod parsing;
mod rewrite;
#[cfg(test)]
mod tests;
mod tree;

pub(crate) use parsing::*;
use rewrite::*;
use tree::*;
