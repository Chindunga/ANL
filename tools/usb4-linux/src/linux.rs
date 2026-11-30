//! Linux-owned USB4 fabric, accessed only through the Thunderbolt sysfs ABI.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

struct LinuxFabric<'a> {
    bus: &'a Path,
    devices: &'a Path,
}

/// Hold the directory open across reads and the write. A later device that
/// reuses its bus name must not redirect this request to a different router.
struct Node {
    dir: File,
    path: PathBuf,
    identity: (u64, u64),
}

impl Node {
    fn fd_path(dir: &File) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
    }

    fn attr(&self, name: &str) -> PathBuf {
        Self::fd_path(&self.dir).join(name)
    }

    fn read(&self, name: &str) -> Result<String> {
        let mut value = String::new();
        File::open(self.attr(name))
            .and_then(|f| f.take(257).read_to_string(&mut value))
            .map_err(|e| format!("cannot read {name}: {e}"))?;
        if value.len() > 256 {
            return Err(format!("oversized value for {name}"));
        }
        Ok(value.trim().to_owned())
    }
}

fn domain_number(name: &str) -> Option<u32> {
    let value: u32 = name.parse().ok()?;
    (value.to_string() == name).then_some(value)
}

fn router_domain(name: &str) -> Option<u32> {
    let (domain, route) = name.split_once('-')?;
    let value = u64::from_str_radix(route, 16).ok()?;
    if value == 0 || format!("{value:x}") != route {
        return None;
    }
    domain_number(domain)
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && value.bytes().any(|b| b != b'-' && b != b'0')
}

