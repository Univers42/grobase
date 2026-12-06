/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   operator.rs                                        :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/12/06 12:00:00 by dlesieur          #+#    #+#             */
/*   Updated: 2026/12/06 12:00:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! H6 (ADR 0089): addresses the operator adds to the dial guard's deny set.
//! The host's own WAN address is public, so the classifier alone would let a
//! tenant DSN hairpin through the router's port-forwards back into the VM.
//! `DATA_PLANE_DIAL_DENY_CIDRS` lists such ranges; unset means none (plane 1
//! keeps its exact behaviour).

use std::net::IpAddr;
use std::sync::OnceLock;

pub const DIAL_DENY_CIDRS_KEY: &str = "DATA_PLANE_DIAL_DENY_CIDRS";

static OPERATOR_DENY: OnceLock<Vec<Cidr>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn contains(self, ip: IpAddr) -> bool {
        match (self.net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// Parse a comma- or space-separated list of `ip` or `ip/prefix`. `Err` holds
/// the 1-based position of the first bad entry (never its text).
pub(crate) fn parse_cidrs(raw: &str) -> Result<Vec<Cidr>, usize> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .enumerate()
        .map(|(index, entry)| parse_one(entry).ok_or(index + 1))
        .collect()
}

fn parse_one(entry: &str) -> Option<Cidr> {
    let (addr, prefix) = match entry.split_once('/') {
        Some((addr, prefix)) => (addr, Some(prefix.parse::<u8>().ok()?)),
        None => (entry, None),
    };
    let net = addr.parse::<IpAddr>().ok()?;
    let max = if net.is_ipv4() { 32 } else { 128 };
    let prefix = prefix.unwrap_or(max);
    (prefix <= max).then_some(Cidr { net, prefix })
}

/// Whether any range in `list` holds `ip`.
pub(crate) fn denied_by(list: &[Cidr], ip: IpAddr) -> bool {
    list.iter().any(|cidr| cidr.contains(ip))
}

/// Install the operator list once, at startup. `Ok(count)` on success; `Err`
/// holds the position of a malformed entry. A second call keeps the first list.
///
/// # Errors
/// The 1-based position of the first entry that is not `ip` or `ip/prefix`.
pub fn install_operator_deny(raw: &str) -> Result<usize, usize> {
    let list = parse_cidrs(raw)?;
    let count = list.len();
    // The process reads its config once at startup; a second install (tests
    // calling try_from_env again) keeps the first list rather than racing it.
    let _ = OPERATOR_DENY.set(list);
    Ok(count)
}

/// Whether the installed operator list denies `ip` (false before install).
pub fn operator_denied(ip: IpAddr) -> bool {
    OPERATOR_DENY.get().is_some_and(|list| denied_by(list, ip))
}

#[cfg(test)]
mod tests {
    use super::{denied_by, parse_cidrs};
    use std::net::IpAddr;

    fn ip(raw: &str) -> IpAddr {
        raw.parse().expect("test ip")
    }

    #[test]
    fn a_bare_address_denies_only_itself() {
        let list = parse_cidrs("81.56.7.9").expect("valid");
        assert!(denied_by(&list, ip("81.56.7.9")));
        assert!(!denied_by(&list, ip("81.56.7.10")));
    }

    #[test]
    fn a_prefix_denies_its_whole_range_and_nothing_else() {
        let list = parse_cidrs("81.56.7.0/24, 2a01:e0a::/32").expect("valid");
        assert!(denied_by(&list, ip("81.56.7.255")));
        assert!(!denied_by(&list, ip("81.56.8.0")));
        assert!(denied_by(&list, ip("2a01:e0a:1::5")));
        assert!(!denied_by(&list, ip("2a01:e0b::5")));
        assert!(!denied_by(&list, ip("44.0.0.5")));
    }

    #[test]
    fn prefix_zero_denies_the_family_only() {
        let list = parse_cidrs("0.0.0.0/0").expect("valid");
        assert!(denied_by(&list, ip("44.0.0.5")));
        assert!(!denied_by(&list, ip("2606:4700::1")));
    }

    #[test]
    fn empty_means_no_extra_deny() {
        let list = parse_cidrs("  ").expect("valid");
        assert!(list.is_empty());
        assert!(!denied_by(&list, ip("81.56.7.9")));
    }

    #[test]
    fn a_malformed_entry_is_refused_by_position() {
        assert_eq!(parse_cidrs("81.56.7.9,wan.example"), Err(2));
        assert_eq!(parse_cidrs("81.56.7.9/33"), Err(1));
        assert_eq!(parse_cidrs("::1/129"), Err(1));
        assert_eq!(parse_cidrs("1.2.3.4/x"), Err(1));
    }
}
