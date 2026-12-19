//! Update check and one-click update from this project's GitHub releases.
//!
//! Everything goes over WinHTTP with TLS pinned to a few certificate
//! authorities' keys (`PINS`). After Windows has validated a server's
//! certificate chain, at least one certificate above the server's own must
//! carry a pinned key, or the connection is refused before anything is read
//! or any redirect followed. So a root certificate added on this PC (TLS
//! inspection, malware) or a mis-issued certificate from another CA can't
//! serve a fake update. There is no unpinned fallback.
//!
//! An installer is only run once its SHA-256 matches the release's
//! `SHA256SUMS.txt`, both fetched over pinned connections.

use std::ffi::c_void;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_CONNECT_TIMEOUT,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_OPTION_SERVER_CERT_CHAIN_CONTEXT,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpQueryOption,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_SHA256_ALG_HANDLE, BCryptHash, CERT_CHAIN_CONTEXT, CertFreeCertificateChain,
};
use windows::core::{HSTRING, PCWSTR, w};

pub const REPO: &str = "ejpo/Affinity";

/// Hosts a request may reach: the API, release download links, and the
/// hosts those downloads redirect to.
const HOSTS: &[&str] =
    &["api.github.com", "github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"];
const MAX_REDIRECTS: usize = 5;

/// SHA-256 of each pinned CA's public key (the certificate's
/// subjectPublicKey bits), so a re-issued or cross-signed copy of the same
/// root still matches. Checked against the live chains in December 2026:
/// api.github.com and github.com chain to Sectigo (USERTrust ECC via
/// Sectigo E46); release downloads redirect to
/// release-assets.githubusercontent.com, which chains to Let's Encrypt
/// (ISRG Root X1 via Root YR). The RSA siblings and GitHub's previous CA
/// (DigiCert) are included so a switch between them doesn't break
/// updates. Changing this list needs a release, installed by hand if a CA
/// change has already broken the updater.
const PINS: &[(&str, &str)] = &[
    ("USERTrust ECC Certification Authority", "50933614e846f5a4cd6343e0e2182a8cdcd9fe540188c191c4f0f9636fded1bc"),
    ("Sectigo Public Server Authentication Root E46", "11db2f972b457f86bf3be8423f00571458b8e91297aa2bc2005fa63bbb3ee4d8"),
    ("USERTrust RSA Certification Authority", "8208c60276629cf6037991c6f91b3614743ace21a36da392705e7d841b4fd740"),
    ("Sectigo Public Server Authentication Root R46", "1627e128b8784459cafc60c7e22a6caf172b14b0c931359369a3061bed90c33d"),
    ("ISRG Root X1", "f4593a1e07cc9cceffbed9c11dc5218356f7814d9b22949de745e629990c6c60"),
    ("ISRG Root X2", "f901edd23d48801afcf02b22486d7deca46c6c0969ad00e885cbe87b565ae396"),
    ("ISRG Root YR", "dee75b60d0226d40287d3f0d01fea4b552b45194a312117df6447286dc89db23"),
    ("DigiCert Global Root G2", "93336939b223ecf6b3a33598be91ad79f8ab826693f8ac50cd827008eca78968"),
    ("DigiCert Global Root G3", "ca1dc106820832dca1b2d8eadc1d3575cb77e67878150b3f77a995f198a031f7"),
    ("DigiCert Global Root CA", "94a754d446d0b9bc720c39b6ab737c29c959d82f7836e9b7c578c6d2993edde2"),
];

/// The newest release, as far as Affinity needs it.
#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: (u32, u32, u32),
    /// The installer and the checksums, when the release has them.
    pub setup: Option<Asset>,
    pub sums: Option<Asset>,
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

impl Release {
    /// The release's page, built from the tag rather than taken from the
    /// response.
    pub fn page(&self) -> String {
        format!("https://github.com/{REPO}/releases/tag/{}", self.tag)
    }
}

/// "v1.2.3" or "1.2.3".
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

