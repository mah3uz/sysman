use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::read::MultiGzDecoder;

use crate::prefs::prefs;

const CHOSEN: &str = "app.network_owners";
const NAMES: [&str; 2] = ["network-owners.tsv.gz", "network-owners.tsv"];
const LONGEST_LINE: u64 = 4096;
const MOST_RANGES: usize = 5_000_000;
const NOBODY: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner<'a> {
    pub number: u32,
    pub name: &'a str,
}

/// Each range ends where the next begins, so only the starts are kept; unowned ones point at the first owner.
#[derive(Debug)]
pub struct Owners {
    v4: Vec<u32>,
    v4_owner: Vec<u32>,
    v6: Vec<u128>,
    v6_owner: Vec<u32>,
    owners: Vec<(u32, u32)>,
    names: String,
    pub ranges: usize,
}

pub fn chosen() -> Option<PathBuf> {
    prefs().lock().ok()?.get(CHOSEN)
}

pub fn choose(path: Option<&Path>) {
    if let Ok(mut p) = prefs().lock() {
        match path {
            Some(path) => p.set(CHOSEN, &path),
            None => p.retain(|key| key != CHOSEN),
        }
    }
}

/// The chosen file, else one the user or a package has put in a data folder.
pub fn find() -> Option<PathBuf> {
    if cfg!(any(test, feature = "test-support")) {
        return None;
    }
    let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let shared = if shared.is_empty() {
        "/usr/local/share:/usr/share"
    } else {
        &shared
    };
    let shared = shared.split(':').map(Path::new).filter(|d| d.is_absolute());
    let folders = std::iter::once(sysman_config::data_dir()).chain(shared.map(|d| d.join("sysman")));
    chosen().or_else(|| in_folders(folders))
}

fn in_folders(folders: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let files = folders.into_iter().flat_map(|d| NAMES.map(|n| d.join(n)));
    files.into_iter().find(|f| f.is_file())
}

impl Owners {
    /// The table of [`find`]. Settings, which chose the file, says what is wrong with it.
    pub fn found() -> Option<Arc<Self>> {
        Self::load(&find()?).ok().map(Arc::new)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err("it is not a file".into());
        }
        let mut file = BufReader::with_capacity(1 << 16, file);
        let packed = file.fill_buf().map_err(|e| e.to_string())?.starts_with(&[0x1f, 0x8b]);
        if packed {
            Self::read(BufReader::with_capacity(1 << 16, MultiGzDecoder::new(file)))
        } else {
            Self::read(file)
        }
    }

    fn read(mut from: impl BufRead) -> Result<Self, String> {
        let mut table = Self {
            v4: Vec::new(),
            v4_owner: Vec::new(),
            v6: Vec::new(),
            v6_owner: Vec::new(),
            owners: vec![(0, 0)],
            names: String::new(),
            ranges: 0,
        };
        let mut known: HashMap<u32, u32> = HashMap::from([(0, NOBODY)]);
        let mut ends = (None, None);
        let mut line = Vec::new();
        for n in 1.. {
            line.clear();
            let read = (&mut from).take(LONGEST_LINE).read_until(b'\n', &mut line);
            if read.map_err(|e| format!("line {n} could not be read: {e}"))? == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            let (first, last, number, name) =
                parse(text).ok_or_else(|| format!("line {n} is not two addresses, a number, a country and a name"))?;
            let order = || format!("line {n} is not in the order of its addresses");
            let owner = *known.entry(number).or_insert_with(|| table.add(number, name));
            match (first, last) {
                (IpAddr::V4(a), IpAddr::V4(b)) => {
                    let (at, owners) = (&mut table.v4, &mut table.v4_owner);
                    append(at, owners, &mut ends.0, (a.into(), b.into()), owner, |v| {
                        v.checked_add(1)
                    })
                }
                (IpAddr::V6(a), IpAddr::V6(b)) => {
                    let (at, owners) = (&mut table.v6, &mut table.v6_owner);
                    append(at, owners, &mut ends.1, (a.into(), b.into()), owner, |v| {
                        v.checked_add(1)
                    })
                }
                _ => None,
            }
            .ok_or_else(order)?;
            table.ranges += 1;
            if table.ranges > MOST_RANGES {
                return Err(format!("it has more than {MOST_RANGES} ranges"));
            }
        }
        if table.ranges == 0 {
            return Err("it is empty".into());
        }
        if let Some(end) = ends.0.and_then(|e: u32| e.checked_add(1)) {
            table.v4.push(end);
            table.v4_owner.push(NOBODY);
        }
        if let Some(end) = ends.1.and_then(|e: u128| e.checked_add(1)) {
            table.v6.push(end);
            table.v6_owner.push(NOBODY);
        }
        table.v4.shrink_to_fit();
        table.v4_owner.shrink_to_fit();
        table.v6.shrink_to_fit();
        table.v6_owner.shrink_to_fit();
        table.owners.shrink_to_fit();
        table.names.shrink_to_fit();
        Ok(table)
    }

    fn add(&mut self, number: u32, name: &str) -> u32 {
        self.names.extend(readable(name).chars().filter(|c| !c.is_control()));
        self.owners.push((number, self.names.len() as u32));
        self.owners.len() as u32 - 1
    }

    pub fn owner(&self, address: IpAddr) -> Option<Owner<'_>> {
        fn at<T: Ord>(starts: &[T], owners: &[u32], of: T) -> Option<u32> {
            Some(owners[starts.partition_point(|s| *s <= of).checked_sub(1)?])
        }
        let i = match address.to_canonical() {
            IpAddr::V4(a) => at(&self.v4, &self.v4_owner, a.into()),
            IpAddr::V6(a) => at(&self.v6, &self.v6_owner, a.into()),
        }?;
        if i == NOBODY {
            return None;
        }
        let (number, end) = self.owners[i as usize];
        let start = self.owners[i as usize - 1].1;
        Some(Owner {
            number,
            name: &self.names[start as usize..end as usize],
        })
    }

    pub fn bytes(&self) -> usize {
        self.v4.capacity() * 8
            + self.v6.capacity() * 20
            + self.owners.capacity() * size_of::<(u32, u32)>()
            + self.names.capacity()
    }
}

