//! A server's guest list: which accounts may come in, from which of their devices, and the
//! one-time passes that let new ones on it.
//!
//! The account number says who someone is; it opens nothing by itself. Each device has its own key,
//! listed here under its account.

use crate::door::{self, Caller, Key};
use crate::proto::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// For a code that's good until it's used or cancelled: what's asked for, and when it "ends"
/// (the year 9999). A server before 1.0.8 takes it for its longest time, a week.
pub const NO_LIMIT: u32 = u32::MAX;
pub const FOREVER: u64 = 253_402_300_799;
/// Longest a code with a time limit can be good for.
const MAX_HOURS: u32 = 24 * 7;
const MAX_PASSES: usize = 100;
const MAX_DEVICES: usize = 20;

/// Someone a server knows, by the fingerprint of their account number.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct AccountRecord {
    pub profile: Profile,
    /// Names of the devices they came from without a key.
    pub devices: Vec<String>,
    pub admin: bool,
    pub keys: Vec<Device>,
    /// Has (had) devices with keys here: the number alone never gets in again.
    pub keyed: bool,
    /// Taken off the list: the number doesn't get in any more, not even from the private network.
    pub removed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Device {
    pub key: String,
    pub name: String,
    pub added: u64,
    pub last: u64,
    /// Not approved by an admin yet.
    pub waiting: bool,
    /// Who the code it came with was made for, in the host's words.
    pub code: String,
}

/// A code that hasn't been used yet. Only what's needed to recognise its pass is kept.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct PassRecord {
    pub key: String,
    pub made: u64,
    pub until: u64,
    pub admin: bool,
    /// Only for one more device of this account.
    pub account: Option<String>,
    pub label: String,
}

/// The rest of the list (`guests.json`; the accounts are in `accounts.json`).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Book {
    pub passes: Vec<PassRecord>,
    /// New people wait until an admin lets them in. Otherwise a code is enough.
    pub approve: bool,
    /// An address or name of this server typed in by an admin.
    pub address: String,
}

pub type Accounts = HashMap<String, AccountRecord>;

/// What came of someone showing up with a key.
#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    /// On the list: their account.
    In(String),
    /// On the list once an admin says so.
    Wait,
}

fn device_of<'a>(accounts: &'a Accounts, key: &str) -> Option<(&'a String, &'a Device)> {
    accounts.iter().find_map(|(a, r)| r.keys.iter().find(|d| d.key == key).map(|d| (a, d)))
}

/// Whether the door may answer this caller at all.
pub fn known(accounts: &Accounts, book: &Book, c: &Caller, now: u64) -> bool {
    device_of(accounts, &door::hex(&c.device)).is_some() || c.pass.is_some_and(|p| find_pass(book, &p, now).is_some())
}

fn find_pass<'a>(book: &'a Book, pass: &Key, now: u64) -> Option<&'a PassRecord> {
    let key = door::hex(pass);
    book.passes.iter().find(|p| p.key == key && p.until > now)
}

/// Let a caller in, putting them on the list when their pass allows it. `account` is the
/// fingerprint of the number they gave ("" without one).
pub fn enter(accounts: &mut Accounts, book: &mut Book, c: &Caller, account: &str, name: &str, now: u64) -> Result<Entry, String> {
    let key = door::hex(&c.device);
    // The key says who they are, whatever number they give.
    if let Some((a, d)) = device_of(accounts, &key) {
        let (a, waiting) = (a.clone(), d.waiting);
        if waiting {
            return Ok(Entry::Wait);
        }
        if let Some(d) = accounts.get_mut(&a).and_then(|r| r.keys.iter_mut().find(|d| d.key == key)) {
            d.last = now;
            if !name.is_empty() {
                d.name = name.to_string();
            }
        }
        return Ok(Entry::In(a));
    }
    let Some(pass) = c.pass.and_then(|p| find_pass(book, &p, now)).cloned() else {
        return Err("This code was already used, or it's too old. Ask for a new one.".into());
    };
    let account = if account.is_empty() { format!("device:{key}") } else { account.to_string() };
    let known = accounts.get(&account);
    match &pass.account {
        Some(a) if *a != account => {
            return Err("This code adds a device to another account. Enter that account's number in Settings on this device first, then use the code again.".into());
        }
        Some(_) => {
            if known.is_none_or(|r| r.keys.len() >= MAX_DEVICES) {
                return Err("That account has too many devices here, or it's gone.".into());
            }
        }
        // A code for someone new never gives access to someone who's already here: knowing their
        // number isn't enough.
        None if known.is_some_and(|r| r.keyed && !r.removed) => {
            return Err("This account number is already in use here. To add this device to it, make a device code on a device that's already in, or ask the host for one.".into());
        }
        None if known.is_some_and(|r| r.admin) && !pass.admin => {
            return Err("This account runs this server, so it takes a device code made for it by the host.".into());
        }
        None => {}
    }
    let waiting = book.approve && !pass.admin && pass.account.is_none();
    book.passes.retain(|p| p.key != pass.key);
    let rec = accounts.entry(account.clone()).or_default();
    rec.removed = false;
    rec.keyed = true;
    rec.admin |= pass.admin;
    rec.keys.push(Device { key, name: name.to_string(), added: now, last: now, waiting, code: pass.label });
    Ok(if waiting { Entry::Wait } else { Entry::In(account) })
}

