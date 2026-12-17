//! Port of tls.go: the self-signed certificate `-addr` serves when no -tls-cert is given.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context as _};
use sha2::{Digest, Sha256};

pub const SELF_SIGNED_LIFE: Duration = Duration::from_secs(397 * 24 * 3600);
pub const SELF_SIGNED_RENEWAL: Duration = Duration::from_secs(30 * 24 * 3600);

/// A certificate and key that were read and checked (Go's tls.LoadX509KeyPair).
pub struct KeyPair {
    /// DER of every certificate in the chain, leaf first.
    pub chain: Vec<Vec<u8>>,
    pub key_der: Vec<u8>,
}

/// Uppercase hex SHA-256 of the DER, colon separated.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

pub fn parse_ip(s: &str) -> Option<IpAddr> {
    // Go's net.ParseIP takes no brackets or zones.
    s.parse::<IpAddr>().ok()
}

pub fn cert_names(host: &str) -> Vec<String> {
    let mut names: Vec<String> = vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
    match parse_ip(host) {
        Some(ip) if ip.is_unspecified() => {}
        _ => {
            append_new(&mut names, host);
            return names;
        }
    }
    if let Some(h) = hostname() {
        append_new(&mut names, &h);
    }
    for ip in interface_addrs() {
        if !is_link_local_unicast(&ip) {
            append_new(&mut names, &ip.to_string());
        }
    }
    names
}

fn append_new(names: &mut Vec<String>, n: &str) {
    if !n.is_empty() && !names.iter().any(|x| x == n) {
        names.push(n.to_string());
    }
}

fn is_link_local_unicast(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_link_local(),
        IpAddr::V6(v) => (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

pub fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buf is valid for buf.len() bytes.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return None;
    }
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..n]).into_owned()).filter(|s| !s.is_empty())
}

/// The addresses of every interface (Go's net.InterfaceAddrs).
pub fn interface_addrs() -> Vec<IpAddr> {
    let mut out = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills ifap with a list we free with freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut p = ifap;
        while !p.is_null() {
            let a = (*p).ifa_addr;
            if !a.is_null() {
                match (*a).sa_family as i32 {
                    libc::AF_INET => {
                        let sin = &*(a as *const libc::sockaddr_in);
                        out.push(IpAddr::from(u32::from_be(sin.sin_addr.s_addr).to_be_bytes()));
                    }
                    libc::AF_INET6 => {
                        let sin6 = &*(a as *const libc::sockaddr_in6);
                        out.push(IpAddr::from(sin6.sin6_addr.s6_addr));
                    }
                    _ => {}
                }
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

/// Returns the cert and key files in `dir`, making a new pair unless the old one still covers
/// `names` and is not close to expiry.
pub fn ensure_self_signed(dir: &Path, names: &[String], now: SystemTime) -> anyhow::Result<(PathBuf, PathBuf)> {
    let cert_file = dir.join("cert.pem");
    let key_file = dir.join("key.pem");
    if self_signed_still_good(&cert_file, &key_file, names, now) {
        return Ok((cert_file, key_file));
    }
    mkdir_all(dir, 0o700)?;
    let (cert_pem, key_pem) = new_self_signed(names, now)?;
    write_file(&key_file, key_pem.as_bytes(), 0o600)?;
    write_file(&cert_file, cert_pem.as_bytes(), 0o644)?;
    Ok((cert_file, key_file))
}

fn mkdir_all(p: &Path, mode: u32) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(mode);
    }
    let _ = mode;
    b.create(p)
}

/// Go's os.WriteFile: the mode applies only when the file is created.
fn write_file(p: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(mode);
    }
    let _ = mode;
    use std::io::Write;
    o.open(p)?.write_all(data)
}

fn to_offset(t: SystemTime) -> time::OffsetDateTime {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
}

pub fn new_self_signed(names: &[String], now: SystemTime) -> anyhow::Result<(String, String)> {
    use rcgen::{CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyUsagePurpose, SanType, SerialNumber};
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let mut serial = [0u8; 16];
    getrandom(&mut serial)?;
    serial[0] &= 0x7f; // positive, like rand.Int below 2^128
    let mut p = CertificateParams::default();
    p.serial_number = Some(SerialNumber::from_slice(&serial));
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Switchboard");
    p.distinguished_name = dn;
    p.not_before = to_offset(now - Duration::from_secs(3600));
    p.not_after = to_offset(now + SELF_SIGNED_LIFE);
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.is_ca = IsCa::ExplicitNoCa;
    for n in names {
        match parse_ip(n) {
            Some(ip) => p.subject_alt_names.push(SanType::IpAddress(ip)),
            None => p.subject_alt_names.push(SanType::DnsName(n.as_str().try_into()?)),
        }
    }
    let cert = p.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem()))
}

fn getrandom(buf: &mut [u8]) -> anyhow::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)?;
    Ok(())
}

