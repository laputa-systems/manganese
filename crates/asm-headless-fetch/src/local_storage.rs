use std::collections::{HashMap, hash_map::Entry};
use std::io;
use std::future::Future;
use std::path::{Path, PathBuf};

use devtools_endpoint::local_storage::{LocalStorageError, LocalStorageEvent, LocalStorageOperation, LocalStorageOutcome, LocalStorageRequests};
use profile_local_storage::{DomString, KeyOrder, ProfileStorage, StorageKey};

struct BrowserStorage {
    database: ProfileStorage,
    areas: HashMap<StorageKey, KeyOrder>,
}

pub(crate) async fn serve(requests: LocalStorageRequests, stopped: smol::channel::Receiver<()>, profile: Option<PathBuf>) -> io::Result<()> {
    let mut storage = None;
    let mut persisted: Option<profile_sessions::SessionStorage> = None;
    let mut sessions: Vec<(devtools_endpoint::endpoint::TargetLifetime, String, Option<BrowserStorage>)> = Vec::new();
    loop {
        for (lifetime, namespace, _) in &sessions {
            if lifetime.is_closed() {
                if let Some(storage) = &mut persisted { storage.delete_namespace(namespace)?; }
            }
        }
        sessions.retain(|(lifetime, _, _)| !lifetime.is_closed());
        let closed = async {
            let mut waits: Vec<_> = sessions.iter().map(|(lifetime, _, _)| {
                let lifetime = lifetime.clone();
                Box::pin(async move { lifetime.wait_closed().await; })
            }).collect();
            std::future::poll_fn(|cx| {
                for wait in &mut waits {
                    if wait.as_mut().poll(cx).is_ready() { return std::task::Poll::Ready(()); }
                }
                std::task::Poll::Pending
            }).await;
        };
        let next = smol::future::or(async { let _ = stopped.recv().await; None },
            smol::future::or(async { closed.await; Some(None) }, async { requests.recv().await.map(Some) })).await;
        let Some(next) = next else { break; };
        let Some(command) = next else { continue; };
        let result = if command.is_current() {
            if command.is_local() {
                execute(&mut storage, profile.as_deref(), command.storage_origin(), command.operation()).map_err(|error| {
                    eprintln!("serving local storage: {error}");
                    LocalStorageError::Unavailable
                })
            } else {
                let lifetime = command.target_lifetime();
                let index = match sessions.iter().position(|(existing, _, _)| existing.same_target(&lifetime)) {
                    Some(index) => index,
                    None => { sessions.push((lifetime, command.session_namespace().to_owned(), None)); sessions.len() - 1 }
                };
                match profile.as_deref() {
                    Some(profile) => execute_session(&mut persisted, &mut sessions[index].2, profile, command.session_namespace(), command.storage_origin(), command.operation()).map_err(|error| {
                        eprintln!("serving session storage: {error}");
                        LocalStorageError::Unavailable
                    }),
                    None => execute(&mut sessions[index].2, None, command.storage_origin(), command.operation()).map_err(|error| {
                        eprintln!("serving session storage: {error}");
                        LocalStorageError::Unavailable
                    }),
                }
            }
        } else { Err(LocalStorageError::TargetGone) };
        command.complete(result);
    }
    if let Some(storage) = &mut persisted {
        for (lifetime, namespace, _) in &sessions {
            if lifetime.is_closed() { storage.delete_namespace(namespace)?; }
        }
    }
    if let Some(storage) = storage { storage.database.close().map_err(io::Error::other)?; }
    Ok(())
}

