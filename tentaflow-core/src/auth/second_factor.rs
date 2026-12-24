// =============================================================================
// File: auth/second_factor.rs - the code from a phone, asked for after the password
//
// A person turns it on in their profile, or while signing in when the
// administrator requires it. The phone and the server hold the same secret and
// make a code of 6 digits out of it and the time (TOTP, RFC 6238, as every
// authenticator application does). Recovery codes open the account once each
// when the phone is gone.
//
// What an account holds is a secret of the whole fleet, so every node asks for
// the code. A sign-in through an identity provider is not asked for one: there
// the provider answers for it. Neither is an API key.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::crypto::SettingsCipher;
use crate::db::models::UserAccount;
use crate::db::{repository, DbPool};

/// Who has to have it: `optional`, `admins` or `everyone`.
pub const REQUIRED_KEY: &str = "auth.second_factor";

const STEP_SECS: u64 = 30;
/// The clock of a phone may be this many steps away.
const STEPS_AWAY: u64 = 1;
const SECRET_BYTES: usize = 20;
/// How long a new secret waits for its first code.
const SETUP_LASTS: Duration = Duration::from_secs(15 * 60);

const RECOVERY_CODES: usize = 8;
const RECOVERY_CHARS: usize = 10;

/// This many wrong codes close the account to codes until the time is over. Who
/// guesses a code already knows the password.
const WRONG_CODES: usize = 10;
const WRONG_CODES_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Stored instead of nothing: a node with nothing takes what a peer still has.
const OFF: &str = "off";

/// What an account holds.
#[derive(Serialize, Deserialize)]
struct Held {
    /// Base32, as it is typed into a phone.
    secret: String,
    since_ms: i64,
    /// SHA-256 of the recovery codes not used yet.
    recovery: Vec<String>,
}

/// What a phone needs to give codes.
#[derive(Clone)]
pub struct Setup {
    /// Base32, to type in by hand.
    pub secret: String,
    /// The same as an address, for the picture the phone reads.
    pub address: String,
}

pub struct State {
    pub since_ms: i64,
    pub recovery_left: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Wrong,
    /// Right, but somebody has signed in with it already.
    Used,
    TooMany,
}

impl Refusal {
    /// As the log and the console know it.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Wrong => "wrong_code",
            Self::Used => "used_code",
            Self::TooMany => "too_many_codes",
        }
    }
}

/// What a sign-in with the right password still needs.
pub enum SignIn {
    /// Nothing.
    Open,
    /// Nothing; a recovery code was given, and this many are left.
    OpenByRecovery(usize),
    /// Nothing; the phone was set up just now, and these are its recovery codes.
    OpenAndSetUp(Vec<String>),
    CodeNeeded,
    /// The administrator requires a phone, and the account has none.
    SetupNeeded(Setup),
    Refused(Refusal),
}

pub enum Confirmed {
    /// On, with these recovery codes.
    On(Vec<String>),
    /// Nothing waits for a code; start again.
    NothingWaits,
    Refused(Refusal),
}

struct Waiting {
    secret: String,
    until: Instant,
}

/// Secrets shown to a person whose first code has not come yet, by account.
static WAITING: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Mutex::default);
/// The time step of the last code each account used: a code opens once.
static USED: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Mutex::default);
static WRONG: LazyLock<Mutex<HashMap<String, Vec<Instant>>>> = LazyLock::new(Mutex::default);
/// Two sign-ins at once must not both use one recovery code.
static CHANGES: Mutex<()> = Mutex::new(());

pub fn check_required(value: &str) -> Result<()> {
    match value {
        "optional" | "admins" | "everyone" => Ok(()),
        _ => bail!("a code from a phone is `optional`, or required from `admins` or `everyone`"),
    }
}

/// Whether the administrator requires it from this account.
pub fn required(db: &DbPool, account: &UserAccount) -> Result<bool> {
    Ok(
        match repository::get_setting(db, REQUIRED_KEY)?.as_deref() {
            None | Some("" | "optional") => false,
            Some("admins") => account.is_admin || account.role == "admin",
            Some(_) => true,
        },
    )
}

