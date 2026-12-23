// =============================================================================
// File: api/tls_store.rs
// Purpose: the https certificate of this server, one for every port the program
//          opens (the console and API, the S3 instances). It lives in
//          `<data>/tls/{cert,key}.pem`, the key readable by the program only.
//          The program writes a certificate there itself, renews its own when
//          the addresses of the server change, and never touches one it did not
//          make: that one leaves only when an administrator replaces it in the
//          console, and even then its files are kept next to the new ones.
//          Listeners ask this store at every handshake, so a change reaches all
//          of them at once.
// =============================================================================

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use parking_lot::{Mutex, RwLock};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tracing::{info, warn};

use super::tls_check::{self, Problem};
use super::tls_identity::{self, San};

const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";
/// Both halves of a new pair are written here first (see `put_pair`).
const NEW_CERT_FILE: &str = "cert.pem.new";
const NEW_KEY_FILE: &str = "key.pem.new";
/// Fingerprints of the certificates the program made, one in a line: how it
/// tells them from the ones it must not touch.
const MADE_HERE_FILE: &str = "automatic.txt";
/// The program's own certificate is made anew this long before it runs out.
const RENEW_BEFORE_DAYS: i64 = 30;

/// The certificate in use.
struct Active {
    key: Arc<CertifiedKey>,
    /// Made by this program, not by an administrator.
    automatic: bool,
    /// When the first certificate of the chain runs out, in seconds since 1970.
    ends_at: i64,
    /// Why the certificate in the folder is not the one in use.
    stored: Option<Problem>,
}

impl Active {
    fn of_administrator(key: CertifiedKey) -> Self {
        Self {
            ends_at: end_of(&key.cert),
            key: Arc::new(key),
            automatic: false,
            stored: None,
        }
    }

    fn made_here(key: CertifiedKey, stored: Option<Problem>) -> Self {
        Self {
            automatic: true,
            stored,
            ..Self::of_administrator(key)
        }
    }
}

pub struct TlsStore {
    dir: PathBuf,
    hostname: String,
    extra_sans: Vec<String>,
    active: RwLock<Active>,
    /// One change at a time.
    change: Mutex<()>,
    /// Where the console and API listen, for the list of ports in the console.
    console: OnceLock<String>,
}

/// What the console shows about the certificate in use.
pub struct Description {
    pub automatic: bool,
    pub subject: String,
    pub issuer: String,
    pub names: Vec<String>,
    pub not_before_ms: i64,
    pub not_after_ms: i64,
    pub sha256: String,
    /// Names of this server the certificate does not cover.
    pub uncovered: Vec<String>,
    pub problem: Option<Problem>,
}

/// Why a certificate was not taken.
#[derive(Debug)]
pub enum Refused {
    Certificate(Problem),
    Storage(anyhow::Error),
}

static NODE: OnceLock<Arc<TlsStore>> = OnceLock::new();

/// Opens the certificate of this server. Called once, before the first listener;
/// `extra_sans` are the names of `[server.tls]`.
pub fn init(extra_sans: &[String]) -> Arc<TlsStore> {
    NODE.get_or_init(|| {
        Arc::new(TlsStore::open(
            crate::paths::tls_dir(),
            crate::mesh::node_info_collector::local_hostname(),
            extra_sans.to_vec(),
        ))
    })
    .clone()
}

/// The certificate of this server.
pub fn node() -> Arc<TlsStore> {
    init(&[])
}

impl std::fmt::Debug for TlsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TlsStore({})", self.dir.display())
    }
}

impl ResolvesServerCert for TlsStore {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.active.read().key.clone())
    }
}

impl TlsStore {
    pub fn open(dir: PathBuf, hostname: String, extra_sans: Vec<String>) -> Self {
        let active = load(&dir, &hostname, &extra_sans);
        Self {
            dir,
            hostname,
            extra_sans,
            active: RwLock::new(active),
            change: Mutex::new(()),
            console: OnceLock::new(),
        }
    }