impl LinuxFabric<'_> {
    fn node(&self, name: &str) -> Result<Node> {
        let dir =
            File::open(self.bus.join(name)).map_err(|e| format!("cannot open {name}: {e}"))?;
        let meta = dir
            .metadata()
            .map_err(|e| format!("cannot identify {name}: {e}"))?;
        let path = fs::read_link(Node::fd_path(&dir))
            .map_err(|e| format!("cannot resolve {name}: {e}"))?;
        if !meta.is_dir()
            || !path.starts_with(self.devices)
            || path.file_name().and_then(|s| s.to_str()) != Some(name)
        {
            return Err(format!(
                "{name} does not resolve to the expected Linux device"
            ));
        }
        Ok(Node {
            dir,
            path,
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn same_node(&self, name: &str, expected: &Node) -> Result<()> {
        let current = self.node(name)?;
        if current.identity != expected.identity || current.path != expected.path {
            return Err(format!("{name} changed during the authorization request"));
        }
        Ok(())
    }

    fn inspect(&self) -> Result<String> {
        let entries = match fs::read_dir(self.bus) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(
                    "Linux Thunderbolt sysfs bus unavailable; no authorization attempted".into(),
                )
            }
            Err(e) => return Err(format!("cannot read Linux Thunderbolt bus: {e}")),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot enumerate Thunderbolt bus: {e}"))?;
            if let Ok(name) = entry.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort_unstable();
        let mut lines = Vec::new();
        for name in &names {
            if name
                .strip_prefix("domain")
                .and_then(domain_number)
                .is_none()
            {
                continue;
            }
            let domain = self.node(name)?;
            let security = match domain.read("security").as_deref() {
                Ok("none") => "none",
                Ok("user") => "user",
                Ok("secure") => "secure",
                Ok("dponly") => "dponly",
                Ok("usbonly") => "usbonly",
                Ok("nopcie") => "nopcie",
                _ => "unknown",
            };
            let dma = match domain.read("iommu_dma_protection").as_deref() {
                Ok("1") => "active",
                Ok("0") => "inactive",
                _ => "unknown",
            };
            lines.push(format!(
                "{name}: security={security}, IOMMU DMA protection={dma}"
            ));
        }
        for name in &names {
            if router_domain(name).is_none() {
                continue;
            }
            let router = self.node(name)?;
            let id = router.read("unique_id").ok().filter(|id| valid_uuid(id));
            let auth = match router.read("authorized").as_deref() {
                Ok("0") => "no",
                Ok("1") => "yes",
                Ok("2") => "yes (challenge)",
                _ => "unknown",
            };
            lines.push(format!(
                "{name}: UUID={}, authorized={auth}",
                id.as_deref().unwrap_or("unknown")
            ));
        }
        if lines.is_empty() {
            lines.push("No Linux Thunderbolt domains or routers detected".into());
        }
        Ok(lines.join("\n"))
    }

    fn protected_domain(domain: &Node) -> Result<()> {
        if domain.read("security")? != "secure" {
            return Err(
                "domain does not expose Linux secure-connect mode; refusing UUID-only approval"
                    .into(),
            );
        }
        if domain.read("iommu_dma_protection")? != "1" {
            return Err("Linux does not report active IOMMU DMA protection for this domain".into());
        }
        Ok(())
    }

    fn check_router(router: &Node, uuid: &str) -> Result<()> {
        let live = router.read("unique_id")?;
        if !valid_uuid(&live) || !live.eq_ignore_ascii_case(uuid) {
            return Err("router UUID does not match the connected Linux device".into());
        }
        Ok(())
    }

    fn authorize(&self, name: &str, uuid: &str) -> Result<String> {
        let number = router_domain(name)
            .ok_or("expected a Linux router name such as 0-3 (not the host router)")?;
        if !valid_uuid(uuid) {
            return Err("expected a nonzero router UUID".into());
        }
        let domain_name = format!("domain{number}");
        let domain = self.node(&domain_name)?;
        let router = self.node(name)?;
        if !router.path.starts_with(&domain.path) {
            return Err("router is not a descendant of the selected Thunderbolt domain".into());
        }
        Self::protected_domain(&domain)?;
        Self::check_router(&router, uuid)?;
        if router.read("authorized")? != "0" {
            return Err(
                "router is already authorized or its state is unknown; no request sent".into(),
            );
        }
        let mut auth = OpenOptions::new()
            .write(true)
            .open(router.attr("authorized"))
            .map_err(|e| format!("cannot open the protected authorization attribute: {e}"))?;
        self.same_node(&domain_name, &domain)?;
        self.same_node(name, &router)?;
        Self::check_router(&router, uuid)?;
        if router.read("authorized")? != "0" {
            return Err("router authorization state changed; no request sent".into());
        }
        Self::protected_domain(&domain)?;
        // Linux's secure challenge path, not ordinary approval (1). This tool
        // never provisions, reads or displays a key. No automatic retries.
        let n = auth
            .write(b"2\n")
            .map_err(|e| format!("Linux rejected the secure challenge request: {e}"))?;
        if n != 2 {
            return Err("Linux returned a short write; authorization state is unconfirmed".into());
        }

        let confirmed = self
            .same_node(&domain_name, &domain)
            .and_then(|()| self.same_node(name, &router))
            .and_then(|()| Self::protected_domain(&domain))
            .and_then(|()| Self::check_router(&router, uuid))
            .and_then(|()| router.read("authorized"));
        match confirmed {
            Ok(state) if state == "2" => Ok(format!("{name}: Linux confirmed secure-challenge authorization with IOMMU DMA protection reported active")),
            Ok(state) => Err(format!("Linux accepted the write but reported authorized={state}; outcome unconfirmed")),
            Err(e) => Err(format!("Linux accepted the write but post-check failed ({e}); outcome unconfirmed")),
        }
    }
}

pub fn run(args: &[&str]) -> Result<String> {
    const USAGE: &str =
        "usage: aurora-usb4-linux [status | authorize <linux-router-name> <router-UUID>]";
    let fabric = LinuxFabric {
        bus: Path::new("/sys/bus/thunderbolt/devices"),
        devices: Path::new("/sys/devices"),
    };
    match args {
        [] | ["status"] => fabric.inspect(),
        ["-h" | "--help"] => Ok(USAGE.into()),
        ["authorize", router, uuid] => fabric.authorize(router, uuid),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::symlink,
        sync::atomic::{AtomicUsize, Ordering},
    };
    const UUID: &str = "11223344-5566-7788-99aa-bbccddeeff00";
    const OTHER: &str = "11223344-5566-7788-99aa-bbccddeeff01";
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture {
        base: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "aura-usb4-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&base).unwrap();
            let base = fs::canonicalize(base).unwrap();
            let domain = base.join("nodes/domain0");
            let router = domain.join("0-0/0-3");
            fs::create_dir_all(&router).unwrap();
            fs::create_dir(base.join("bus")).unwrap();
            symlink(&domain, base.join("bus/domain0")).unwrap();
            symlink(&router, base.join("bus/0-3")).unwrap();
            fs::write(domain.join("security"), "secure\n").unwrap();
            fs::write(domain.join("iommu_dma_protection"), "1\n").unwrap();
            fs::write(router.join("unique_id"), UUID).unwrap();
            fs::write(router.join("authorized"), "0\n").unwrap();
            Self { base }
        }
        fn authorized(&self) -> String {
            fs::read_to_string(self.base.join("nodes/domain0/0-0/0-3/authorized")).unwrap()
        }
        fn with<R>(&self, f: impl FnOnce(LinuxFabric<'_>) -> R) -> R {
            f(LinuxFabric {
                bus: &self.base.join("bus"),
                devices: &self.base.join("nodes"),
            })
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn status_is_read_only_and_success_writes_only_the_challenge_value() {
        let fx = Fixture::new();
        fx.with(|f| {
            let report = f.inspect().unwrap();
            assert!(report.contains("IOMMU DMA protection=active"));
            assert!(report.contains(UUID));
            assert_eq!(fx.authorized(), "0\n");
            assert!(f
                .authorize("0-3", UUID)
                .unwrap()
                .contains("confirmed secure-challenge"));
            assert_eq!(fx.authorized(), "2\n");
            assert!(f
                .authorize("0-3", UUID)
                .unwrap_err()
                .contains("already authorized"));
        });
    }

    #[test]
    fn missing_disabled_or_malformed_iommu_state_never_writes() {
        let fx = Fixture::new();
        let flag = fx.base.join("nodes/domain0/iommu_dma_protection");
        for bad in ["0\n", "01", "active", "1\n0"] {
            fs::write(&flag, bad).unwrap();
            assert!(fx.with(|f| f.authorize("0-3", UUID)).is_err());
            assert_eq!(fx.authorized(), "0\n");
        }
        fs::remove_file(flag).unwrap();
        assert!(fx.with(|f| f.authorize("0-3", UUID)).is_err());
        assert_eq!(fx.authorized(), "0\n");
    }

    #[test]
    fn rejects_unverified_or_unsafe_requests_without_ordinary_approval() {
        let fx = Fixture::new();
        fx.with(|f| {
            for name in ["../0-3", "0-0", "0-03", "domain0", "0-ff"] {
                assert!(f.authorize(name, UUID).is_err());
            }
            assert!(f.authorize("0-3", OTHER).is_err());
            assert!(f
                .authorize("0-3", "00000000-0000-0000-0000-000000000000")
                .is_err());
            fs::write(fx.base.join("nodes/domain0/security"), "user\n").unwrap();
            assert!(f.authorize("0-3", UUID).unwrap_err().contains("UUID-only"));
            assert_eq!(fx.authorized(), "0\n");
        });
    }

    #[test]
    fn enforces_domain_association_and_detects_reused_router_names() {
        let fx = Fixture::new();
        fx.with(|f| {
            let old = f.node("0-3").unwrap();
            let other = fx.base.join("nodes/domain1/0-3");
            fs::create_dir_all(&other).unwrap();
            fs::remove_file(f.bus.join("0-3")).unwrap();
            symlink(&other, f.bus.join("0-3")).unwrap();
            assert!(f.same_node("0-3", &old).is_err());
            assert!(f
                .authorize("0-3", UUID)
                .unwrap_err()
                .contains("not a descendant"));
            assert_eq!(fx.authorized(), "0\n");
        });
    }
}