pub fn current_version() -> (u32, u32, u32) {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

/// Ask GitHub for the latest release. Sends a plain request with a generic
/// user agent and nothing about the user or the PC.
pub fn latest() -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = get(&url, "application/vnd.github+json", 1 << 20)?;
    let json: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("GitHub's answer didn't parse: {e}"))?;
    let tag = json["tag_name"].as_str().ok_or("GitHub's answer has no tag")?.to_string();
    let version = parse_version(&tag).ok_or_else(|| format!("the latest release's tag ({tag}) isn't a version"))?;
    let assets: Vec<Asset> = json["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        name: x["name"].as_str()?.to_string(),
                        url: x["browser_download_url"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let find = |want: &dyn Fn(&str) -> bool| assets.iter().find(|a| want(&a.name)).cloned();
    Ok(Release {
        setup: find(&|n| n.starts_with("Affinity-") && n.ends_with("-setup.exe")),
        sums: find(&|n| n == "SHA256SUMS.txt"),
        tag,
        version,
    })
}

/// Download the release's installer into a new folder under %TEMP% and
/// check it against the release's SHA256SUMS.txt. Returns its path and
/// its SHA-256.
pub fn download_installer(release: &Release) -> Result<(PathBuf, String), String> {
    let setup = release.setup.as_ref().ok_or("this release has no installer")?;
    let sums = release.sums.as_ref().ok_or("this release has no SHA256SUMS.txt, so the installer can't be checked")?;
    if !safe_file_name(&setup.name) {
        return Err(format!("unexpected installer name: {}", setup.name));
    }
    let sums = String::from_utf8(get(&sums.url, "application/octet-stream", 64 << 10)?)
        .map_err(|_| "SHA256SUMS.txt isn't text")?;
    let expected = expected_hash(&sums, &setup.name).ok_or_else(|| format!("SHA256SUMS.txt doesn't list {}", setup.name))?;
    let data = get(&setup.url, "application/octet-stream", 256 << 20)?;
    let actual = hex(&sha256(&data)?);
    if actual != expected {
        return Err(format!("the installer's SHA-256 ({actual}) doesn't match SHA256SUMS.txt ({expected}); not running it"));
    }
    let dir = std::env::temp_dir().join(format!(
        "AffinityTool-update-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    ));
    std::fs::create_dir(&dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let path = dir.join(&setup.name);
    std::fs::write(&path, &data).map_err(|e| format!("couldn't save {}: {e}", path.display()))?;
    Ok((path, expected))
}

/// Lock the downloaded installer against changes, check its hash again
/// through that lock, and run it: the UAC prompt, then a silent update that
/// starts Affinity again when it's done. `Ok(false)` if the user said no at
/// the prompt.
pub fn run_installer(path: &Path, expected: &str) -> Result<bool, String> {
    const FILE_SHARE_READ: u32 = 1;
    // Others may read it (Windows has to, to run it) but not change or
    // delete it while it's open here.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|e| format!("couldn't open {}: {e}", path.display()))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(|e| e.to_string())?;
    if hex(&sha256(&data)?) != expected {
        return Err("the downloaded installer changed after it was checked; not running it".into());
    }
    let args = ["/SILENT".to_string(), "/SUPPRESSMSGBOXES".into(), "/NORESTART".into(), "/UPDATE=1".into()];
    let started = crate::win::run_elevated_nowait(path, &args);
    // Once the installer is running, Windows holds its image open; the
    // lock isn't needed after that.
    drop(file);
    started
}

/// The SHA-256 the release lists for `name`, lower-case hex.
pub fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

fn safe_file_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !name.starts_with('.')
}

pub fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }
        .ok()
        .map_err(|e| format!("SHA-256 failed: {}", e.message()))?;
    Ok(out)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------- pinned HTTPS ----------

/// A WinHTTP handle, closed on drop.
struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void, what: &str) -> Result<Self, String> {
        if h.is_null() {
            Err(format!("{what}: {}", windows::core::Error::from_thread().message()))
        } else {
            Ok(Self(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn set_u32(h: &Handle, option: u32, value: u32) {
    unsafe {
        let _ = WinHttpSetOption(Some(h.0), option, Some(&value.to_ne_bytes()));
    }
}

/// `https://host/path` with a host from `HOSTS`.
fn split_url(url: &str) -> Result<(&str, &str), String> {
    let rest = url.strip_prefix("https://").ok_or_else(|| format!("refusing a non-HTTPS address: {url}"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if !HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Err(format!("refusing an unexpected host: {host}"));
    }
    Ok((host, path))
}

/// GET `url`, following up to `MAX_REDIRECTS` redirects by hand so that
/// every hop is checked against `HOSTS` and `PINS`. At most `limit` bytes.
pub fn get(url: &str, accept: &str, limit: usize) -> Result<Vec<u8>, String> {
    get_pinned(url, accept, limit, PINS)
}

fn get_pinned(url: &str, accept: &str, limit: usize, pins: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let agent = HSTRING::from(format!("AffinityTool-updater/{}", env!("CARGO_PKG_VERSION")));
    let session = Handle::new(
        unsafe { WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0) },
        "couldn't start WinHTTP",
    )?;
    set_u32(&session, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER);
    set_u32(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3);
    set_u32(&session, WINHTTP_OPTION_CONNECT_TIMEOUT, 15_000);
    set_u32(&session, WINHTTP_OPTION_RECEIVE_TIMEOUT, 30_000);

    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let (host, path) = split_url(&url)?;
        let conn = Handle::new(
            unsafe { WinHttpConnect(session.0, &HSTRING::from(host), 443, 0) },
            &format!("couldn't connect to {host}"),
        )?;
        let req = Handle::new(
            unsafe {
                WinHttpOpenRequest(
                    conn.0,
                    w!("GET"),
                    &HSTRING::from(path),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            },
            "couldn't open the request",
        )?;
        set_u32(&req, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES);
        let headers: Vec<u16> = format!("Accept: {accept}\r\n").encode_utf16().collect();
        unsafe {
            WinHttpAddRequestHeaders(req.0, &headers, WINHTTP_ADDREQ_FLAG_ADD)
                .and_then(|_| WinHttpSendRequest(req.0, None, None, 0, 0, 0))
                .and_then(|_| WinHttpReceiveResponse(req.0, std::ptr::null_mut()))
        }
        .map_err(|e| format!("couldn't reach {host}: {}", e.message()))?;

        // Before reading anything or following a redirect.
        check_pin(&req, host, pins)?;

        match status(&req)? {
            200 => return read_body(&req, limit),
            301 | 302 | 303 | 307 | 308 => url = location(&req)?,
            403 | 429 => return Err(format!("{host} is rate-limiting requests; try again later")),
            code => return Err(format!("{host} answered HTTP {code}")),
        }
    }
    Err("too many redirects".into())
}

/// Refuse the connection unless a certificate above the server's own
/// carries a pinned key.
fn check_pin(req: &Handle, host: &str, pins: &[(&str, &str)]) -> Result<(), String> {
    let mut ctx: *mut CERT_CHAIN_CONTEXT = std::ptr::null_mut();
    let mut len = size_of::<*mut CERT_CHAIN_CONTEXT>() as u32;
    unsafe {
        WinHttpQueryOption(req.0, WINHTTP_OPTION_SERVER_CERT_CHAIN_CONTEXT, Some((&raw mut ctx).cast()), &mut len)
    }
    .map_err(|e| format!("couldn't read {host}'s certificate chain: {}", e.message()))?;
    if ctx.is_null() {
        return Err(format!("{host} sent no certificate chain"));
    }
    let keys = unsafe { chain_keys(ctx) };
    unsafe { CertFreeCertificateChain(ctx) };
    let keys = keys?;
    if keys.iter().any(|k| pins.iter().any(|(_, pin)| *pin == k)) {
        Ok(())
    } else {
        Err(format!(
            "{host}'s certificate doesn't come from a certificate authority Affinity trusts for updates. \
             Something on this network or PC may be intercepting the connection; not updating."
        ))
    }
}

/// SHA-256 of every key above the server's own certificate, in each chain.
unsafe fn chain_keys(ctx: *const CERT_CHAIN_CONTEXT) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    unsafe {
        let ctx = &*ctx;
        for c in 0..ctx.cChain as usize {
            let chain = &**ctx.rgpChain.add(c);
            for e in 1..chain.cElement as usize {
                let element = &**chain.rgpElement.add(e);
                let info = &*(*element.pCertContext).pCertInfo;
                let key = &info.SubjectPublicKeyInfo.PublicKey;
                let bytes = std::slice::from_raw_parts(key.pbData, key.cbData as usize);
                keys.push(hex(&sha256(bytes)?));
            }
        }
    }
    Ok(keys)
}

fn status(req: &Handle) -> Result<u32, String> {
    let mut code = 0u32;
    let mut len = 4u32;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut code).cast()),
            &mut len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| format!("no HTTP status: {}", e.message()))?;
    Ok(code)
}

fn location(req: &Handle) -> Result<String, String> {
    let mut buf = vec![0u16; 4096];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| format!("a redirect without a location: {}", e.message()))?;
    Ok(String::from_utf16_lossy(&buf[..len as usize / 2]))
}