fn execute(storage: &mut Option<BrowserStorage>, profile: Option<&Path>, origin: &str, request: &LocalStorageOperation)
    -> Result<LocalStorageOutcome, profile_local_storage::Error> {
    let area = StorageKey::first_party_origin(origin)?;
    if storage.is_none() {
        let database = match profile { Some(profile) => ProfileStorage::open(profile)?, None => ProfileStorage::in_memory()? };
        *storage = Some(BrowserStorage { database, areas: HashMap::new() });
    }
    let BrowserStorage { database, areas } = storage.as_mut().expect("the storage owner opened its database");
    let order = match areas.entry(area.clone()) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let mut order = KeyOrder::default();
            for (name, _) in database.entries(&area)? { order.insert(&name); }
            entry.insert(order)
        }
    };
    let event = match request {
        LocalStorageOperation::GetItems => {
            let mut values: HashMap<_, _> = database.entries(&area)?.into_iter().collect();
            let items = order.keys().map(|name| {
                let value = values.remove(name).expect("cached keys match the owned database");
                (name.0.clone(), value.0)
            }).collect();
            return Ok(LocalStorageOutcome::Items(items));
        }
        LocalStorageOperation::Set { name, value } => {
            let name = DomString(name.clone());
            let value = DomString(value.clone());
            let previous = database.get(&area, &name)?;
            if previous.as_ref() == Some(&value) { return Ok(LocalStorageOutcome::Mutation(None)); }
            database.set(&area, &name, &value)?;
            order.insert(&name);
            match previous {
                Some(old_value) => LocalStorageEvent::Updated { name: name.0, old_value: old_value.0, value: value.0 },
                None => LocalStorageEvent::Added { name: name.0, value: value.0 },
            }
        }
        LocalStorageOperation::Remove { name } => {
            let name = DomString(name.clone());
            if database.get(&area, &name)?.is_none() { return Ok(LocalStorageOutcome::Mutation(None)); }
            database.remove(&area, &name)?;
            order.remove(&name);
            LocalStorageEvent::Removed { name: name.0 }
        }
        LocalStorageOperation::Clear => {
            if order.keys().next().is_none() { return Ok(LocalStorageOutcome::Mutation(None)); }
            database.clear(&area)?;
            order.clear();
            LocalStorageEvent::Cleared
        }
    };
    Ok(LocalStorageOutcome::Mutation(Some(event)))
}

fn execute_session(storage: &mut Option<profile_sessions::SessionStorage>, memory: &mut Option<BrowserStorage>,
    profile: &Path, namespace: &str, origin: &str, request: &LocalStorageOperation) -> io::Result<LocalStorageOutcome> {
    if storage.is_none() { *storage = Some(profile_sessions::SessionStorage::open(profile)?); }
    let storage = storage.as_mut().expect("session storage is open");
    if memory.is_none() {
        *memory = Some(BrowserStorage { database: ProfileStorage::in_memory().map_err(io::Error::other)?, areas: HashMap::new() });
    }
    let database = memory.as_mut().expect("session memory is open");
    let area = StorageKey::first_party_origin(origin).map_err(io::Error::other)?;
    if !database.areas.contains_key(&area) {
        for (name, value) in storage.entries(namespace, origin)? {
            database.database.set(&area, &DomString(name), &DomString(value)).map_err(io::Error::other)?;
        }
    }
    let previous = execute(memory, None, origin, &LocalStorageOperation::GetItems).map_err(io::Error::other)?;
    let LocalStorageOutcome::Items(items) = previous else { unreachable!() };
    match request {
        LocalStorageOperation::GetItems => return Ok(LocalStorageOutcome::Items(items)),
        LocalStorageOperation::Set { name, value } => {
            if items.iter().find(|(key, _)| key == name).is_some_and(|(_, old)| old == value) {
                return Ok(LocalStorageOutcome::Mutation(None));
            }
            storage.set(namespace, origin, name, Some(value))?;
        }
        LocalStorageOperation::Remove { name } => {
            if !items.iter().any(|(key, _)| key == name) { return Ok(LocalStorageOutcome::Mutation(None)); }
            storage.set(namespace, origin, name, None)?;
        }
        LocalStorageOperation::Clear => {
            if items.is_empty() { return Ok(LocalStorageOutcome::Mutation(None)); }
            storage.clear(namespace, origin)?;
        }
    }
    execute(memory, None, origin, request).map_err(io::Error::other)
}
