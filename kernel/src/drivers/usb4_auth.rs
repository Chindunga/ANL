//! Policy for OS-created USB4 PCIe tunnels. No firmware or MMIO operations.
//! Shell operands select a host and router; only a kernel connection manager
//! can report a live connection, identity verification and DMA isolation.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouterId([u8; 16]);

impl RouterId {
    pub fn parse(s: &str) -> Option<Self> {
        let mut id = [0; 16];
        let mut n = 0;
        if s.len() != 36 { return None; }
        for (i, c) in s.bytes().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if c != b'-' { return None; }
            } else {
                let hex = (c as char).to_digit(16)? as u8;
                id[n / 2] = (id[n / 2] << 4) | hex;
                n += 1;
            }
        }
        (id != [0; 16]).then_some(Self(id))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Connection {
    pub id: RouterId,
    pub generation: u64,
    pub identity_verified: bool,
    pub dma_isolated: bool,
}

/// Trusted, controller-scoped backend. Activation must atomically recheck
/// the generation, identity and DMA isolation against the live connection
/// (and keep isolation active for the entire tunnel lifetime).
pub trait Fabric {
    fn connected(&mut self, id: RouterId) -> Option<Connection>;
    fn activate(&mut self, connection: Connection) -> Result<(), Denied>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied { AdminOnly, NoHost, NoManager, NoRouter, Identity, Dma, ConnectionChanged }

impl Denied {
    pub fn reason(self) -> &'static str {
        match self {
            Self::AdminOnly => "only the admin can authorize a USB4 PCIe tunnel",
            Self::NoHost => "USB4 host not detected",
            Self::NoManager => "no USB4 connection manager or DMA isolation backend",
            Self::NoRouter => "router is not connected",
            Self::Identity => "router identity is not verified",
            Self::Dma => "DMA isolation is not active for this router",
            Self::ConnectionChanged => "router connection or isolation changed",
        }
    }
}

pub fn authorize(admin: bool, host_detected: bool, fabric: Option<&mut dyn Fabric>, id: RouterId) -> Result<(), Denied> {
    if !admin { return Err(Denied::AdminOnly); }
    if !host_detected { return Err(Denied::NoHost); }
    let fabric = fabric.ok_or(Denied::NoManager)?;
    let connection = fabric.connected(id).ok_or(Denied::NoRouter)?;
    if connection.id != id || !connection.identity_verified { return Err(Denied::Identity); }
    if !connection.dma_isolated { return Err(Denied::Dma); }
    fabric.activate(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "11223344-5566-7788-99aa-bbccddeeff00";

    struct Mock { router: Option<Connection>, changed: bool, activated: bool, looked_up: bool }
    impl Fabric for Mock {
        fn connected(&mut self, _: RouterId) -> Option<Connection> {
            self.looked_up = true;
            self.router
        }
        fn activate(&mut self, c: Connection) -> Result<(), Denied> {
            if self.changed || self.router != Some(c) { return Err(Denied::ConnectionChanged); }
            self.activated = true;
            Ok(())
        }
    }

    #[test]
    fn parses_only_nonzero_router_uuids() {
        assert_eq!(RouterId::parse(UUID), RouterId::parse("11223344-5566-7788-99AA-BBCCDDEEFF00"));
        for bad in ["112233445566778899aabbccddeeff00", "00000000-0000-0000-0000-000000000000",
                    "11223344_5566-7788-99aa-bbccddeeff00", "11223344-5566-7788-99aa-bbccddeeff0g"] {
            assert_eq!(RouterId::parse(bad), None);
        }
    }

    #[test]
    fn never_asks_backend_without_admin_and_live_host() {
        let id = RouterId::parse(UUID).unwrap();
        let mut f = Mock { router: None, changed: false, activated: false, looked_up: false };
        assert_eq!(authorize(false, true, Some(&mut f), id), Err(Denied::AdminOnly));
        assert_eq!(authorize(true, false, Some(&mut f), id), Err(Denied::NoHost));
        assert!(!f.looked_up);
        assert_eq!(authorize(true, true, None, id), Err(Denied::NoManager));
        assert_eq!(authorize(true, true, Some(&mut f), id), Err(Denied::NoRouter));
        assert!(!f.activated);
    }

    #[test]
    fn only_verified_isolated_current_router_can_activate() {
        let id = RouterId::parse(UUID).unwrap();
        let other = RouterId::parse("11223344-5566-7788-99aa-bbccddeeff01").unwrap();
        let good = Connection { id, generation: 1, identity_verified: true, dma_isolated: true };
        let mut f = Mock { router: None, changed: false, activated: false, looked_up: false };
        for (router, expected) in [
            (Connection { id: other, ..good }, Denied::Identity),
            (Connection { identity_verified: false, ..good }, Denied::Identity),
            (Connection { dma_isolated: false, ..good }, Denied::Dma),
        ] {
            f.router = Some(router);
            assert_eq!(authorize(true, true, Some(&mut f), id), Err(expected));
            assert!(!f.activated);
        }
        f.router = Some(good);
        f.changed = true;
        assert_eq!(authorize(true, true, Some(&mut f), id), Err(Denied::ConnectionChanged));
        assert!(!f.activated);
        f.changed = false;
        assert!(authorize(true, true, Some(&mut f), id).is_ok());
        assert!(f.activated);
    }
}