/// Go's tls.LoadX509KeyPair: reads both files and checks that the key belongs to the leaf.
pub fn load_key_pair(cert_file: &Path, key_file: &Path) -> anyhow::Result<KeyPair> {
    let cert_pem = std::fs::read(cert_file).with_context(|| format!("open {}", cert_file.display()))?;
    let key_pem = std::fs::read(key_file).with_context(|| format!("open {}", key_file.display()))?;
    let chain: Vec<Vec<u8>> = rustls_pemfile::certs(&mut &cert_pem[..])
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow!("tls: failed to read certificate: {e}"))?
        .into_iter()
        .map(|c| c.as_ref().to_vec())
        .collect();
    if chain.is_empty() {
        bail!("tls: failed to find any PEM data in certificate input");
    }
    let key = rustls_pemfile::private_key(&mut &key_pem[..])
        .map_err(|e| anyhow!("tls: failed to read private key: {e}"))?
        .ok_or_else(|| anyhow!("tls: failed to find any PEM data in key input"))?;
    let signer = rustls::crypto::ring::sign::any_supported_type(&key).map_err(|e| anyhow!("tls: failed to parse private key: {e}"))?;
    let (_, leaf) = x509_parser::parse_x509_certificate(&chain[0]).map_err(|e| anyhow!("x509: {e}"))?;
    match signer.public_key() {
        Some(spki) if spki.as_ref() == leaf.tbs_certificate.subject_pki.raw => {}
        Some(_) => bail!("tls: private key does not match public key"),
        None => {}
    }
    Ok(KeyPair { chain, key_der: key.secret_der().to_vec() })
}

pub fn self_signed_still_good(cert_file: &Path, key_file: &Path, names: &[String], now: SystemTime) -> bool {
    let Ok(pair) = load_key_pair(cert_file, key_file) else { return false };
    let Ok((_, c)) = x509_parser::parse_x509_certificate(&pair.chain[0]) else { return false };
    let now_s = to_offset(now).unix_timestamp();
    let nb = c.validity().not_before.timestamp();
    let na = c.validity().not_after.timestamp();
    if now_s < nb || now_s + SELF_SIGNED_RENEWAL.as_secs() as i64 > na {
        return false;
    }
    names.iter().all(|n| verify_hostname(&c, n))
}

/// Go's (*x509.Certificate).VerifyHostname, for the SAN cases Switchboard makes.
fn verify_hostname(c: &x509_parser::certificate::X509Certificate<'_>, host: &str) -> bool {
    use x509_parser::extensions::GeneralName;
    let sans: Vec<GeneralName<'_>> = match c.subject_alternative_name() {
        Ok(Some(ext)) => ext.value.general_names.clone(),
        _ => Vec::new(),
    };
    let candidate = host.trim_start_matches('[').trim_end_matches(']');
    if let Some(ip) = parse_ip(candidate) {
        return sans.iter().any(|g| match g {
            GeneralName::IPAddress(b) => match (b.len(), ip) {
                (4, IpAddr::V4(v)) => b == &v.octets(),
                (16, IpAddr::V6(v)) => b == &v.octets(),
                (16, IpAddr::V4(v)) => b == &v.to_ipv6_mapped().octets(),
                (4, IpAddr::V6(v)) => v.to_ipv4_mapped().map(|x| b == &x.octets()).unwrap_or(false),
                _ => false,
            },
            _ => false,
        });
    }
    let want = host.trim_end_matches('.').to_ascii_lowercase();
    sans.iter().any(|g| match g {
        GeneralName::DNSName(d) => match_host(&d.to_ascii_lowercase(), &want),
        _ => false,
    })
}

fn match_host(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim_end_matches('.');
    if pattern.is_empty() || host.is_empty() {
        return false;
    }
    let pp: Vec<&str> = pattern.split('.').collect();
    let hp: Vec<&str> = host.split('.').collect();
    if pp.len() != hp.len() {
        return false;
    }
    pp.iter().zip(hp.iter()).enumerate().all(|(i, (p, h))| (i == 0 && *p == "*") || p == h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn self_signed_print(dir: &Path, names: &[String], now: SystemTime) -> String {
        let (c, k) = ensure_self_signed(dir, names, now).unwrap();
        fingerprint(&load_key_pair(&c, &k).unwrap().chain[0])
    }

    #[test]
    fn self_signed_reuse() {
        let t = temp_dir();
        let dir = t.path().join("tls");
        let now = SystemTime::now();
        let names: Vec<String> = ["localhost", "127.0.0.1", "heart-of-gold.local"].iter().map(|s| s.to_string()).collect();
        let first = self_signed_print(&dir, &names, now);
        assert_eq!(self_signed_print(&dir, &names, now + Duration::from_secs(24 * 3600)), first, "a second start made a new certificate");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(dir.join("key.pem")).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o600, "key file mode {m:o}");
        }
        let mut more = names.clone();
        more.push("magrathea.local".into());
        assert_ne!(self_signed_print(&dir, &more, now), first, "a new host name kept a certificate that does not cover it");
        let moved = self_signed_print(&dir, &names, now);
        assert_ne!(
            self_signed_print(&dir, &names, now + SELF_SIGNED_LIFE - SELF_SIGNED_RENEWAL / 2),
            moved,
            "a certificate close to expiry was kept"
        );
    }

    #[test]
    fn a_mismatched_key_is_refused() {
        let t = temp_dir();
        let (c1, _) = ensure_self_signed(&t.path().join("a"), &["localhost".into()], SystemTime::now()).unwrap();
        let (_, k2) = ensure_self_signed(&t.path().join("b"), &["localhost".into()], SystemTime::now()).unwrap();
        let err = load_key_pair(&c1, &k2).err().unwrap().to_string();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn cert_names_for_hosts() {
        assert_eq!(cert_names("127.0.0.1"), vec!["localhost", "127.0.0.1", "::1"]);
        assert_eq!(cert_names("deep-thought.local"), vec!["localhost", "127.0.0.1", "::1", "deep-thought.local"]);
        let any = cert_names("0.0.0.0");
        assert!(any.len() >= 3 && !any.iter().any(|n| n.starts_with("fe80")), "{any:?}");
    }

    #[test]
    fn fingerprint_format() {
        let f = fingerprint(b"x");
        assert_eq!(f.len(), 32 * 3 - 1);
        assert!(f.starts_with("2D:71:16:42"), "{f}");
    }
}
