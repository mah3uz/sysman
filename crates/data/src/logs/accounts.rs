//! Lookups may ask a directory server and block: call them from a background task.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::io;
use std::mem::MaybeUninit;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, PoisonError};

// A group's record can name thousands of members.
const RECORD_LIMIT: usize = 16 << 20;
const GROUPS_LIMIT: usize = 1 << 16;

// `Err` is a lookup that failed, which says nothing about whether the account exists.
pub(super) type Lookup<T> = Result<Option<T>, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Default)]
struct Memo {
    users: HashMap<String, Lookup<u32>>,
    groups: HashMap<String, Lookup<u32>>,
    member_of: HashMap<u32, Vec<u32>>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Accounts(Arc<Mutex<Memo>>);

impl Accounts {
    pub fn uid(&self, user: &str) -> Lookup<u32> {
        if let Some(uid) = number(user) {
            return Ok(Some(uid));
        }
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        memo.users
            .entry(user.to_string())
            .or_insert_with(|| Ok(user_named(user)?.map(|u| u.uid)))
            .clone()
    }

    pub fn gid(&self, group: &str) -> Lookup<u32> {
        if let Some(gid) = number(group) {
            return Ok(Some(gid));
        }
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        memo.groups
            .entry(group.to_string())
            .or_insert_with(|| group_named(group))
            .clone()
    }

    // Asked from the user's side: a directory server may leave the members out of a group's own record.
    pub fn is_member(&self, uid: u32, gids: &[u32]) -> bool {
        self.member_of(uid).iter().any(|g| gids.contains(g))
    }

    pub fn member_of(&self, uid: u32) -> Vec<u32> {
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let found = memo.member_of.entry(uid).or_insert_with(|| match user_by_id(uid) {
            Ok(Some(user)) => groups_of(&user),
            _ => vec![],
        });
        found.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn known(users: &[(&str, u32, &[u32])], groups: &[(&str, u32)]) -> Accounts {
        Accounts(Arc::new(Mutex::new(Memo {
            users: users
                .iter()
                .map(|(n, uid, _)| (n.to_string(), Ok(Some(*uid))))
                .collect(),
            groups: groups.iter().map(|(n, gid)| (n.to_string(), Ok(Some(*gid)))).collect(),
            member_of: users.iter().map(|(_, uid, gids)| (*uid, gids.to_vec())).collect(),
        })))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn failing(user: &str) -> Accounts {
        let mut memo = Memo::default();
        memo.users.insert(user.into(), Err("timed out".into()));
        Accounts(Arc::new(Mutex::new(memo)))
    }
}

pub fn user_name(uid: u32) -> Option<String> {
    user_by_id(uid).ok().flatten().map(|u| u.name)
}

/// Blocks while a directory server is asked.
pub fn user_id(name: &str) -> Option<u32> {
    user_named(name).ok().flatten().map(|u| u.uid)
}

/// Blocks while a directory server is asked, and an account it could not answer for counts as none.
pub fn is_user(name: &str) -> bool {
    matches!(user_named(name), Ok(Some(_)))
}

/// Names of user ids, each looked up once; an id without an account is left out.
#[derive(Debug, Default)]
pub struct People(Mutex<HashMap<u32, Option<String>>>);

impl People {
    pub fn of(&self, uids: impl IntoIterator<Item = u32>) -> HashMap<u32, String> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let name = |uid| Some((uid, known.entry(uid).or_insert_with(|| user_name(uid)).clone()?));
        uids.into_iter().filter_map(name).collect()
    }
}

pub fn group_name(gid: u32) -> Option<String> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        let known = super::demo::GROUPS.iter().find(|(_, id, _)| *id == gid);
        return known.map(|(name, ..)| name.to_string());
    }
    record(
        // SAFETY: the pointers are `record`'s own live buffers.
        |r, buf, len, out| unsafe { libc::getgrgid_r(gid, r, buf, len, out) },
        // SAFETY: a returned record's name is a NUL-terminated string in the buffer `record` holds.
        |g: &libc::group| unsafe { CStr::from_ptr(g.gr_name) }.to_string_lossy().into_owned(),
    )
    .ok()
    .flatten()
}