fn parse(line: &str) -> Option<(IpAddr, IpAddr, u32, &str)> {
    let mut fields = line.splitn(5, '\t');
    let (first, last) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
    let number = fields.next()?.parse().ok()?;
    fields.next()?;
    Some((first, last, number, fields.next()?))
}

fn append<T: Copy + Ord>(
    starts: &mut Vec<T>,
    owners: &mut Vec<u32>,
    end: &mut Option<T>,
    (first, last): (T, T),
    owner: u32,
    next: impl Fn(T) -> Option<T>,
) -> Option<()> {
    if last < first || end.is_some_and(|end| first <= end) {
        return None;
    }
    let mut start = |at, owner| {
        if owners.last() != Some(&owner) {
            starts.push(at);
            owners.push(owner);
        }
    };
    if let Some(gap) = end.and_then(&next).filter(|gap| *gap < first) {
        start(gap, NOBODY);
    }
    start(first, owner);
    *end = Some(last);
    Some(())
}

/// Registries put a short handle before the name: "CLOUDFLARENET - Cloudflare, Inc.", "HETZNER-AS Hetzner Online GmbH".
fn readable(name: &str) -> &str {
    if let Some((_, name)) = name.split_once(" - ") {
        return name.trim();
    }
    match name.split_once(' ') {
        Some((handle, rest)) if handle.contains(['-', '_']) || !handle.contains(char::is_lowercase) => rest.trim(),
        _ => name.trim(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::write::GzEncoder;

    use super::*;

    const TABLE: &str = "192.0.2.0\t192.0.2.127\t64500\tZZ\tEXAMPLENET - Example Hosting, Inc.\n\
        192.0.2.128\t192.0.2.255\t0\tNone\tNot routed\n\
        203.0.113.0\t203.0.113.255\t64501\tZZ\tEXAMPLE-AS Example Mail GmbH\n\
        2001:db8::\t2001:db8:0:ffff:ffff:ffff:ffff:ffff\t64500\tZZ\tEXAMPLENET - Example Hosting, Inc.\n";

    fn read(text: &str) -> Result<Owners, String> {
        Owners::read(text.as_bytes())
    }

    fn name(table: &Owners, address: &str) -> Option<String> {
        table.owner(address.parse().unwrap()).map(|o| o.name.to_owned())
    }

    #[test]
    fn an_address_has_the_owner_of_its_range_and_none_between_or_after_the_ranges() {
        let table = read(TABLE).unwrap();
        for (address, owner) in [
            ("192.0.2.0", Some("Example Hosting, Inc.")),
            ("192.0.2.127", Some("Example Hosting, Inc.")),
            ("192.0.2.128", None),
            ("198.51.100.1", None),
            ("203.0.113.255", Some("Example Mail GmbH")),
            ("203.0.114.0", None),
            ("10.0.0.1", None),
            ("2001:db8::7", Some("Example Hosting, Inc.")),
            ("2001:db8:1::", None),
            ("2001:db7::", None),
            ("::ffff:192.0.2.1", Some("Example Hosting, Inc.")),
        ] {
            assert_eq!(name(&table, address).as_deref(), owner, "{address}");
        }
        assert_eq!(table.owner("203.0.113.9".parse().unwrap()).unwrap().number, 64501);
    }

    #[test]
    fn neighbours_with_one_owner_take_the_memory_of_one() {
        let table = read("192.0.2.0\t192.0.2.1\t1\tZZ\tA B\n192.0.2.2\t192.0.2.3\t1\tZZ\tA B\n").unwrap();
        assert_eq!((table.ranges, table.v4.len()), (2, 2), "the range and its end");
    }

    #[test]
    fn a_file_that_is_something_else_is_refused_and_never_half_used() {
        for (text, why) in [
            ("", "empty"),
            ("hello\n", "line 1"),
            ("192.0.2.0,192.0.2.1,1,ZZ,A\n", "line 1"),
            ("192.0.2.9\t192.0.2.1\t1\tZZ\tA\n", "order"),
            ("192.0.2.0\t2001:db8::\t1\tZZ\tA\n", "order"),
            (
                "203.0.113.0\t203.0.113.9\t1\tZZ\tA\n192.0.2.0\t192.0.2.9\t1\tZZ\tA\n",
                "line 2",
            ),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(why), "{text:?}: {error}");
        }
    }

    #[test]
    fn a_name_is_what_people_call_the_company_and_carries_no_control_characters() {
        for (raw, name) in [
            ("CLOUDFLARENET - Cloudflare, Inc.", "Cloudflare, Inc."),
            ("HETZNER-AS Hetzner Online GmbH", "Hetzner Online GmbH"),
            ("RENATER", "RENATER"),
            ("Costar UK Limited", "Costar UK Limited"),
        ] {
            assert_eq!(readable(raw), name);
        }
        let table = read("192.0.2.0\t192.0.2.1\t1\tZZ\tX - ev\u{1b}[31mil\n").unwrap();
        assert_eq!(name(&table, "192.0.2.0").as_deref(), Some("ev[31mil"));
    }

    #[test]
    fn a_packed_file_and_a_plain_one_are_found_in_the_users_folder_before_the_systems() {
        let (mine, shared) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folders = || [mine.path().to_owned(), shared.path().to_owned()];
        assert_eq!(in_folders(folders()), None);
        std::fs::write(shared.path().join(NAMES[1]), TABLE).unwrap();
        let found = in_folders(folders()).unwrap();
        assert!(found.starts_with(shared.path()));
        assert_eq!(Owners::load(&found).unwrap().ranges, 4);
        let mut packed = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        packed.write_all(TABLE.as_bytes()).unwrap();
        std::fs::write(mine.path().join(NAMES[0]), packed.finish().unwrap()).unwrap();
        let found = in_folders(folders()).unwrap();
        assert!(found.starts_with(mine.path()));
        assert_eq!(Owners::load(&found).unwrap().ranges, 4);
        assert!(Owners::load(mine.path()).is_err(), "a folder is not a table");
    }

    #[test]
    #[ignore = "measures a real table: OWNERS=<file> cargo test -- --ignored owners_cost --nocapture"]
    fn owners_cost() {
        let path = std::env::var("OWNERS").unwrap();
        let began = std::time::Instant::now();
        let table = Owners::load(Path::new(&path)).unwrap();
        println!(
            "{} ranges, {} v4 and {} v6 kept, {} owners, {} KB, {:?}",
            table.ranges,
            table.v4.len(),
            table.v6.len(),
            table.owners.len(),
            table.bytes() / 1024,
            began.elapsed()
        );
        for address in ["1.1.1.1", "88.198.0.1", "2606:4700::1", "2a01:4f8::1"] {
            println!("{address}: {:?}", table.owner(address.parse().unwrap()));
        }
    }
}
