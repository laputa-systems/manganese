use std::collections::{BTreeMap, HashMap};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::{fmt, io};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use devtools_endpoint::local_storage::{
    LocalStorageError, LocalStorageEvent as Event, LocalStorageOperation as Operation,
    LocalStorageOutcome as Outcome, LocalStorageRequests,
};
use profile_local_storage::{DomString, KeyOrder, ProfileStorage, StorageKey};
use rustix::fs::{FlockOperation, flock};

const AREA_UNITS: usize = 5 * 1024 * 1024;
const AREA_KEYS: usize = 16384;
const SESSION_UNITS: usize = 32 * 1024 * 1024;
const SESSION_KEYS: usize = 131072;
const SESSION_AREAS: usize = 1024;

struct Profile {
    database: ProfileStorage,
    _lock: File,
}

fn private_directory(path: &Path) -> io::Result<File> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let dir = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)?;
    let meta = dir.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,
            format!("expected a private directory owned by this user: {}", path.display())));
    }
    Ok(dir)
}

impl Profile {
    fn open(path: &Path) -> io::Result<Self> {
        let lock = private_directory(path)?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
            if error == rustix::io::Errno::WOULDBLOCK {
                io::Error::new(io::ErrorKind::WouldBlock, "profile in use")
            } else { io::Error::from(error) }
        })?;
        let profile = path.join("Manganese");
        private_directory(&profile)?;
        let mut parent = profile.clone();
        for component in ["Default", "Local Storage", "leveldb"] {
            parent.push(component);
            private_directory(&parent)?;
        }
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() || entry.metadata()?.nlink() != 1 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected file in local storage"));
            }
        }
        let database = ProfileStorage::open(&profile).map_err(io::Error::other)?;
        Ok(Self { database, _lock: lock })
    }
}

#[derive(Default)]
struct Area {
    values: BTreeMap<DomString, DomString>,
    order: KeyOrder,
    units: usize,
}

#[derive(Debug)]
enum Error { Quota, Limit, Database(profile_local_storage::Error) }

#[derive(Debug)]
struct OpenProfile(io::Error);

impl fmt::Display for OpenProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot open --user-data-dir: {}", self.0)
    }
}

impl std::error::Error for OpenProfile {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> { Some(&self.0) }
}

pub struct Storage {
    profile: Option<Profile>,
    areas: HashMap<StorageKey, Area>,
    units: usize,
    keys: usize,
}

impl Storage {
    pub fn open(path: Option<&Path>) -> io::Result<Self> {
        let profile = path.map(Profile::open).transpose()
            .map_err(|e| io::Error::new(e.kind(), OpenProfile(e)))?;
        Ok(Self { profile, areas: HashMap::new(), units: 0, keys: 0 })
    }

