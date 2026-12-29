use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::{fmt, io};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use devtools_endpoint::local_storage::{
    LocalStorageError, LocalStorageEvent as Event, LocalStorageOperation as Operation,
    LocalStorageOutcome as Outcome, LocalStorageRequests,
};
use profile_local_storage::{DomString, KeyOrder, ProfileStorage, StorageKey};
use rustix::fs::{FlockOperation, flock};

use web_protocol::{StorageRequest, StorageResult};

const AREA_UNITS: usize = web_protocol::MAX_STORAGE_BYTES / 2;
const AREA_KEYS: usize = web_protocol::MAX_STORAGE_KEYS as usize;
const SESSION_UNITS: usize = 32 * 1024 * 1024;
const SESSION_KEYS: usize = 131072;
const SESSION_AREAS: usize = 1024;

struct Profile {
    database: ProfileStorage,
    directory: PathBuf,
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
        Ok(Self { database, directory: profile, _lock: lock })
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

pub enum PageReply {
    Length(u32),
    Text(Option<Vec<u16>>),
    Done(Option<Event>),
}

fn storage_failure(error: Error) -> StorageResult {
    match error {
        Error::Quota => StorageResult::Quota,
        Error::Limit => StorageResult::Limit,
        Error::Database(error) => {
            eprintln!("manganese: local storage operation failed: {error}");
            StorageResult::Internal
        }
    }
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

    pub(crate) fn cookies_file(&self) -> Option<PathBuf> {
        self.profile.as_ref().map(|profile| profile.directory.join("Default").join("Cookies"))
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

    pub fn page(&mut self, origin: &str, request: StorageRequest, text: Vec<u16>) -> Result<PageReply, StorageResult> {
        let key = StorageKey::first_party_origin(origin).map_err(|_| StorageResult::Denied)?;
        self.page_in(key, request, text)
    }

    pub(crate) fn page_in(&mut self, key: StorageKey, request: StorageRequest, mut text: Vec<u16>) -> Result<PageReply, StorageResult> {
        let mutation = match request {
            StorageRequest::Set { key_bytes, .. } => {
                let split = key_bytes as usize / 2;
                if split > text.len() { return Err(StorageResult::Internal); }
                let value = text.split_off(split);
                Operation::Set { name: text, value }
            }
            StorageRequest::Remove { .. } => Operation::Remove { name: text },
            StorageRequest::Clear => Operation::Clear,
            StorageRequest::Key { index } => return self.with_area(key, |_, _, area| {
                Ok(PageReply::Text(area.order.keys().nth(index as usize).map(|k| k.0.clone())))
            }).map_err(storage_failure),
            StorageRequest::Get { .. } => return self.with_area(key, |_, _, area| {
                Ok(PageReply::Text(area.values.get(&DomString(text)).map(|v| v.0.clone())))
            }).map_err(storage_failure),
            StorageRequest::Length => return self.with_area(key, |_, _, area| {
                Ok(PageReply::Length(area.values.len() as u32))
            }).map_err(storage_failure),
        };
        match self.with_area(key, |storage, key, area| storage.apply(key, area, &mutation)).map_err(storage_failure)? {
            Outcome::Mutation(event) => Ok(PageReply::Done(event)),
            Outcome::Items(_) => Err(StorageResult::Internal),
        }
    }

    fn execute(&mut self, origin: &str, operation: &Operation) -> Result<Outcome, Error> {
        let key = StorageKey::first_party_origin(origin).map_err(Error::Database)?;
        self.with_area(key, |storage, key, area| storage.apply(key, area, operation))
    }

    fn with_area<T>(&mut self, key: StorageKey, action: impl FnOnce(&mut Self, &StorageKey, &mut Area) -> Result<T, Error>) -> Result<T, Error> {
        let mut area = self.load(&key)?;
        let result = action(self, &key, &mut area);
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

    pub async fn serve(storage: &RefCell<Self>, requests: LocalStorageRequests) -> io::Result<()> {
        while let Some(request) = requests.recv().await {
            let result = if !request.is_current() { Err(LocalStorageError::TargetGone) }
            else if !request.is_local() { Err(LocalStorageError::Unavailable) }
            else {
                match storage.borrow_mut().execute(request.storage_origin(), request.operation()) {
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
    fn extension_areas_are_bound_to_an_installation_and_invisible_to_web_origins() {
        let id = "a".repeat(32);
        let directory = "b".repeat(32);
        assert!(StorageKey::extension_local(&id, &"q".repeat(32)).is_err());
        assert!(StorageKey::extension_local("", &directory).is_err());
        let installed = StorageKey::extension_local(&id, &directory).unwrap();
        let mut storage = Storage::open(None).unwrap();
        let set = StorageRequest::Set { key_bytes: 2, value_bytes: 2 };
        let get = StorageRequest::Get { key_bytes: 2 };
        assert!(matches!(storage.page_in(installed.clone(), set, vec![17, 23]), Ok(PageReply::Done(_))));
        for other in [StorageKey::extension_local(&id, &id), StorageKey::extension_local(&directory, &directory)] {
            assert!(matches!(storage.page_in(other.unwrap(), get, vec![17]), Ok(PageReply::Text(None))));
        }
        assert!(matches!(storage.page(ORIGIN, get, vec![17]), Ok(PageReply::Text(None))));
        let private = format!("extension-local:{id}:{directory}");
        assert!(matches!(storage.page(&private, get, vec![17]), Err(StorageResult::Denied)));
        assert!(matches!(storage.page_in(installed, get, vec![17]), Ok(PageReply::Text(Some(value))) if value == [23]));
    }

    #[test]
    fn scripts_and_devtools_share_exact_key_and_value_units_within_one_origin() {
        use StorageRequest::*;
        let mut storage = Storage::open(None).unwrap();
        let key = vec![0, 0xd800];
        let set = Set { key_bytes: 4, value_bytes: 0 };
        assert!(matches!(storage.page(ORIGIN, set, key.clone()),
            Ok(PageReply::Done(Some(Event::Added { name, value }))) if name == key && value.is_empty()));
        assert!(matches!(storage.page(ORIGIN, set, key.clone()), Ok(PageReply::Done(None))));
        let get = Get { key_bytes: 4 };
        assert!(matches!(storage.page(ORIGIN, get, key.clone()), Ok(PageReply::Text(Some(text))) if text.is_empty()));
        assert!(matches!(storage.page("https://storage.test:8080", get, key.clone()), Ok(PageReply::Text(None))));
        assert!(matches!(storage.page(ORIGIN, Length, Vec::new()), Ok(PageReply::Length(1))));
        assert!(matches!(storage.page(ORIGIN, Key { index: 0 }, Vec::new()), Ok(PageReply::Text(Some(name))) if name == key));
        assert!(matches!(storage.page(ORIGIN, Key { index: u32::MAX }, Vec::new()), Ok(PageReply::Text(None))));
        assert!(matches!(storage.execute(ORIGIN, &Operation::GetItems), Ok(Outcome::Items(rows)) if rows == [(key.clone(), Vec::new())]));
        storage.execute(ORIGIN, &Operation::Set { name: key.clone(), value: vec![0xdcfe] }).unwrap();
        assert!(matches!(storage.page(ORIGIN, get, key.clone()), Ok(PageReply::Text(Some(value))) if value == [0xdcfe]));
        assert!(matches!(storage.page(ORIGIN, Remove { key_bytes: 4 }, key),
            Ok(PageReply::Done(Some(Event::Removed { .. })))));
        assert!(matches!(storage.execute(ORIGIN, &Operation::GetItems), Ok(Outcome::Items(rows)) if rows.is_empty()));
        assert!(matches!(storage.page(ORIGIN, Clear, Vec::new()), Ok(PageReply::Done(None))));
    }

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