pub fn state(db: &DbPool, cipher: &SettingsCipher, account_id: &str) -> Result<Option<State>> {
    Ok(held(db, cipher, account_id)?.map(|held| State {
        since_ms: held.since_ms,
        recovery_left: held.recovery.len(),
    }))
}

/// The accounts that have it on.
pub fn accounts(db: &DbPool, cipher: &SettingsCipher) -> Result<HashSet<String>> {
    let mut on = HashSet::new();
    for (account, stored) in repository::list_second_factor_settings(db)? {
        if cipher.decrypt(&stored)? != OFF {
            on.insert(account);
        }
    }
    Ok(on)
}

/// A new secret for the phone of the account. Every start makes another one, so
/// nobody who knows the password is shown the secret a person has just scanned.
pub fn start(account: &UserAccount) -> Setup {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes).expect("OS RNG fill_bytes");
    let secret = BASE32_NOPAD.encode(&bytes);
    let now = Instant::now();
    let mut waiting = WAITING.lock();
    waiting.retain(|_, one| one.until > now);
    waiting.insert(
        account.id.clone(),
        Waiting {
            secret: secret.clone(),
            until: now + SETUP_LASTS,
        },
    );
    let address = format!(
        "otpauth://totp/TentaFlow:{}?secret={secret}&issuer=TentaFlow&algorithm=SHA1&digits=6&period={STEP_SECS}",
        urlencoding::encode(&account.username),
    );
    Setup { secret, address }
}

/// The first code of the phone `start` was for. It takes the place of the phone
/// the account had.
pub fn confirm(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
    code: &str,
) -> Result<Confirmed> {
    if too_many_wrong(account_id) {
        return Ok(Confirmed::Refused(Refusal::TooMany));
    }
    let secret = {
        let waiting = WAITING.lock();
        match waiting.get(account_id) {
            Some(one) if one.until > Instant::now() => one.secret.clone(),
            _ => return Ok(Confirmed::NothingWaits),
        }
    };
    let Some(step) = step_of(&secret, &plain(code), now_secs())? else {
        return Ok(Confirmed::Refused(wrong(account_id)));
    };
    let _alone = CHANGES.lock();
    let (codes, recovery) = recovery_codes();
    let held = Held {
        secret,
        since_ms: now_ms(),
        recovery,
    };
    keep(db, cipher, account_id, &held)?;
    USED.lock().insert(account_id.to_string(), step);
    WAITING.lock().remove(account_id);
    WRONG.lock().remove(account_id);
    Ok(Confirmed::On(codes))
}

/// `false` when it was off.
pub fn turn_off(db: &DbPool, cipher: &SettingsCipher, account_id: &str) -> Result<bool> {
    let _alone = CHANGES.lock();
    if held(db, cipher, account_id)?.is_none() {
        return Ok(false);
    }
    let key = repository::second_factor_key(account_id);
    repository::set_shared_secret_setting_secure(db, &key, OFF, cipher)?;
    Ok(true)
}

/// New recovery codes instead of those left; `None` when it is off.
pub fn new_recovery_codes(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
) -> Result<Option<Vec<String>>> {
    let _alone = CHANGES.lock();
    let Some(mut held) = held(db, cipher, account_id)? else {
        return Ok(None);
    };
    let (codes, recovery) = recovery_codes();
    held.recovery = recovery;
    keep(db, cipher, account_id, &held)?;
    Ok(Some(codes))
}

/// What a sign-in still needs once the password was right.
pub fn at_sign_in(
    db: &DbPool,
    cipher: &SettingsCipher,
    account: &UserAccount,
    code: Option<&str>,
) -> Result<SignIn> {
    let code = code.map(plain).filter(|code| !code.is_empty());
    if state(db, cipher, &account.id)?.is_some() {
        return match code {
            Some(code) => check(db, cipher, &account.id, &code),
            None => Ok(SignIn::CodeNeeded),
        };
    }
    // Whoever must change the password first is let in only to do that.
    if account.must_change_password || !required(db, account)? {
        return Ok(SignIn::Open);
    }
    let Some(code) = code else {
        return Ok(SignIn::SetupNeeded(start(account)));
    };
    Ok(match confirm(db, cipher, &account.id, &code)? {
        Confirmed::On(codes) => SignIn::OpenAndSetUp(codes),
        Confirmed::NothingWaits => SignIn::SetupNeeded(start(account)),
        Confirmed::Refused(why) => SignIn::Refused(why),
    })
}

