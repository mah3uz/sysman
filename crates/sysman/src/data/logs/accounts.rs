//! User and group names for the query's `user:` and `group:`. Lookups go through the system's account database,
//! which may ask a directory server and block, so call them from a background task.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::mem::MaybeUninit;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, PoisonError};

/// A group's record can name thousands of members.
const RECORD_LIMIT: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Group {
    pub gid: u32,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Default)]
struct Memo {
    users: HashMap<String, Option<u32>>,
    groups: HashMap<String, Option<Group>>,
    people: HashMap<u32, Option<User>>,
}

/// Remembers each answer, so a query asks for a name once however often it is run. Copies share the answers.
#[derive(Debug, Clone, Default)]
pub(super) struct Accounts(Arc<Mutex<Memo>>);

impl Accounts {
    /// The uid behind a name or a number.
    pub fn uid(&self, user: &str) -> Option<u32> {
        number(user).or_else(|| {
            let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            *memo
                .users
                .entry(user.to_string())
                .or_insert_with(|| user_named(user).map(|u| u.uid))
        })
    }

    /// The group behind a name or a number; a number no group has is still a gid entries can carry.
    pub fn group(&self, group: &str) -> Option<Group> {
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        memo.groups
            .entry(group.to_string())
            .or_insert_with(|| match number(group) {
                Some(gid) => group_by_id(gid).or(Some(Group { gid, members: vec![] })),
                None => group_named(group),
            })
            .clone()
    }

    /// Whether the user belongs to `group`, as the primary group or as a listed member.
    pub fn is_member(&self, uid: u32, group: &Group) -> bool {
        let mut memo = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        memo.people
            .entry(uid)
            .or_insert_with(|| user_by_id(uid))
            .as_ref()
            .is_some_and(|u| u.gid == group.gid || group.members.contains(&u.name))
    }

    #[cfg(test)]
    pub fn known(users: &[(&str, u32, u32)], groups: &[(&str, u32, &[&str])]) -> Accounts {
        let mut memo = Memo::default();
        for &(name, uid, gid) in users {
            memo.users.insert(name.into(), Some(uid));
            let name = name.into();
            memo.people.insert(uid, Some(User { name, uid, gid }));
        }
        for &(name, gid, members) in groups {
            let members = members.iter().map(|m| m.to_string()).collect();
            memo.groups.insert(name.into(), Some(Group { gid, members }));
        }
        Accounts(Arc::new(Mutex::new(memo)))
    }
}

/// The name of a user id seen in the journal; `None` once the account is gone.
pub fn user_name(uid: u32) -> Option<String> {
    user_by_id(uid).map(|u| u.name)
}

/// The highest id means "none" everywhere, so it names nobody.
fn number(text: &str) -> Option<u32> {
    text.parse().ok().filter(|n| *n != u32::MAX)
}

fn user_named(name: &str) -> Option<User> {
    #[cfg(debug_assertions)]
    if super::demo::get().is_some() {
        return super::demo::users().into_iter().find(|u| u.name == name);
    }
    let name = CString::new(name).ok()?;
    // SAFETY: `name` outlives the call; the other pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getpwnam_r(name.as_ptr(), r, buf, len, out) },
        user,
    )
}

fn user_by_id(uid: u32) -> Option<User> {
    #[cfg(debug_assertions)]
    if super::demo::get().is_some() {
        return super::demo::users().into_iter().find(|u| u.uid == uid);
    }
    // SAFETY: the pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getpwuid_r(uid, r, buf, len, out) },
        user,
    )
}

fn group_named(name: &str) -> Option<Group> {
    #[cfg(debug_assertions)]
    if super::demo::get().is_some() {
        return super::demo::groups()
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, g)| g);
    }
    let name = CString::new(name).ok()?;
    // SAFETY: `name` outlives the call; the other pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getgrnam_r(name.as_ptr(), r, buf, len, out) },
        group,
    )
}

fn group_by_id(gid: u32) -> Option<Group> {
    #[cfg(debug_assertions)]
    if super::demo::get().is_some() {
        return super::demo::groups().into_iter().map(|(_, g)| g).find(|g| g.gid == gid);
    }
    // SAFETY: the pointers are `record`'s own live buffers.
    record(
        |r, buf, len, out| unsafe { libc::getgrgid_r(gid, r, buf, len, out) },
        group,
    )
}

/// Runs a `get*_r` call, growing its string buffer until the record fits, and reads the record while that lives.
fn record<T, R>(call: impl Fn(*mut T, *mut c_char, usize, *mut *mut T) -> c_int, read: impl Fn(&T) -> R) -> Option<R> {
    let mut buf: Vec<c_char> = vec![0; 4096];
    loop {
        let mut rec = MaybeUninit::<T>::uninit();
        let mut found = null_mut();
        match call(rec.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut found) {
            libc::ERANGE if buf.len() < RECORD_LIMIT => buf.resize(buf.len() * 4, 0),
            // SAFETY: on success a non-null result points at `rec`, now filled in with pointers into `buf`.
            0 if !found.is_null() => return Some(read(unsafe { &*found })),
            _ => return None,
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

fn group(g: &libc::group) -> Group {
    let mut members = vec![];
    // SAFETY: gr_mem is a NULL-terminated array of NUL-terminated strings in the buffer `record` holds.
    unsafe {
        let mut m = g.gr_mem;
        while !m.is_null() && !(*m).is_null() {
            members.push(CStr::from_ptr(*m).to_string_lossy().into_owned());
            m = m.add(1);
        }
    }
    Group { gid: g.gr_gid, members }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers_reach_the_same_account() {
        let a = Accounts::default();
        assert_eq!(a.uid("root"), Some(0));
        assert_eq!(a.uid("1000"), Some(1000), "a number needs no account behind it");
        assert_eq!(a.uid("no such user"), None);
        assert_eq!(a.uid("4294967295"), None, "that number means no user");
        assert_eq!(user_name(0).as_deref(), Some("root"));
        let root = a.group("root").unwrap();
        assert_eq!(root.gid, 0);
        assert!(
            a.is_member(0, &root),
            "by primary group, which /etc/group does not list"
        );
        assert_eq!(a.group("no such group"), None);
        assert_eq!(a.group("4000000000").map(|g| g.gid), Some(4_000_000_000));
    }

    #[test]
    fn a_record_larger_than_the_first_buffer_is_read_again_with_more_room() {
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
        assert_eq!(got, Some(7));
        assert_eq!(*sizes.borrow(), [4096, 16384, 65536]);
    }
}
