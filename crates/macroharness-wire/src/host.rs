//! the Mac the harness runs on, as `hello` names it: a stable `id` (the
//! same for every harness on the Mac, across launches, reboots and
//! networks) and its computer `name`, for a client grouping windows by Mac

use std::process::{Command, Stdio};

use crate::wire::Host;

/// the Mac's id and name, each when it can be read; none when neither can
pub fn detect() -> Option<Host> {
    let uuid = run("ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])
        .and_then(|out| platform_uuid(&out).map(str::to_owned));
    let name = run("scutil", &["--get", "ComputerName"]);
    host(uuid.as_deref(), name.as_deref())
}

/// a host from what could be read: `id` hashes the hardware UUID, so the
/// raw UUID never goes on the wire
pub fn host(uuid: Option<&str>, name: Option<&str>) -> Option<Host> {
    let id = uuid.map(id_of);
    let name = name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    (id.is_some() || name.is_some()).then_some(Host { id, name })
}

/// `IOPlatformUUID`'s value in `ioreg -rd1 -c IOPlatformExpertDevice`'s output
pub fn platform_uuid(ioreg: &str) -> Option<&str> {
    ioreg
        .lines()
        .find_map(|line| line.trim().strip_prefix("\"IOPlatformUUID\""))
        .and_then(|rest| rest.trim().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"'))
        .filter(|value| !value.is_empty())
}

/// the id for a hardware UUID: FNV-1a (64-bit) of its upper-case text, as
/// 16 lower-case hex digits
pub fn id_of(uuid: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hash = uuid
        .trim()
        .to_ascii_uppercase()
        .bytes()
        .fold(OFFSET, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        });
    format!("{hash:016x}")
}

/// a command's standard output, trimmed, if it ran and succeeded
fn run(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IOREG: &str = r#"+-o J613AP  <class IOPlatformExpertDevice, id 0x100000213, registered, matched, active, busy 0 (13 ms), retain 39>
    {
      "IOPlatformSerialNumber" = "XXXXXXXXXX"
      "IOPlatformUUID" = "12345678-68F1-58B5-B182-AEB61B496BDF"
      "model" = <"Mac15,12">
    }
"#;

    #[test]
    fn the_uuid_is_read_from_ioregs_output() {
        assert_eq!(
            platform_uuid(IOREG),
            Some("12345678-68F1-58B5-B182-AEB61B496BDF")
        );
        assert_eq!(platform_uuid("{\n  \"model\" = <\"Mac15,12\">\n}"), None);
        assert_eq!(platform_uuid("  \"IOPlatformUUID\" = \"\""), None);
    }

    #[test]
    fn the_id_is_a_stable_hash_of_the_uuid_whatever_its_case() {
        // FNV-1a 64's published check values
        assert_eq!(id_of(""), "cbf29ce484222325");
        assert_eq!(id_of("A"), "af63fc4c860222ec");
        let id = id_of("12345678-68F1-58B5-B182-AEB61B496BDF");
        assert_eq!(id.len(), 16);
        assert_eq!(id, id_of(" 12345678-68f1-58b5-b182-aeb61b496bdf\n"));
        assert_ne!(id, id_of("12345678-68F1-58B5-B182-AEB61B496BDE"));
    }

    #[test]
    fn a_value_that_cant_be_read_is_left_out() {
        let uuid = Some("12345678-68F1-58B5-B182-AEB61B496BDF");
        assert_eq!(
            host(uuid, Some("My MacBook Air\n")),
            Some(Host {
                id: uuid.map(id_of),
                name: Some("My MacBook Air".into())
            })
        );
        assert_eq!(
            host(None, Some("Air")),
            Some(Host {
                id: None,
                name: Some("Air".into())
            })
        );
        assert_eq!(host(uuid, Some(" ")).unwrap().name, None);
        assert_eq!(host(None, None), None);
    }

    #[test]
    fn this_mac_is_detected() {
        // where ioreg and scutil exist (macOS), both are read
        if cfg!(target_os = "macos") {
            let host = detect().expect("a host");
            assert_eq!(host.id.as_deref().map(str::len), Some(16));
            assert!(host.name.is_some());
        }
    }
}
