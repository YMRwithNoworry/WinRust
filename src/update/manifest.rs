//! Release manifests list the SHA-256 hashes of the published executables. The manifest and files come from the same
//! GitHub release over HTTPS. Also a test target (no crate:: imports here).
//!
//!   winrust-manifest 1
//!   version v0.5.4
//!   <sha256 hex> <file name>      one line per released exe
use sha2::{Digest, Sha256};

pub(crate) struct Manifest {
    pub version: String,
    pub files: Vec<(String, String)>, // (sha256 hex lower-case, file name)
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// `v0.5.4` -> [0, 5, 4]; compared lexicographically.
pub(crate) fn ver(s: &str) -> Option<Vec<u64>> {
    s.strip_prefix('v')?.split('.').map(|p| p.parse().ok()).collect()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// Reads an unsigned release manifest. Every downloaded executable is checked against its listed SHA-256.
pub(crate) fn parse_unsigned(text: &[u8]) -> Result<Manifest, String> {
    parse(std::str::from_utf8(text).map_err(|_| "manifest is not UTF-8")?)
}

/// A name ends up in a path and a URL: plain file names only.
fn safe_name(n: &str) -> bool {
    n.to_ascii_lowercase().ends_with(".exe") && !n.contains("..") && !n.starts_with(' ') && n.chars().all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
}

fn parse(text: &str) -> Result<Manifest, String> {
    let mut lines = text.lines().map(str::trim_end).filter(|l| !l.is_empty());
    if lines.next() != Some("winrust-manifest 1") {
        return Err("not a WinRust manifest".into());
    }
    let version = lines.next().and_then(|l| l.strip_prefix("version ")).filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))).ok_or("manifest has no version")?;
    let mut files = vec![];
    for l in lines {
        let (sha, name) = l.split_once(' ').ok_or_else(|| format!("bad manifest line: {l}"))?;
        if sha.len() != 64 || unhex(sha).is_none() || !safe_name(name) {
            return Err(format!("bad manifest line: {l}"));
        }
        files.push((sha.to_ascii_lowercase(), name.to_string()));
    }
    Ok(Manifest { version: version.to_string(), files })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "winrust-manifest 1\nversion v0.5.4\n\
        e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 topbar.exe\n\
        e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 Task manager.exe\n";

    #[test]
    fn unsigned_manifest_is_read() {
        let m = parse_unsigned(GOOD.as_bytes()).unwrap();
        assert_eq!(m.version, "v0.5.4");
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.files[1].1, "Task manager.exe");
        assert_eq!(sha256_hex(b""), m.files[0].0);
    }

    #[test]
    fn malformed_manifest_is_refused() {
        assert!(parse_unsigned(b"not a manifest").is_err());
        assert!(parse_unsigned(&[0xff]).is_err());
    }

    #[test]
    fn unsafe_names_are_refused() {
        for bad in [r"..\x.exe", "a/b.exe", "evil.dll", r"C:\x.exe"] {
            let text = format!("winrust-manifest 1\nversion v1\n{} {bad}\n", "0".repeat(64));
            assert!(parse_unsigned(text.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(ver("v0.10.0") > ver("v0.9.9"));
        assert!(ver("v0.5.4") == ver("v0.5.4"));
        assert_eq!(ver("0.5.4"), None);
        assert_eq!(ver("v1.x"), None);
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(unhex(&hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