impl Book {
    /// Make a pass. Returns its secret, which isn't kept.
    pub fn make_pass(&mut self, admin: bool, account: Option<String>, hours: u32, label: &str, now: u64) -> Result<(door::Pass, u64), String> {
        self.passes.retain(|p| p.until > now);
        if self.passes.len() >= MAX_PASSES {
            return Err("There are too many unused codes. Cancel some first.".into());
        }
        let pass = door::new_pass().map_err(|e| e.to_string())?;
        let until = if hours == NO_LIMIT { FOREVER } else { now + hours.clamp(1, MAX_HOURS) as u64 * 3600 };
        let label = label.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        self.passes.push(PassRecord { key: door::hex(&door::pass_public(&pass)), made: now, until, admin, account, label });
        Ok((pass, until))
    }
}

/// How accounts are named towards admins: enough to tell them apart.
pub fn short(account: &str) -> String {
    account.strip_prefix("device:").map(|k| format!("device:{}", k.chars().take(16).collect::<String>())).unwrap_or_else(|| account.chars().take(16).collect())
}

pub fn by_short(accounts: &Accounts, id: &str) -> Option<String> {
    accounts.keys().find(|a| short(a) == id).cloned()
}

/// Whether an address typed by an admin looks like one.
pub fn clean_address(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() <= 120 && s.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))).then(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;

    fn caller(n: u8, pass: Option<door::Pass>) -> Caller {
        Caller { device: [n; 32], pass: pass.map(|p| door::pass_public(&p)) }
    }

    #[test]
    fn a_code_lets_one_person_in_once() {
        let (mut a, mut b) = (Accounts::new(), Book::default());
        let (p, until) = b.make_pass(false, None, 24, "Sam", NOW).unwrap();
        assert_eq!(until, NOW + 86400);
        assert!(!known(&a, &b, &caller(1, None), NOW));
        assert!(known(&a, &b, &caller(1, Some(p)), NOW));
        assert!(!known(&a, &b, &caller(1, Some(p)), until), "expired");
        assert_eq!(enter(&mut a, &mut b, &caller(1, Some(p)), "sam", "pc", NOW), Ok(Entry::In("sam".into())));
        // Used up; the device itself is on the list now.
        assert!(!known(&a, &b, &caller(2, Some(p)), NOW));
        assert!(enter(&mut a, &mut b, &caller(2, Some(p)), "eve", "pc", NOW).is_err());
        assert!(known(&a, &b, &caller(1, None), NOW));
        // The key counts, not the number that's given with it.
        assert_eq!(enter(&mut a, &mut b, &caller(1, None), "host", "pc", NOW), Ok(Entry::In("sam".into())));
    }

    #[test]
    fn a_code_without_a_limit_waits_for_its_person() {
        let (mut a, mut b) = (Accounts::new(), Book::default());
        let (p, until) = b.make_pass(false, None, NO_LIMIT, "", NOW).unwrap();
        assert_eq!(until, FOREVER);
        let later = NOW + 5 * 365 * 86400;
        b.make_pass(false, None, 1, "", later).unwrap();
        assert!(known(&a, &b, &caller(1, Some(p)), later), "making others doesn't drop it");
        assert_eq!(enter(&mut a, &mut b, &caller(1, Some(p)), "sam", "", later), Ok(Entry::In("sam".into())));
        assert!(!known(&a, &b, &caller(2, Some(p)), later), "still for one person");
        assert!(known(&a, &b, &caller(1, None), later + 5 * 365 * 86400), "and they stay on the list");
        // A long time isn't none.
        assert_eq!(b.make_pass(false, None, 9000, "", NOW).unwrap().1, NOW + 7 * 86400);
    }

    #[test]
    fn a_number_alone_takes_over_nothing() {
        let (mut a, mut b) = (Accounts::new(), Book::default());
        a.insert("host".into(), AccountRecord { admin: true, ..Default::default() });
        a.insert("sam".into(), AccountRecord { keyed: true, keys: vec![Device { key: door::hex(&[1; 32]), ..Default::default() }], ..Default::default() });
        let (p, _) = b.make_pass(false, None, 1, "", NOW).unwrap();
        // Eve has a real code, and knows Sam's and the host's numbers.
        assert!(enter(&mut a, &mut b, &caller(9, Some(p)), "sam", "", NOW).is_err());
        assert!(enter(&mut a, &mut b, &caller(9, Some(p)), "host", "", NOW).is_err());
        assert_eq!(b.passes.len(), 1, "a refused try doesn't use the code up");
        // A device code only works together with the right number, and only once.
        let (d, _) = b.make_pass(false, Some("sam".into()), 1, "", NOW).unwrap();
        assert!(enter(&mut a, &mut b, &caller(2, Some(d)), "eve", "", NOW).is_err());
        assert_eq!(enter(&mut a, &mut b, &caller(2, Some(d)), "sam", "", NOW), Ok(Entry::In("sam".into())));
        assert!(enter(&mut a, &mut b, &caller(3, Some(d)), "sam", "", NOW).is_err());
        assert_eq!(a["sam"].keys.len(), 2);
        assert!(!a["sam"].admin);
    }

    #[test]
    fn new_people_can_be_made_to_wait() {
        let (mut a, mut b) = (Accounts::new(), Book { approve: true, ..Default::default() });
        let (p, _) = b.make_pass(false, None, 1, "", NOW).unwrap();
        assert_eq!(enter(&mut a, &mut b, &caller(1, Some(p)), "sam", "", NOW), Ok(Entry::Wait));
        assert_eq!(enter(&mut a, &mut b, &caller(1, None), "sam", "", NOW), Ok(Entry::Wait));
        a.get_mut("sam").unwrap().keys[0].waiting = false;
        assert_eq!(enter(&mut a, &mut b, &caller(1, None), "sam", "", NOW), Ok(Entry::In("sam".into())));
        // Codes for admins and for more devices of someone who's in don't wait.
        let (p, _) = b.make_pass(true, None, 1, "", NOW).unwrap();
        assert_eq!(enter(&mut a, &mut b, &caller(2, Some(p)), "me", "", NOW), Ok(Entry::In("me".into())));
        assert!(a["me"].admin && !a["sam"].admin);
    }

    #[test]
    fn addresses_are_checked() {
        assert_eq!(clean_address(" home.example.org:7777 ").as_deref(), Some("home.example.org:7777"));
        assert!(clean_address("[2001:db8::1]:7777").is_some());
        assert!(clean_address("a b").is_none() && clean_address("x\"y").is_none());
    }

    #[test]
    fn a_code_is_enough_unless_the_host_wants_to_be_asked() {
        // The host may be away when someone joins.
        for (kept, waits) in [("{}", false), (r#"{"passes":[],"approve":false,"address":""}"#, false), (r#"{"approve":true}"#, true)] {
            let mut b: Book = serde_json::from_str(kept).unwrap();
            let pass = b.make_pass(false, None, 1, "Sam", 100).unwrap().0;
            let c = Caller { device: [9; 32], pass: Some(door::pass_public(&pass)) };
            let r = enter(&mut Accounts::new(), &mut b, &c, "sam", "pc", 100).unwrap();
            assert_eq!(r == Entry::Wait, waits, "{kept}");
        }
    }
}
