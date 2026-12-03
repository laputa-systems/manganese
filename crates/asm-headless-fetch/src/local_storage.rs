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
    let mut sessions: Vec<(devtools_endpoint::endpoint::TargetLifetime, Option<BrowserStorage>)> = Vec::new();
    loop {
        sessions.retain(|(lifetime, _)| !lifetime.is_closed());
        let closed = async {
            let mut waits: Vec<_> = sessions.iter().map(|(lifetime, _)| {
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
            let (owner, profile) = if command.is_local() { (&mut storage, profile.as_deref()) } else {
                let lifetime = command.target_lifetime();
                let index = match sessions.iter().position(|(existing, _)| existing.same_target(&lifetime)) {
                    Some(index) => index,
                    None => { sessions.push((lifetime, None)); sessions.len() - 1 }
                };
                (&mut sessions[index].1, None)
            };
            execute(owner, profile, command.storage_origin(), command.operation()).map_err(|error| {
                eprintln!("serving DOM storage: {error}");
                LocalStorageError::Unavailable
            })
        } else { Err(LocalStorageError::TargetGone) };
        command.complete(result);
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