fn check(db: &DbPool, cipher: &SettingsCipher, account_id: &str, code: &str) -> Result<SignIn> {
    if too_many_wrong(account_id) {
        return Ok(SignIn::Refused(Refusal::TooMany));
    }
    let _alone = CHANGES.lock();
    let Some(mut held) = held(db, cipher, account_id)? else {
        return Ok(SignIn::Open);
    };
    if let Some(step) = step_of(&held.secret, code, now_secs())? {
        let mut used = USED.lock();
        if used.get(account_id).is_some_and(|last| step <= *last) {
            return Ok(SignIn::Refused(Refusal::Used));
        }
        used.insert(account_id.to_string(), step);
        WRONG.lock().remove(account_id);
        return Ok(SignIn::Open);
    }
    let given = hash(code);
    let Some(place) = held.recovery.iter().position(|kept| *kept == given) else {
        return Ok(SignIn::Refused(wrong(account_id)));
    };
    held.recovery.swap_remove(place);
    keep(db, cipher, account_id, &held)?;
    WRONG.lock().remove(account_id);
    Ok(SignIn::OpenByRecovery(held.recovery.len()))
}

fn held(db: &DbPool, cipher: &SettingsCipher, account_id: &str) -> Result<Option<Held>> {
    let key = repository::second_factor_key(account_id);
    match repository::get_setting_secure(db, &key, cipher)?.as_deref() {
        None | Some(OFF) => Ok(None),
        Some(stored) => serde_json::from_str(stored)
            .map(Some)
            .context("the second factor of the account cannot be read"),
    }
}

fn keep(db: &DbPool, cipher: &SettingsCipher, account_id: &str, held: &Held) -> Result<()> {
    let key = repository::second_factor_key(account_id);
    let value = serde_json::to_string(held)?;
    repository::set_shared_secret_setting_secure(db, &key, &value, cipher)
}

fn too_many_wrong(account_id: &str) -> bool {
    let mut wrong = WRONG.lock();
    let Some(times) = wrong.get_mut(account_id) else {
        return false;
    };
    times.retain(|at| at.elapsed() < WRONG_CODES_WINDOW);
    times.len() >= WRONG_CODES
}

fn wrong(account_id: &str) -> Refusal {
    let mut wrong = WRONG.lock();
    wrong
        .entry(account_id.to_string())
        .or_default()
        .push(Instant::now());
    Refusal::Wrong
}

/// A code as it was typed, without the gaps people put into it.
fn plain(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// The latest time step near `now` whose code this is.
fn step_of(secret: &str, code: &str, now: u64) -> Result<Option<u64>> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let secret = BASE32_NOPAD
        .decode(secret.as_bytes())
        .context("the secret of the phone is not base32")?;
    let here = now / STEP_SECS;
    Ok((here.saturating_sub(STEPS_AWAY)..=here + STEPS_AWAY)
        .rev()
        .find(|step| same(&code_at(&secret, *step), code)))
}