    /// The certificates clients are shown now, this server's own first.
    pub fn chain(&self) -> Vec<CertificateDer<'static>> {
        self.active.read().key.cert.clone()
    }

    /// How long from now browsers can trust the certificate in use. No time at
    /// all for one the program made: they do not know who issued it.
    pub fn trusted_for(&self) -> Duration {
        let active = self.active.read();
        if active.automatic {
            return Duration::ZERO;
        }
        let left = active.ends_at - chrono::Utc::now().timestamp();
        Duration::from_secs(left.max(0) as u64)
    }

    pub fn set_console_address(&self, address: &str) {
        let _ = self.console.set(address.to_string());
    }

    pub fn console_address(&self) -> Option<&str> {
        self.console.get().map(String::as_str)
    }

    /// Takes the certificate of an administrator, for every port and from the
    /// next connection on. A certificate with something wrong with it is
    /// refused and the one in use stays.
    pub fn install(&self, cert_pem: &str, key_pem: &str) -> Result<(), Refused> {
        let pair = tls_check::pair(cert_pem.as_bytes(), key_pem.as_bytes())
            .map_err(Refused::Certificate)?;
        if let Some(problem) = tls_check::judge(&pair.cert, &tls_check::system_roots()) {
            return Err(Refused::Certificate(problem));
        }
        let key = super::tls_pem::parse_key_pem(key_pem.as_bytes()).map_err(Refused::Storage)?;
        let _one = self.change.lock();
        put_pair(&self.dir, &chain_pem(&pair.cert), &key_to_pem(&key)).map_err(Refused::Storage)?;
        info!(names = %names_of(&pair.cert), "TLS: an administrator installed a certificate");
        *self.active.write() = Active::of_administrator(pair);
        Ok(())
    }

    /// Goes back to a certificate the program makes itself.
    pub fn use_automatic(&self) -> Result<()> {
        let _one = self.change.lock();
        if self.active.read().automatic && self.active.read().stored.is_none() {
            return Ok(());
        }
        let desired = tls_identity::desired_sans(&self.hostname, &self.extra_sans);
        let key = make_automatic(&self.dir, &self.hostname, &desired)?;
        *self.active.write() = Active::made_here(key, None);
        Ok(())
    }

    pub fn describe(&self) -> Result<Description> {
        let (chain, automatic, stored) = {
            let active = self.active.read();
            (
                active.key.cert.clone(),
                active.automatic,
                active.stored.clone(),
            )
        };
        let own = chain.first().ok_or_else(|| anyhow!("no certificate"))?;
        let cert = tls_check::parse(own).ok_or_else(|| anyhow!("unreadable certificate"))?;
        let covered = tls_identity::sans_of(&cert)?;
        let mut names: BTreeSet<San> = self
            .extra_sans
            .iter()
            .filter_map(|n| San::parse(n))
            .collect();
        names.extend(San::parse(&self.hostname));
        Ok(Description {
            automatic,
            subject: tls_check::name_of(cert.subject()),
            issuer: tls_check::name_of(cert.issuer()),
            names: covered.iter().map(San::text).collect(),
            not_before_ms: cert.validity().not_before.timestamp() * 1000,
            not_after_ms: cert.validity().not_after.timestamp() * 1000,
            sha256: fingerprint(own),
            // The program's own certificate covers every name that can be in one.
            uncovered: names
                .iter()
                .filter(|name| !automatic && !name.is_covered_by(&covered))
                .map(San::text)
                .collect(),
            problem: stored.or_else(|| {
                (!automatic)
                    .then(|| tls_check::judge(&chain, &tls_check::system_roots()))
                    .flatten()
            }),
        })
    }
}