    pub fn close(self) -> io::Result<()> {
        if let Some(profile) = self.profile {
            profile.database.close().map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn load(&mut self, key: &StorageKey) -> Result<Area, Error> {
        if let Some(area) = self.areas.remove(key) { return Ok(area); }
        let mut area = Area::default();
        if let Some(profile) = &mut self.profile {
            let entries = profile.database.entries_bounded(key, AREA_KEYS.min(SESSION_KEYS - self.keys),
                AREA_UNITS.min(SESSION_UNITS - self.units)).map_err(Error::Database)?;
            for (name, value) in entries {
                area.units += name.0.len() + value.0.len();
                area.order.insert(&name);
                area.values.insert(name, value);
            }
        }
        if !area.values.is_empty() && self.areas.len() == SESSION_AREAS { return Err(Error::Limit); }
        self.units += area.units;
        self.keys += area.values.len();
        Ok(area)
    }

    fn execute(&mut self, origin: &str, operation: &Operation) -> Result<Outcome, Error> {
        let key = StorageKey::first_party_origin(origin).map_err(Error::Database)?;
        let mut area = self.load(&key)?;
        let result = self.apply(&key, &mut area, operation);
        if !area.values.is_empty() { self.areas.insert(key, area); }
        result
    }

    fn apply(&mut self, key: &StorageKey, area: &mut Area, operation: &Operation) -> Result<Outcome, Error> {
        let event = match operation {
            Operation::GetItems => {
                return Ok(Outcome::Items(area.order.keys().map(|name| {
                    (name.0.clone(), area.values[name].0.clone())
                }).collect()));
            }
            Operation::Set { name, value } => {
                let size = name.len().checked_add(value.len()).ok_or(Error::Quota)?;
                if size > AREA_UNITS { return Err(Error::Quota); }
                let name = DomString(name.clone());
                let old = area.values.get(&name);
                if old.is_some_and(|v| v.0 == *value) { return Ok(Outcome::Mutation(None)); }
                let removed = old.map_or(0, |v| name.0.len() + v.0.len());
                let units = area.units - removed + size;
                if units > AREA_UNITS { return Err(Error::Quota); }
                if old.is_none() && area.values.len() == AREA_KEYS { return Err(Error::Limit); }
                if self.units - removed + size > SESSION_UNITS || self.areas.len() == SESSION_AREAS
                    || old.is_none() && self.keys == SESSION_KEYS {
                    return Err(Error::Limit);
                }
                let value = DomString(value.clone());
                if let Some(profile) = &mut self.profile {
                    profile.database.set(key, &name, &value).map_err(Error::Database)?;
                }
                self.units = self.units - removed + size;
                area.units = units;
                match area.values.insert(name.clone(), value.clone()) {
                    Some(old) => Event::Updated { name: name.0, old_value: old.0, value: value.0 },
                    None => {
                        self.keys += 1;
                        area.order.insert(&name);
                        Event::Added { name: name.0, value: value.0 }
                    }
                }
            }
            Operation::Remove { name } => {
                if name.len() > AREA_UNITS { return Ok(Outcome::Mutation(None)); }
                let name = DomString(name.clone());
                let Some(value) = area.values.get(&name) else { return Ok(Outcome::Mutation(None)); };
                let size = name.0.len() + value.0.len();
                if let Some(profile) = &mut self.profile {
                    profile.database.remove(key, &name).map_err(Error::Database)?;
                }
                self.units -= size;
                self.keys -= 1;
                area.units -= size;
                area.values.remove(&name);
                area.order.remove(&name);
                Event::Removed { name: name.0 }
            }
            Operation::Clear => {
                if area.values.is_empty() { return Ok(Outcome::Mutation(None)); }
                if let Some(profile) = &mut self.profile {
                    profile.database.clear(key).map_err(Error::Database)?;
                }
                self.units -= area.units;
                self.keys -= area.values.len();
                *area = Area::default();
                Event::Cleared
            }
        };
        Ok(Outcome::Mutation(Some(event)))
    }

    pub async fn serve(&mut self, requests: LocalStorageRequests) -> io::Result<()> {
        while let Some(request) = requests.recv().await {
            let result = if !request.is_current() { Err(LocalStorageError::TargetGone) }
            else if !request.is_local() { Err(LocalStorageError::Unavailable) }
            else {
                match self.execute(request.storage_origin(), request.operation()) {
                    Ok(outcome) => Ok(outcome),
                    // Hydrogen acknowledges an over-quota CDP set without a mutation or event.
                    Err(Error::Quota) => Ok(Outcome::Mutation(None)),
                    Err(Error::Limit) => Err(LocalStorageError::Unavailable),
                    Err(Error::Database(error)) => {
                        eprintln!("manganese: local storage operation failed: {error}");
                        Err(LocalStorageError::Unavailable)
                    }
                }
            };
            request.complete(result);
            smol::future::yield_now().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://storage.test";

    #[test]
    fn replacements_reclaim_space_and_quota_preserves_the_old_value() {
        let mut storage = Storage::open(None).unwrap();
        let set = |length| Operation::Set { name: vec![0xd800], value: vec![0xdc00; length] };
        storage.execute(ORIGIN, &set(1)).unwrap();
        storage.execute(ORIGIN, &set(AREA_UNITS - 1)).unwrap();
        assert_eq!(storage.units, AREA_UNITS);
        assert!(matches!(storage.execute(ORIGIN, &set(AREA_UNITS)), Err(Error::Quota)));
        let extra = Operation::Set { name: vec![], value: vec![0] };
        assert!(matches!(storage.execute(ORIGIN, &extra), Err(Error::Quota)));
        let Outcome::Items(items) = storage.execute(ORIGIN, &Operation::GetItems).unwrap() else { panic!() };
        assert_eq!(items, [(vec![0xd800], vec![0xdc00; AREA_UNITS - 1])]);
        storage.execute(ORIGIN, &set(0)).unwrap();
        assert_eq!((storage.keys, storage.units), (1, 1));
        storage.execute(ORIGIN, &Operation::Clear).unwrap();
        assert_eq!((storage.keys, storage.units), (0, 0));
        assert!(storage.areas.is_empty());
    }

    #[test]
    fn the_key_limit_applies_to_insertions_and_removing_a_key_frees_a_slot() {
        let mut storage = Storage::open(None).unwrap();
        let set = |i| Operation::Set { name: vec![i], value: vec![i] };
        for i in 0..AREA_KEYS { storage.execute(ORIGIN, &set(i as u16)).unwrap(); }
        assert!(matches!(storage.execute(ORIGIN, &set(AREA_KEYS as u16)), Err(Error::Limit)));
        storage.execute(ORIGIN, &Operation::Set { name: vec![0], value: vec![3] }).unwrap();
        storage.execute(ORIGIN, &Operation::Remove { name: vec![0] }).unwrap();
        storage.execute(ORIGIN, &set(AREA_KEYS as u16)).unwrap();
        assert_eq!(storage.keys, AREA_KEYS);
        assert_eq!(storage.units, AREA_KEYS * 2);
    }

    #[test]
    fn empty_reads_do_not_exhaust_the_session_and_full_areas_stay_readable() {
        let mut storage = Storage::open(None).unwrap();
        let item = Operation::Set { name: vec![], value: vec![] };
        for i in 0..SESSION_AREAS {
            let origin = format!("https://{i}.test");
            storage.execute(&origin, &Operation::GetItems).unwrap();
            storage.execute(&origin, &item).unwrap();
        }
        let Outcome::Items(items) = storage.execute("https://0.test", &Operation::GetItems).unwrap() else { panic!() };
        assert_eq!(items, [(vec![], vec![])]);
        assert!(matches!(storage.execute(ORIGIN, &item), Err(Error::Limit)));
        storage.execute("https://0.test", &Operation::Clear).unwrap();
        storage.execute(ORIGIN, &item).unwrap();
        assert_eq!(storage.areas.len(), SESSION_AREAS);
    }
}