// The highest id means "none", so it names nobody.
fn number(text: &str) -> Option<u32> {
    text.parse().ok().filter(|n| *n != u32::MAX)
}

fn user_named(name: &str) -> Lookup<User> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        return Ok(super::demo::users().into_iter().find(|u| u.name == name));
    }
    let Ok(name) = CString::new(name) else { return Ok(None) };
    // SAFETY: `name` outlives the call; the other pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getpwnam_r(name.as_ptr(), r, buf, len, out) },
        user,
    )
}

fn user_by_id(uid: u32) -> Lookup<User> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        return Ok(super::demo::users().into_iter().find(|u| u.uid == uid));
    }
    // SAFETY: the pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getpwuid_r(uid, r, buf, len, out) },
        user,
    )
}

pub(super) fn is_person(uid: u32) -> bool {
    // What systemd gives services while they run, and nobody.
    uid >= 1000 && !(61184..=65534).contains(&uid)
}

#[derive(Debug, Clone)]
pub(super) struct Account {
    pub name: String,
    pub uid: u32,
    /// The person's own name, where the account holds it.
    pub full: String,
}

impl Account {
    pub fn person(&self) -> bool {
        is_person(self.uid)
    }
}

/// The accounts in this computer's own file; those of a directory server are not in it.
pub(super) fn everyone() -> Vec<Account> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        let account = |u: User| Account {
            full: String::new(),
            name: u.name,
            uid: u.uid,
        };
        return super::demo::users().into_iter().map(account).collect();
    }
    let text = std::fs::read("/etc/passwd").unwrap_or_default();
    String::from_utf8_lossy(&text).lines().filter_map(account).collect()
}

fn account(line: &str) -> Option<Account> {
    let mut parts = line.split(':');
    let (name, uid) = (parts.next()?, parts.nth(1)?);
    let full = parts.nth(1)?.split(',').next()?;
    Some(Account {
        name: name.to_string(),
        uid: uid.parse().ok()?,
        full: full.trim().to_string(),
    })
}

pub fn own_name() -> Option<String> {
    let user = user_by_id(unsafe { libc::getuid() }).ok()??;
    Some(user.name)
}

fn group_named(name: &str) -> Lookup<u32> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        return Ok(super::demo::GROUPS
            .iter()
            .find(|(n, ..)| *n == name)
            .map(|(_, gid, _)| *gid));
    }
    let Ok(name) = CString::new(name) else { return Ok(None) };
    record(
        // SAFETY: `name` outlives the call; the other pointers are `record`'s own live buffers.
        |r, buf, len, out| unsafe { libc::getgrnam_r(name.as_ptr(), r, buf, len, out) },
        |g: &libc::group| g.gr_gid,
    )
}

fn groups_of(user: &User) -> Vec<u32> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if super::demo::get().is_some() {
        let listed = super::demo::GROUPS
            .iter()
            .filter(|(_, _, m)| m.contains(&user.name.as_str()));
        return listed.map(|(_, gid, _)| *gid).chain([user.gid]).collect();
    }
    let Ok(name) = CString::new(user.name.as_str()) else {
        return vec![user.gid];
    };
    let mut gids: Vec<libc::gid_t> = vec![0; 64];
    loop {
        let mut n = gids.len() as c_int;
        // SAFETY: `name` is NUL-terminated and `gids` has room for the `n` ids the call may write.
        let fits = unsafe { libc::getgrouplist(name.as_ptr(), user.gid, gids.as_mut_ptr(), &mut n) } >= 0;
        if fits {
            gids.truncate(n.max(0) as usize);
            return gids;
        }
        if gids.len() >= GROUPS_LIMIT {
            return vec![user.gid];
        }
        gids.resize(gids.len() * 4, 0);
    }
}