/// The certificate to serve from now on. Always gives one: what is wrong with
/// the stored certificate is shown in the console, and the console needs https.
fn load(dir: &Path, hostname: &str, extra_sans: &[String]) -> Active {
    let desired = tls_identity::desired_sans(hostname, extra_sans);
    let problem = match stored_pair(dir) {
        Ok(None) => None,
        Ok(Some(key)) if !made_here(dir, &key.cert) => {
            info!(names = %names_of(&key.cert), "TLS: using the certificate of an administrator");
            return Active::of_administrator(key);
        }
        Ok(Some(key)) if still_good(&key.cert, &desired) => {
            info!("TLS: using the stored certificate");
            if !dir.join(MADE_HERE_FILE).exists() {
                if let Err(e) = remember(dir, &key.cert) {
                    warn!("TLS: cannot record the certificate as our own: {e}");
                }
            }
            return Active::made_here(key, None);
        }
        Ok(Some(_)) => {
            info!("TLS: the addresses of the server changed, making a new certificate");
            None
        }
        Err(problem) => Some(problem),
    };
    let stored = match problem {
        Some(problem) => {
            warn!(
                dir = %dir.display(),
                problem = problem.code,
                "TLS: the certificate in the folder cannot be used and is left alone; \
                 serving a temporary one"
            );
            problem
        }
        None => match make_automatic(dir, hostname, &desired) {
            Ok(key) => return Active::made_here(key, None),
            Err(e) => {
                warn!("TLS: cannot store a certificate, serving a temporary one: {e:#}");
                Problem::new("not_stored")
            }
        },
    };
    // Lives in this process only: a key shared between installations would let
    // anyone holding the binary impersonate the server.
    let (cert, key) =
        tls_identity::generate(hostname, &desired).expect("a self-signed certificate");
    let pair = tls_check::pair(cert.as_bytes(), key.as_bytes()).expect("a pair just made");
    Active::made_here(pair, Some(stored))
}

/// A certificate that cannot be read has ended long ago.
fn end_of(chain: &[CertificateDer<'_>]) -> i64 {
    chain
        .iter()
        .map(|der| tls_check::parse(der).map_or(0, |cert| cert.validity().not_after.timestamp()))
        .min()
        .unwrap_or(0)
}

/// The pair in the folder. `None`: there is no certificate, so there is nothing
/// of anybody's to lose.
fn stored_pair(dir: &Path) -> Result<Option<CertifiedKey>, Problem> {
    finish_interrupted_change(dir);
    let read = |name: &str| match std::fs::read(dir.join(name)) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => {
            warn!(file = name, "TLS: {e}");
            Err(Problem::new("file_unreadable"))
        }
    };
    let (cert, key) = (read(CERT_FILE)?, read(KEY_FILE)?);
    if cert.trim_ascii().is_empty() {
        return Ok(None);
    }
    tls_check::pair(&cert, &key).map(Some)
}

fn make_automatic(dir: &Path, hostname: &str, sans: &BTreeSet<San>) -> Result<CertifiedKey> {
    let (cert, key) = tls_identity::generate(hostname, sans)?;
    let pair = tls_check::pair(cert.as_bytes(), key.as_bytes())
        .map_err(|problem| anyhow!("a new certificate: {}", problem.code))?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    // Before the certificate is there: a crash in between must not leave one the
    // program does not know as its own.
    remember(dir, &pair.cert).context("record the new certificate")?;
    put_pair(dir, &cert, &key)?;
    info!(names = %names_of(&pair.cert), "TLS: made a certificate for this server");
    Ok(pair)
}

fn remember(dir: &Path, chain: &[CertificateDer<'_>]) -> std::io::Result<()> {
    use std::io::Write;
    let mut list = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(MADE_HERE_FILE))?;
    writeln!(list, "{}", fingerprint(&chain[0]))?;
    list.sync_all()
}

fn fingerprint(der: &CertificateDer<'_>) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(der))
}

