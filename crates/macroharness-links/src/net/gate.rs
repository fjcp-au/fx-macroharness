//! The caps on a listener's connections (204960), so no one peer, nor a
//! crowd without the token, can take every thread the listener has:
//!
//! - **In all:** `Caps::total` connections at once
//! - **Without the token:** `Caps::unauthenticated` of them before a request
//!   has shown it, and `Caps::per_address` from any one address
//! - **An address:** the peer's IP; an IPv4-mapped IPv6 address counts as its
//!   IPv4 address, and any other IPv6 address by its /64, since one host
//!   usually has a whole /64 to pick from
//!
//! A `Slot` holds a connection's place: `authenticate` moves it out of the
//! unauthenticated counts, and its drop gives it back.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// the caps on one listener's connections
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub total: usize,
    pub unauthenticated: usize,
    pub per_address: usize,
}

impl Caps {
    /// the listener's own
    pub const SHARE: Self = Self {
        total: 64,
        unauthenticated: 32,
        per_address: 8,
    };
}

/// the connections a listener has open, against its caps
#[derive(Debug)]
pub struct Gate {
    caps: Caps,
    counts: Mutex<Counts>,
}

#[derive(Debug, Default)]
struct Counts {
    total: usize,
    unauthenticated: usize,
    /// the unauthenticated connections by address (none at zero)
    by_address: HashMap<IpAddr, usize>,
}

/// one connection's place in the gate, given back when dropped
#[derive(Debug)]
pub struct Slot {
    gate: Arc<Gate>,
    address: IpAddr,
    authenticated: bool,
}

impl Gate {
    pub fn new(caps: Caps) -> Arc<Self> {
        Arc::new(Self {
            caps,
            counts: Mutex::new(Counts::default()),
        })
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// a place for a connection from `peer`, unless a cap is reached
    pub fn enter(self: &Arc<Self>, peer: IpAddr) -> Option<Slot> {
        let address = address(peer);
        let mut counts = self.counts();
        let from_it = counts.by_address.get(&address).copied().unwrap_or(0);
        if counts.total >= self.caps.total
            || counts.unauthenticated >= self.caps.unauthenticated
            || from_it >= self.caps.per_address
        {
            return None;
        }
        counts.total += 1;
        counts.unauthenticated += 1;
        counts.by_address.insert(address, from_it + 1);
        Some(Slot {
            gate: self.clone(),
            address,
            authenticated: false,
        })
    }

    /// the connections open, and those of them not yet authenticated
    #[cfg(test)]
    pub fn open(&self) -> (usize, usize) {
        let counts = self.counts();
        (counts.total, counts.unauthenticated)
    }
}

impl Counts {
    /// one unauthenticated connection from `address` fewer
    fn unauthenticated_gone(&mut self, address: IpAddr) {
        self.unauthenticated -= 1;
        if let Some(count) = self.by_address.get_mut(&address) {
            *count -= 1;
            if *count == 0 {
                self.by_address.remove(&address);
            }
        }
    }
}

impl Slot {
    /// a request on the connection had the token: it no longer counts
    /// against the unauthenticated caps
    pub fn authenticate(&mut self) {
        if !self.authenticated {
            self.authenticated = true;
            self.gate.counts().unauthenticated_gone(self.address);
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.gate.counts();
        counts.total -= 1;
        if !self.authenticated {
            counts.unauthenticated_gone(self.address);
        }
    }
}

/// the address `peer` counts as
fn address(peer: IpAddr) -> IpAddr {
    match peer {
        IpAddr::V4(_) => peer,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let mut segments = v6.segments();
                segments[4..].fill(0);
                IpAddr::V6(Ipv6Addr::from(segments))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const SMALL: Caps = Caps {
        total: 4,
        unauthenticated: 3,
        per_address: 2,
    };

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn an_address_has_its_cap_without_the_token() {
        let gate = Gate::new(SMALL);
        let a = [gate.enter(ip("192.0.2.1")), gate.enter(ip("192.0.2.1"))];
        assert!(a.iter().all(Option::is_some));
        assert!(gate.enter(ip("192.0.2.1")).is_none(), "over its own cap");
        assert!(gate.enter(ip("192.0.2.2")).is_some(), "another's is free");
        assert_eq!(gate.open(), (2, 2), "the refused and the dropped hold nothing");
    }

    #[test]
    fn the_unauthenticated_and_the_total_have_caps() {
        let gate = Gate::new(SMALL);
        let mut held: Vec<Slot> = ["192.0.2.1", "192.0.2.2", "192.0.2.3"]
            .iter()
            .map(|peer| gate.enter(ip(peer)).unwrap())
            .collect();
        assert!(gate.enter(ip("192.0.2.4")).is_none(), "unauthenticated cap");
        // one shows the token: its place moves, and another may come
        held[0].authenticate();
        held[0].authenticate();
        assert_eq!(gate.open(), (3, 2));
        held.push(gate.enter(ip("192.0.2.4")).unwrap());
        assert_eq!(gate.open(), (4, 3));
        held[1].authenticate();
        assert!(gate.enter(ip("192.0.2.5")).is_none(), "total cap");
        held.clear();
        assert_eq!(gate.open(), (0, 0));
        assert!(gate.enter(ip("192.0.2.5")).is_some());
    }

    #[test]
    fn an_authenticated_place_frees_its_address() {
        let gate = Gate::new(SMALL);
        let mut first = gate.enter(ip("192.0.2.1")).unwrap();
        let _second = gate.enter(ip("192.0.2.1")).unwrap();
        assert!(gate.enter(ip("192.0.2.1")).is_none());
        first.authenticate();
        let _third = gate.enter(ip("192.0.2.1")).expect("the address has room again");
        drop(first);
        assert_eq!(gate.open(), (2, 2));
    }

    #[test]
    fn ipv6_counts_by_its_64_and_mapped_ipv4_as_ipv4() {
        let gate = Gate::new(SMALL);
        let _a = gate.enter(ip("2001:db8:1:2::1")).unwrap();
        let _b = gate.enter(ip("2001:db8:1:2:ffff::9")).unwrap();
        assert!(gate.enter(ip("2001:db8:1:2:abcd::7")).is_none(), "one /64");
        assert!(gate.enter(ip("2001:db8:1:3::1")).is_some(), "the next /64");
        let gate = Gate::new(SMALL);
        let _c = gate.enter(ip("::ffff:192.0.2.1")).unwrap();
        let _d = gate.enter(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))).unwrap();
        assert!(gate.enter(ip("192.0.2.1")).is_none(), "one IPv4 address");
    }
}
