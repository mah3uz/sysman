//! User and group names for the query's `user:` and `group:`. Lookups go through the system's account database,
//! which covers directory servers as well as `/etc/passwd` and may block on them, so call from a background task.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::io;
use std::mem::MaybeUninit;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, PoisonError};

/// A group's record can name thousands of members.
const RECORD_LIMIT: usize = 16 << 20;
const GROUPS_LIMIT: usize = 1 << 16;

/// `Ok(None)` is an account that does not exist, `Err` one that could not be asked about.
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

/// Remembers each answer, so a query asks for a name once however often it is run. Copies share the answers.
#[derive(Debug, Clone, Default)]
pub(super) struct Accounts(Arc<Mutex<Memo>>);

impl Accounts {
    /// The uid behind a name or a number; a number needs no account.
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

    /// The gid behind a name or a number; a number needs no group.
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

    /// Whether the user belongs to any of the groups, asked from the user's side: a directory server may leave the
    /// members out of a group's own record. An account that is gone belongs to none.
    pub fn is_member(&self, uid: u32, gids: &[u32]) -> bool {
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let member_of = memo.member_of.entry(uid).or_insert_with(|| match user_by_id(uid) {
            Ok(Some(user)) => groups_of(&user),
            _ => vec![],
        });
        member_of.iter().any(|g| gids.contains(g))
    }

    #[cfg(test)]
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

    #[cfg(test)]
    pub fn failing(user: &str) -> Accounts {
        let mut memo = Memo::default();
        memo.users.insert(user.into(), Err("timed out".into()));
        Accounts(Arc::new(Mutex::new(memo)))
    }
}

/// The name of a user id seen in the journal; `None` once the account is gone.
pub fn user_name(uid: u32) -> Option<String> {
    user_by_id(uid).ok().flatten().map(|u| u.name)
}

/// The highest id means "none" everywhere, so it names nobody.
fn number(text: &str) -> Option<u32> {
    text.parse().ok().filter(|n| *n != u32::MAX)
}

fn user_named(name: &str) -> Lookup<User> {
    #[cfg(debug_assertions)]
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
    #[cfg(debug_assertions)]
    if super::demo::get().is_some() {
        return Ok(super::demo::users().into_iter().find(|u| u.uid == uid));
    }
    // SAFETY: the pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getpwuid_r(uid, r, buf, len, out) },
        user,
    )
}

fn group_named(name: &str) -> Lookup<u32> {
    #[cfg(debug_assertions)]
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

/// Every group of a user, the primary one included.
fn groups_of(user: &User) -> Vec<u32> {
    #[cfg(debug_assertions)]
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

/// Runs a `get*_r` call, growing its string buffer until the record fits, and reads the record while that lives.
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