fn read_body(req: &Handle, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let mut read = 0u32;
        unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) }
            .map_err(|e| format!("the download failed: {}", e.message()))?;
        if read == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..read as usize]);
        if out.len() > limit {
            return Err("the download is larger than expected".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_versions() {
        assert_eq!(parse_version("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.10.3"), Some((1, 10, 3)));
        assert!(parse_version("v1.2.3").unwrap() > parse_version("v1.2.0").unwrap());
        assert!(parse_version("v1.10.0").unwrap() > parse_version("v1.9.9").unwrap());
        assert_eq!(parse_version("v1.2"), None);
        assert_eq!(parse_version("v1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn reads_the_checksum_list() {
        let sums = "AABB".repeat(16) + "  Affinity-v0.3.0-setup.exe\r\n" + &"cc".repeat(32) + "  other.zip\n";
        assert_eq!(expected_hash(&sums, "Affinity-v0.3.0-setup.exe"), Some("aabb".repeat(16)));
        assert_eq!(expected_hash(&sums, "missing.exe"), None);
        assert_eq!(expected_hash("short  x.exe", "x.exe"), None);
    }

    #[test]
    fn only_https_to_github_hosts() {
        assert!(split_url("https://api.github.com/repos/x").is_ok());
        assert!(split_url("https://release-assets.githubusercontent.com/a?b=c").is_ok());
        assert!(split_url("http://api.github.com/").is_err());
        assert!(split_url("https://evil.example/").is_err());
        assert!(split_url("https://api.github.com.evil.example/").is_err());
        assert!(split_url("https://user@api.github.com/").is_err());
    }

    #[test]
    fn pins_are_sha256_hex() {
        for (name, pin) in PINS {
            assert_eq!(pin.len(), 64, "{name}");
            assert!(pin.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{name}");
        }
    }

    #[test]
    fn hashes_like_sha256() {
        assert_eq!(hex(&sha256(b"abc").unwrap()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// Talks to GitHub, so not run by default:
    /// `cargo test --release -- --ignored update`.
    #[test]
    #[ignore]
    fn live_check_passes_the_pins() {
        let r = latest().unwrap();
        assert!(r.version >= (0, 2, 0));
        let sums = get(&r.sums.unwrap().url, "application/octet-stream", 64 << 10).unwrap();
        assert!(String::from_utf8(sums).unwrap().contains("-setup.exe"));
    }

    /// With only keys GitHub doesn't chain to, every host is refused, and
    /// a redirect isn't followed. Talks to GitHub, so not run by default.
    #[test]
    #[ignore]
    fn live_check_refuses_other_cas() {
        let digicert_only = &PINS[7..];
        let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let err = get_pinned(&api, "application/json", 1 << 20, digicert_only).unwrap_err();
        assert!(err.contains("api.github.com's certificate doesn't come from"), "{err}");
        let dl = format!("https://github.com/{REPO}/releases/download/v0.2.0/SHA256SUMS.txt");
        let err = get_pinned(&dl, "application/octet-stream", 1 << 20, digicert_only).unwrap_err();
        assert!(err.contains("github.com's certificate"), "{err}");
    }
}
