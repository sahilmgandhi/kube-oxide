// SPDX-License-Identifier: Apache-2.0
//! Read commands: get/describe/top/events/explain/auth and
//! api-resources/api-versions/cluster-info/version.

use super::*;
use crate::types as t;
mod fetch;
pub(crate) use fetch::*;
mod table_watch;
pub(crate) use table_watch::*;
mod describe;
pub(crate) use describe::*;
mod api_resources;
pub(crate) use api_resources::*;
mod top_auth_explain;
pub(crate) use top_auth_explain::*;
#[cfg(test)]
mod tests;