fn same(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

fn code_at(secret: &[u8], step: u64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("HMAC takes a key of any length");
    mac.update(&step.to_be_bytes());
    let tag = mac.finalize().into_bytes();
    let at = usize::from(tag[19] & 0x0f);
    let number = u32::from_be_bytes([tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

/// What a phone with this secret shows `steps` from now.
#[cfg(test)]
pub(crate) fn code_of(secret: &str, steps: u64) -> String {
    let secret = BASE32_NOPAD.decode(secret.as_bytes()).unwrap();
    code_at(&secret, now_secs() / STEP_SECS + steps)
}

/// New recovery codes as the person keeps them, and as the server does.
fn recovery_codes() -> (Vec<String>, Vec<String>) {
    (0..RECOVERY_CODES)
        .map(|_| {
            let mut bytes = [0u8; RECOVERY_CHARS];
            getrandom::fill(&mut bytes).expect("OS RNG fill_bytes");
            let mut code = BASE32_NOPAD.encode(&bytes).to_ascii_lowercase();
            code.truncate(RECOVERY_CHARS);
            let kept = hash(&code);
            code.insert(RECOVERY_CHARS / 2, '-');
            (code, kept)
        })
        .unzip()
}

fn hash(code: &str) -> String {
    hex::encode(Sha256::digest(code.as_bytes()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn now_secs() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::SharedSecretVersion;

    struct Node {
        db: DbPool,
        cipher: SettingsCipher,
        ewa: UserAccount,
    }

    impl Node {
        fn new() -> Self {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let id = repository::create_user_account(&db, "ewa nowak", "hash", "Ewa", "").unwrap();
            db.write()
                .unwrap()
                .execute("UPDATE user_accounts SET must_change_password = 0", [])
                .unwrap();
            let ewa = repository::get_user_account_by_id(&db, &id)
                .unwrap()
                .unwrap();
            let cipher = SettingsCipher::new(&[7; 32]);
            Self { db, cipher, ewa }
        }

        fn sign_in(&self, code: Option<&str>) -> SignIn {
            at_sign_in(&self.db, &self.cipher, &self.ewa, code).unwrap()
        }

        fn refused(&self, code: &str) -> Refusal {
            match self.sign_in(Some(code)) {
                SignIn::Refused(why) => why,
                _ => panic!("not refused"),
            }
        }

        fn confirm(&self, code: &str) -> Confirmed {
            confirm(&self.db, &self.cipher, &self.ewa.id, code).unwrap()
        }

        /// Turned on, with what the phone holds and the recovery codes.
        fn turned_on(&self) -> (Setup, Vec<String>) {
            let phone = start(&self.ewa);
            let Confirmed::On(codes) = self.confirm(&phone.code(0)) else {
                panic!("not on");
            };
            (phone, codes)
        }

        fn stored(&self) -> SharedSecretVersion {
            let key = repository::second_factor_key(&self.ewa.id);
            repository::list_shared_secret_versions(&self.db, &self.cipher)
                .unwrap()
                .into_iter()
                .find(|secret| secret.key == key)
                .expect("sent to the other nodes")
        }
    }

    impl Setup {
        fn code(&self, steps: u64) -> String {
            code_of(&self.secret, steps)
        }
    }

    #[test]
    fn the_codes_are_those_of_the_standard() {
        // RFC 6238, appendix B, the last 6 of its 8 digits.
        let secret = b"12345678901234567890";
        for (at, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_234_567_890, "005924"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code_at(secret, at / STEP_SECS), code);
        }
    }

    #[test]
    fn a_phone_with_a_slightly_wrong_clock_still_opens() {
        let secret = BASE32_NOPAD.encode(b"12345678901234567890");
        let near = |now| step_of(&secret, "287082", now).unwrap();
        assert_eq!(near(59), Some(1));
        assert_eq!(near(29), Some(1), "a fast phone");
        assert_eq!(near(89), Some(1), "a slow phone");
        assert_eq!(near(90), None);
        assert_eq!(step_of(&secret, "28708", 59).unwrap(), None);
        assert_eq!(step_of(&secret, "28708\u{665}", 59).unwrap(), None);
    }

    #[test]
    fn a_password_alone_no_longer_opens_the_account() {
        let node = Node::new();
        assert!(matches!(node.sign_in(None), SignIn::Open));
        let phone = start(&node.ewa);
        assert!(phone
            .address
            .starts_with("otpauth://totp/TentaFlow:ewa%20nowak?secret="));
        assert!(
            matches!(node.sign_in(None), SignIn::Open),
            "not confirmed yet"
        );
        assert!(matches!(
            node.confirm("000 00"),
            Confirmed::Refused(Refusal::Wrong)
        ));

        let first = phone.code(0);
        assert!(matches!(node.confirm(&first), Confirmed::On(_)));
        assert!(matches!(node.confirm(&first), Confirmed::NothingWaits));
        assert!(matches!(node.sign_in(None), SignIn::CodeNeeded));
        assert!(matches!(node.sign_in(Some(" ")), SignIn::CodeNeeded));
        assert_eq!(node.refused("123"), Refusal::Wrong);
        assert_eq!(node.refused(&first), Refusal::Used, "a code opens once");
        let next = phone.code(1);
        let typed = format!("{} {}", &next[..3], &next[3..]);
        assert!(matches!(node.sign_in(Some(&typed)), SignIn::Open));
        assert_eq!(node.refused(&next), Refusal::Used);
        assert_eq!(accounts(&node.db, &node.cipher).unwrap().len(), 1);
    }

    #[test]
    fn a_recovery_code_opens_once() {
        let node = Node::new();
        let (_, codes) = node.turned_on();
        assert_eq!(codes.len(), RECOVERY_CODES);
        let left = |code: &str| match node.sign_in(Some(code)) {
            SignIn::OpenByRecovery(left) => left,
            _ => panic!("the recovery code did not open"),
        };
        assert_eq!(left(&codes[0]), 7);
        assert_eq!(node.refused(&codes[0]), Refusal::Wrong);
        assert_eq!(left(&codes[5].replace('-', " ").to_uppercase()), 6);

        let new = new_recovery_codes(&node.db, &node.cipher, &node.ewa.id)
            .unwrap()
            .unwrap();
        assert_eq!(node.refused(&codes[1]), Refusal::Wrong);
        assert_eq!(left(&new[1]), 7);
        assert!(!node.stored().value.contains(&new[2].replace('-', "")));
    }

    #[test]
    fn guessing_stops_after_a_few_codes() {
        let node = Node::new();
        let (phone, codes) = node.turned_on();
        for _ in 0..WRONG_CODES {
            assert_eq!(node.refused("nie-ten"), Refusal::Wrong);
        }
        assert_eq!(node.refused("nie-ten"), Refusal::TooMany);
        assert_eq!(node.refused(&phone.code(1)), Refusal::TooMany);
        assert_eq!(node.refused(&codes[0]), Refusal::TooMany);
    }

    #[test]
    fn an_administrator_may_require_it() {
        let mut node = Node::new();
        let require = |who: &str| repository::set_setting(&node.db, REQUIRED_KEY, who).unwrap();
        assert!(check_required("everybody").is_err());
        require("admins");
        assert!(matches!(node.sign_in(None), SignIn::Open));
        node.ewa.role = "admin".into();
        let SignIn::SetupNeeded(shown) = node.sign_in(None) else {
            panic!("let in without a phone");
        };
        let SignIn::SetupNeeded(phone) = node.sign_in(None) else {
            panic!("let in without a phone");
        };
        assert_ne!(shown.secret, phone.secret, "never one shown before");
        assert_eq!(node.refused("123456"), Refusal::Wrong);
        assert!(matches!(
            node.sign_in(Some(&phone.code(0))),
            SignIn::OpenAndSetUp(codes) if codes.len() == RECOVERY_CODES
        ));
        assert!(matches!(node.sign_in(None), SignIn::CodeNeeded));

        // The password somebody else gave has to go first.
        let mut new = Node::new();
        repository::set_setting(&new.db, REQUIRED_KEY, "everyone").unwrap();
        new.ewa.must_change_password = true;
        assert!(matches!(new.sign_in(None), SignIn::Open));
        new.turned_on();
        assert!(matches!(new.sign_in(None), SignIn::CodeNeeded));
    }

    #[test]
    fn turned_off_or_deleted_it_does_not_come_back_from_another_node() {
        let node = Node::new();
        assert!(!turn_off(&node.db, &node.cipher, &node.ewa.id).unwrap());
        node.turned_on();
        let elsewhere = node.stored();
        let adopt = |secret: &SharedSecretVersion| {
            repository::adopt_shared_secret_version(&node.db, &node.cipher, secret).unwrap()
        };
        assert!(turn_off(&node.db, &node.cipher, &node.ewa.id).unwrap());
        assert!(matches!(node.sign_in(None), SignIn::Open));
        assert!(!adopt(&elsewhere), "older than turning it off");
        assert!(accounts(&node.db, &node.cipher).unwrap().is_empty());

        node.turned_on();
        let elsewhere = node.stored();
        repository::delete_user_account(&node.db, &node.ewa.id, None).unwrap();
        assert!(!adopt(&elsewhere), "of an account that is gone");
        assert!(repository::list_second_factor_settings(&node.db)
            .unwrap()
            .is_empty());

        // A new node hears of the secret before it hears of the account.
        let new = Node::new();
        assert!(repository::adopt_shared_secret_version(&new.db, &new.cipher, &elsewhere).unwrap());
    }
}