fn record<T, R>(call: impl Fn(*mut T, *mut c_char, usize, *mut *mut T) -> c_int, read: impl Fn(&T) -> R) -> Lookup<R> {
    let mut buf: Vec<c_char> = vec![0; 4096];
    loop {
        let mut rec = MaybeUninit::<T>::uninit();
        let mut found = null_mut();
        match call(rec.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut found) {
            libc::ERANGE if buf.len() < RECORD_LIMIT => buf.resize(buf.len() * 4, 0),
            libc::EINTR => {}
            // SAFETY: on success a non-null result points at `rec`, now filled in with pointers into `buf`.
            0 if !found.is_null() => return Ok(Some(read(unsafe { &*found }))),
            // getpwnam(3) lists these beside 0 for a name that was not found
            0 | libc::ENOENT | libc::ESRCH | libc::EBADF | libc::EPERM => return Ok(None),
            e => return Err(io::Error::from_raw_os_error(e).to_string()),
        }
    }
}

fn user(p: &libc::passwd) -> User {
    User {
        // SAFETY: a returned record's name is a NUL-terminated string in the buffer `record` holds.
        name: unsafe { CStr::from_ptr(p.pw_name) }.to_string_lossy().into_owned(),
        uid: p.pw_uid,
        gid: p.pw_gid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_told_from_a_service_by_the_number_of_the_account() {
        let maria = account("maria:x:1000:1000:Maria Neill,Room 2,555:/home/maria:/bin/bash").unwrap();
        assert_eq!((maria.name.as_str(), maria.full.as_str()), ("maria", "Maria Neill"));
        assert!(maria.person());
        for line in [
            "root:x:0:0::/root:/bin/bash",
            "nobody:x:65534:65534:Nobody:/:/usr/bin/nologin",
        ] {
            assert!(!account(line).unwrap().person(), "{line}");
        }
    }

    #[test]
    fn a_name_needs_an_account_and_a_number_does_not() {
        let a = Accounts::default();
        assert_eq!(a.uid("root"), Ok(Some(0)));
        assert_eq!(a.gid("root"), Ok(Some(0)));
        for number in ["1000", "4000000000"] {
            let id = number.parse().ok();
            assert_eq!((a.uid(number), a.gid(number)), (Ok(id), Ok(id)));
        }
        assert_eq!(a.uid("no such user"), Ok(None));
        assert_eq!(a.gid("no such group"), Ok(None));
        assert_eq!(a.uid("4294967295"), Ok(None), "that number means no user");
        assert_eq!(user_name(0).as_deref(), Some("root"));
        assert!(a.is_member(0, &[0]), "by primary group, which /etc/group does not list");
        assert!(
            !a.is_member(3_999_999_999, &[0]),
            "an account that is gone is in no group"
        );
    }

    #[test]
    fn a_large_record_is_read_with_more_room_and_a_failed_lookup_is_not_an_unknown_name() {
        let sizes = std::cell::RefCell::new(vec![]);
        let got = record::<u32, u32>(
            |r, _, len, out| {
                sizes.borrow_mut().push(len);
                if len < 40_000 {
                    return libc::ERANGE;
                }
                // SAFETY: `r` and `out` are the live pointers `record` passes.
                unsafe {
                    r.write(7);
                    out.write(r);
                }
                0
            },
            |v| *v,
        );
        assert_eq!(got, Ok(Some(7)));
        assert_eq!(*sizes.borrow(), [4096, 16384, 65536]);
        assert_eq!(record::<u32, u32>(|_, _, _, _| 0, |v| *v), Ok(None));
        assert_eq!(record::<u32, u32>(|_, _, _, _| libc::ENOENT, |v| *v), Ok(None));
        assert!(
            record::<u32, u32>(|_, _, _, _| libc::EIO, |v| *v).is_err(),
            "the server did not answer"
        );
        assert!(
            record::<u32, u32>(|_, _, _, _| libc::ERANGE, |v| *v).is_err(),
            "it gives up growing"
        );
    }
}
