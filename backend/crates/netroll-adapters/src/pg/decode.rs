// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Turns stored text into domain values, and a value outside the domain's
//! vocabulary into the one error every repository answers with.

use netroll_domain::net::enums::{NetCategory, NetType};

/// The refusal of a stored value the domain does not know, reachable only when
/// something other than this version wrote it.
pub(super) fn decode_error(table: &str, column: &str) -> sqlx::Error {
    sqlx::Error::Decode(format!("{table}.{column} holds a value this version cannot read").into())
}

/// Decodes the two classifying columns every read of `net_definitions` carries.
pub(super) fn category_and_type(
    category: &str,
    net_type: &str,
) -> Result<(NetCategory, NetType), sqlx::Error> {
    let category = NetCategory::try_from(category)
        .map_err(|()| decode_error("net_definitions", "net_category"))?;
    let net_type =
        NetType::try_from(net_type).map_err(|()| decode_error("net_definitions", "net_type"))?;
    Ok((category, net_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_category_and_type_read_back_as_the_domains_own() {
        for (category, net_type) in [
            (NetCategory::AresRaces, NetType::RollCall),
            (NetCategory::Traffic, NetType::Open),
        ] {
            assert_eq!(
                category_and_type(category.as_str(), net_type.as_str()).ok(),
                Some((category, net_type))
            );
        }
    }

    #[test]
    fn an_unknown_category_and_an_unknown_type_are_each_refused_as_a_decode_error() {
        for (category, net_type) in [("traffic", "traffic"), ("open", "open")] {
            assert!(
                matches!(
                    category_and_type(category, net_type),
                    Err(sqlx::Error::Decode(_))
                ),
                "({category}, {net_type})"
            );
        }
    }
}