/// Whether the program made the certificate in the folder.
fn made_here(dir: &Path, chain: &[CertificateDer<'_>]) -> bool {
    match std::fs::read_to_string(dir.join(MADE_HERE_FILE)) {
        Ok(list) => chain
            .first()
            .is_some_and(|own| list.lines().any(|line| line == fingerprint(own))),
        // A folder of a version that kept no list.
        Err(_) => looks_like_ours(chain),
    }
}

/// The way [`tls_identity::generate`] makes them: signed with its own key, in the
/// name of TentaFlow, for the term we use.
fn looks_like_ours(chain: &[CertificateDer<'_>]) -> bool {
    let [own] = chain else { return false };
    let Some(cert) = tls_check::parse(own) else {
        return false;
    };
    let days =
        (cert.validity().not_after.timestamp() - cert.validity().not_before.timestamp()) / 86_400;
    let organization = cert.subject().iter_organization().next();
    organization.and_then(|o| o.as_str().ok()) == Some(tls_identity::ORGANIZATION)
        && tls_identity::TERM_DAYS.contains(&days)
        && cert.verify_signature(None).is_ok()
}

fn still_good(chain: &[CertificateDer<'_>], desired: &BTreeSet<San>) -> bool {
    chain
        .first()
        .and_then(tls_check::parse)
        .is_some_and(|cert| {
            let renew_at = cert.validity().not_after.timestamp() - RENEW_BEFORE_DAYS * 86_400;
            chrono::Utc::now().timestamp() < renew_at
            // A name too many (an address that is gone) harms nobody.
            && tls_identity::sans_of(&cert).is_ok_and(|names| desired.is_subset(&names))
        })
}

/// Replaces the pair. The two files cannot change in one step, so the new ones
/// are complete on the disk before the first of the old ones goes, and
/// [`finish_interrupted_change`] ends what a crash left in the middle.
fn put_pair(dir: &Path, cert_pem: &str, key_pem: &str) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    keep_foreign_files(dir)?;
    // The certificate last: its presence says that the key is complete.
    write_private(&dir.join(NEW_KEY_FILE), key_pem).context("write the new key")?;
    write_private(&dir.join(NEW_CERT_FILE), cert_pem).context("write the new certificate")?;
    std::fs::rename(dir.join(NEW_KEY_FILE), dir.join(KEY_FILE)).context("replace the key")?;
    std::fs::rename(dir.join(NEW_CERT_FILE), dir.join(CERT_FILE)).context("replace the certificate")
}

fn finish_interrupted_change(dir: &Path) {
    let new_cert = dir.join(NEW_CERT_FILE);
    let Ok(cert) = std::fs::read(&new_cert) else {
        return;
    };
    let new_key = dir.join(NEW_KEY_FILE);
    let finished = if new_key.exists() {
        let whole = std::fs::read(&new_key).is_ok_and(|key| tls_check::pair(&cert, &key).is_ok());
        whole
            && std::fs::rename(&new_key, dir.join(KEY_FILE)).is_ok()
            && std::fs::rename(&new_cert, dir.join(CERT_FILE)).is_ok()
    } else {
        // The key is in place already.
        std::fs::read(dir.join(KEY_FILE)).is_ok_and(|key| tls_check::pair(&cert, &key).is_ok())
            && std::fs::rename(&new_cert, dir.join(CERT_FILE)).is_ok()
    };
    if !finished {
        let _ = std::fs::remove_file(&new_cert);
        let _ = std::fs::remove_file(&new_key);
    }
}

/// Copies what the program did not make out of the way of a new pair: the files
/// may be the only copy of the administrator's key.
fn keep_foreign_files(dir: &Path) -> Result<()> {
    if stored_pair(dir).is_ok_and(|pair| pair.is_some_and(|key| made_here(dir, &key.cert))) {
        return Ok(());
    }
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%3f");
    for name in [CERT_FILE, KEY_FILE] {
        let file = dir.join(name);
        if file.metadata().is_ok_and(|meta| meta.len() > 0) {
            let kept = dir.join(format!("replaced-{stamp}-{name}"));
            std::fs::copy(&file, &kept)
                .with_context(|| format!("keep a copy of {}", file.display()))?;
            info!(file = %kept.display(), "TLS: kept the replaced file");
        }
    }
    Ok(())
}

fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    // A leftover may have other permissions than the new file gets.
    let _ = std::fs::remove_file(path);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

/// Certificates as PEM text.
pub fn chain_pem(chain: &[CertificateDer<'_>]) -> String {
    chain
        .iter()
        .map(|der| pem_block("CERTIFICATE", der))
        .collect()
}

fn key_to_pem(key: &PrivateKeyDer<'_>) -> String {
    let label = match key {
        PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
        PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
        _ => "PRIVATE KEY",
    };
    pem_block(label, key.secret_der())
}

fn pem_block(label: &str, der: &[u8]) -> String {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let mut pem = format!("-----BEGIN {label}-----\n");
    for line in text.as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(line));
        pem.push('\n');
    }
    pem.push_str(&format!("-----END {label}-----\n"));
    pem
}

fn names_of(chain: &[CertificateDer<'_>]) -> String {
    let names = chain
        .first()
        .and_then(tls_check::parse)
        .and_then(|cert| tls_identity::sans_of(&cert).ok())
        .unwrap_or_default();
    names.iter().map(San::text).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

    fn open(dir: &Path, extra: &[&str]) -> TlsStore {
        let extra = extra.iter().map(|name| name.to_string()).collect();
        TlsStore::open(dir.into(), "srv01".into(), extra)
    }

    fn params(name: &str, years: std::ops::Range<i32>) -> CertificateParams {
        use chrono::Datelike;
        let year = chrono::Utc::now().year();
        let mut params = CertificateParams::new(vec![name.to_string()]).unwrap();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, name);
        params.not_before = rcgen::date_time_ymd(year + years.start, 1, 1);
        params.not_after = rcgen::date_time_ymd(year + years.end, 1, 1);
        params
    }

    /// The certificates of a hospital: its root, an issuer under it and what
    /// that one signed for a server.
    struct Hospital {
        root: String,
        issuer: String,
        sign: Box<dyn Fn(CertificateParams) -> (String, String)>,
    }

    fn hospital() -> Hospital {
        let ca = |name: &str| {
            let mut params = params(name, -1..5);
            params.subject_alt_names.clear();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            (params, KeyPair::generate().unwrap())
        };
        let (root_params, root_key) = ca("Szpital Root CA");
        let (issuer_params, issuer_key) = ca("Szpital Issuing CA");
        let root = root_params.self_signed(&root_key).unwrap().pem();
        let root_issuer = Issuer::new(root_params, root_key);
        let issuer = issuer_params
            .signed_by(&issuer_key, &root_issuer)
            .unwrap()
            .pem();
        let signer = Issuer::new(issuer_params, issuer_key);
        Hospital {
            root,
            issuer,
            sign: Box::new(move |params| {
                let key = KeyPair::generate().unwrap();
                let cert = params.signed_by(&key, &signer).unwrap().pem();
                (cert, key.serialize_pem())
            }),
        }
    }

    fn refused(store: &TlsStore, cert: &str, key: &str) -> Problem {
        match store.install(cert, key) {
            Err(Refused::Certificate(problem)) => problem,
            other => panic!("taken or not judged: {other:?}"),
        }
    }

    fn files(dir: &Path) -> (Vec<u8>, Vec<u8>) {
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        (read(CERT_FILE), read(KEY_FILE))
    }

    /// B4: files an administrator put in the folder stay as they are, also when
    /// the certificate lacks the names of the server or cannot be used at all.
    #[test]
    fn files_of_an_administrator_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let hospital = hospital();
        let (cert, key) = (hospital.sign)(params("inna-nazwa.szpital.example", -1..1));
        let chain = format!("{cert}{}{}", hospital.issuer, hospital.root);
        std::fs::write(dir.path().join(CERT_FILE), &chain).unwrap();
        std::fs::write(dir.path().join(KEY_FILE), &key).unwrap();
        let before = files(dir.path());

        let store = open(dir.path(), &["tentaflow.szpital.example"]);
        let shown = store.describe().unwrap();
        assert!(!shown.automatic);
        assert_eq!(shown.issuer, "Szpital Issuing CA");
        assert_eq!(shown.uncovered, ["srv01", "tentaflow.szpital.example"]);
        assert_eq!(shown.problem, None);

        // A key of another certificate: nothing can be served from it, and it is
        // still not ours to throw away.
        std::fs::write(
            dir.path().join(KEY_FILE),
            KeyPair::generate().unwrap().serialize_pem(),
        )
        .unwrap();
        let broken = files(dir.path());
        let shown = open(dir.path(), &[]).describe().unwrap();
        assert!(shown.automatic);
        assert_eq!(shown.problem.unwrap().code, "key_mismatch");
        assert_eq!(files(dir.path()), broken);
        assert_eq!(before.0, broken.0);
    }

    /// A1: a certificate is taken only when clients will accept it, it is served
    /// at once and after a restart, and the way back to the automatic one keeps
    /// the files of the administrator.
    #[test]
    fn a_certificate_is_checked_before_it_replaces_the_one_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path(), &[]);
        let automatic = store.chain();
        let Hospital { root, issuer, sign } = hospital();
        let (cert, key) = sign(params("srv01.szpital.example", -1..1));
        let (old, old_key) = sign(params("srv01.szpital.example", -3..-1));
        let (early, early_key) = sign(params("srv01.szpital.example", 1..2));

        let whole = format!("{cert}{issuer}{root}");
        assert_eq!(
            refused(&store, "to nie jest certyfikat", &key).code,
            "certificate_not_pem"
        );
        assert_eq!(refused(&store, &whole, "").code, "key_not_pem");
        let locked =
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n";
        assert_eq!(refused(&store, &whole, locked).code, "key_encrypted");
        assert_eq!(refused(&store, &whole, &old_key).code, "key_mismatch");
        let missing = refused(&store, &cert, &key);
        assert_eq!(
            (missing.code, missing.name.as_str()),
            ("chain_incomplete", "Szpital Issuing CA")
        );
        let missing = refused(&store, &format!("{cert}{issuer}"), &key);
        assert_eq!(
            (missing.code, missing.name.as_str()),
            ("chain_incomplete", "Szpital Root CA")
        );
        let expired = refused(&store, &format!("{old}{issuer}{root}"), &old_key);
        assert_eq!(expired.code, "expired");
        assert!(expired.at_ms < chrono::Utc::now().timestamp_millis());
        let early = refused(&store, &format!("{early}{issuer}{root}"), &early_key);
        assert_eq!(early.code, "not_yet_valid");
        assert_eq!(
            store.chain(),
            automatic,
            "a refused certificate changed the one in use"
        );

        // The order of the file does not matter, clients get the right one.
        store
            .install(&format!("{root}{cert}{issuer}"), &key)
            .unwrap();
        let ordered: Vec<_> = rustls_pemfile::certs(&mut whole.as_bytes())
            .map(Result::unwrap)
            .collect();
        assert_eq!(store.chain(), ordered);
        assert_eq!(open(dir.path(), &["nowa.example"]).chain(), ordered);
        let shown = store.describe().unwrap();
        // `srv01` is the short name of a host the certificate names in full.
        assert!(!shown.automatic && shown.uncovered.is_empty() && shown.problem.is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = dir
                .path()
                .join(KEY_FILE)
                .metadata()
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let installed = files(dir.path());
        store.use_automatic().unwrap();
        assert!(store.describe().unwrap().automatic);
        assert!(open(dir.path(), &[]).describe().unwrap().automatic);
        let kept = |end: &str| {
            std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    name.starts_with("replaced-") && name.ends_with(end)
                })
                .map(|path| std::fs::read(path).unwrap())
        };
        assert_eq!(kept(CERT_FILE), Some(installed.0));
        assert_eq!(kept(KEY_FILE), Some(installed.1));
    }

    /// Browsers are told to insist on a trusted certificate (HSTS) only while the
    /// server has one: whoever was told so and then meets another certificate is
    /// shown no way in.
    #[test]
    fn browsers_insist_on_a_certificate_only_while_it_is_valid() {
        const DAY: u64 = 24 * 3600;
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path(), &[]);
        let Hospital { root, issuer, sign } = hospital();
        let told = |store: &TlsStore| {
            let mut headers = hyper::HeaderMap::new();
            // A forwarded answer of an application may come with its own header.
            headers.insert(
                "Strict-Transport-Security",
                "max-age=99999999".parse().unwrap(),
            );
            crate::api::mtls::apply_universal_security_headers(&mut headers, store);
            let values: Vec<_> = headers
                .get_all("Strict-Transport-Security")
                .iter()
                .collect();
            assert_eq!(values.len(), 1);
            let seconds = values[0]
                .to_str()
                .unwrap()
                .strip_prefix("max-age=")
                .and_then(|rest| rest.strip_suffix("; includeSubDomains"))
                .and_then(|seconds| seconds.parse::<u64>().ok());
            seconds.expect("the header of the server")
        };
        let from_now =
            |secs: u64| (std::time::SystemTime::now() + Duration::from_secs(secs)).into();
        assert_eq!(told(&store), 0, "an automatic certificate");

        // The value follows the certificate at once.
        let mut short = params("srv01.szpital.example", -1..5);
        short.not_after = from_now(10 * DAY);
        let (cert, key) = sign(short);
        store
            .install(&format!("{cert}{issuer}{root}"), &key)
            .unwrap();
        let ten_days = told(&store);
        assert!((10 * DAY - 60..=10 * DAY).contains(&ten_days), "{ten_days}");
        let (cert, key) = sign(params("srv01.szpital.example", -1..5));
        store
            .install(&format!("{cert}{issuer}{root}"), &key)
            .unwrap();
        assert_eq!(told(&store), 365 * DAY, "never more than a year");
        store.use_automatic().unwrap();
        assert_eq!(told(&store), 0, "back to an automatic one");

        // One that ran out while it was in use, and a temporary one served in
        // place of files that cannot be used.
        let (old, old_key) = sign(params("srv01.szpital.example", -3..-1));
        std::fs::write(dir.path().join(CERT_FILE), format!("{old}{issuer}{root}")).unwrap();
        std::fs::write(dir.path().join(KEY_FILE), &old_key).unwrap();
        let expired = open(dir.path(), &[]);
        assert!(!expired.describe().unwrap().automatic);
        assert_eq!(told(&expired), 0);
        std::fs::write(dir.path().join(KEY_FILE), &key).unwrap();
        let temporary = open(dir.path(), &[]);
        assert_eq!(
            temporary.describe().unwrap().problem.unwrap().code,
            "key_mismatch"
        );
        assert_eq!(told(&temporary), 0);
    }

    /// The program's own certificate is made anew when the server gets a name or
    /// an address it does not cover, and only then.
    #[test]
    fn the_automatic_certificate_follows_the_names_of_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let first = open(dir.path(), &[]).chain();
        assert_eq!(open(dir.path(), &[]).chain(), first);
        let renamed = open(dir.path(), &["10.9.8.7"]);
        assert_ne!(renamed.chain(), first);
        assert!(renamed
            .describe()
            .unwrap()
            .names
            .contains(&"10.9.8.7".to_string()));
        // Nothing of the old one is kept, unlike a certificate of somebody else -
        // which one made by this program on another server is as well.
        let made_elsewhere = tempfile::tempdir().unwrap();
        open(made_elsewhere.path(), &["inny.example"]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        for name in [CERT_FILE, KEY_FILE] {
            std::fs::copy(made_elsewhere.path().join(name), dir.path().join(name)).unwrap();
        }
        let copied = files(dir.path());
        assert!(
            !open(dir.path(), &["10.9.8.7"])
                .describe()
                .unwrap()
                .automatic
        );
        assert_eq!(files(dir.path()), copied);
    }

    /// A crash in the middle of a change leaves either the old or the new pair.
    #[test]
    fn an_interrupted_change_leaves_a_working_pair() {
        let dir = tempfile::tempdir().unwrap();
        let old = open(dir.path(), &[]).chain();
        let (cert, key) =
            tls_identity::generate("nowy", &BTreeSet::from([San::Dns("nowy".into())])).unwrap();
        // Before the new certificate was complete.
        std::fs::write(dir.path().join(NEW_KEY_FILE), &key).unwrap();
        std::fs::write(dir.path().join(NEW_CERT_FILE), &cert[..100]).unwrap();
        assert_eq!(open(dir.path(), &[]).chain(), old);
        assert!(!dir.path().join(NEW_CERT_FILE).exists());
        // Between the two replacements: the new key is in place, the certificate
        // still the old one.
        std::fs::write(dir.path().join(KEY_FILE), &key).unwrap();
        std::fs::write(dir.path().join(NEW_CERT_FILE), &cert).unwrap();
        let pair = stored_pair(dir.path()).unwrap().unwrap();
        assert_eq!(
            chain_pem(&pair.cert).replace('\n', ""),
            cert.replace(['\r', '\n'], "")
        );
    }
}
