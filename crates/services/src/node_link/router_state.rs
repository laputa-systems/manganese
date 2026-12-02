use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{BLOCK_REGIONS, INITIAL_STATES_OFFSET, MAX_INITIAL_PORTALS, Mapping, NodeLinkMemory, PRIMARY_BYTES,
    ROUTER_STATE_BYTES, STATUS_OFFSET, router_block_offset};

const POOL: usize = INITIAL_STATES_OFFSET + MAX_INITIAL_PORTALS as usize * ROUTER_STATE_BYTES;
const COUNT: usize = BLOCK_REGIONS[0].1 as usize;

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid shared router-state block") }

impl Mapping {
    pub(super) fn word(&self, offset: usize) -> &AtomicU32 {
        assert!(offset <= PRIMARY_BYTES - 4 && offset % 4 == 0);
        // SAFETY: the mapping is page-aligned and lives for the borrow. All concurrent
        // accesses to this aligned four-byte field use the ipcz atomic wire representation.
        unsafe { AtomicU32::from_ptr(self.0.as_ptr().cast::<u8>().add(offset).cast()) }
    }

    fn pop_router_block(&self) -> io::Result<usize> {
        let head = self.word(POOL);
        let mut old = head.load(Ordering::Acquire);
        loop {
            let index = block_after(0, old)?;
            if index == 0 { return Err(io::Error::new(io::ErrorKind::OutOfMemory, "primary router-state pool exhausted")); }
            let offset = POOL + index * ROUTER_STATE_BYTES;
            let next = block_after(index, self.word(offset).load(Ordering::Acquire));
            let next = match next {
                Ok(next) if next != index => next,
                _ if head.load(Ordering::Acquire) != old => { old = head.load(Ordering::Acquire); continue; }
                _ => return Err(invalid()),
            };
            match head.compare_exchange_weak(old, head_for(old, next), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Ok(offset),
                Err(changed) => old = changed,
            }
        }
    }

    fn is_free_router_block(&self, offset: usize) -> io::Result<bool> {
        let head = self.word(POOL);
        loop {
            let observed = head.load(Ordering::Acquire);
            let mut index = block_after(0, observed)?;
            let mut result = Err(invalid());
            for _ in 0..COUNT {
                if index == 0 { result = Ok(false); break; }
                let current = POOL + index * ROUTER_STATE_BYTES;
                if current == offset { result = Ok(true); break; }
                let Ok(next) = block_after(index, self.word(current).load(Ordering::Acquire)) else { break; };
                index = next;
            }
            if head.load(Ordering::Acquire) == observed { return result; }
        }
    }

    fn return_router_block(&self, offset: usize) -> io::Result<()> {
        let index = (offset - POOL) / ROUTER_STATE_BYTES;
        let head = self.word(POOL);
        let mut old = head.load(Ordering::Acquire);
        loop {
            let first = block_after(0, old)?;
            if first == index { return Err(invalid()); }
            self.word(offset).store(relative(index, first), Ordering::Release);
            match head.compare_exchange_weak(old, head_for(old, index), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Ok(()),
                Err(changed) => old = changed,
            }
        }
    }
}

fn block_after(index: usize, header: u32) -> io::Result<usize> {
    let next = index as i32 + 1 + i32::from((header >> 16) as i16);
    if !(0..COUNT as i32).contains(&next) { return Err(invalid()); }
    Ok(next as usize)
}

fn relative(index: usize, next: usize) -> u32 {
    ((next as i32 - index as i32 - 1) as u32) << 16
}

fn head_for(previous: u32, first: usize) -> u32 {
    relative(0, first) | u32::from((previous as u16).wrapping_add(1))
}

/// An owned reference to a central router state in a node link's shared primary buffer.
#[derive(Debug)]
pub struct RouterState {
    mapping: Arc<Mapping>,
    offset: usize,
    stable_bit: u32,
}

impl NodeLinkMemory {
    /// Allocates and initializes one router state with a single owned reference.
    ///
    /// # Errors
    /// Returns an error if the primary pool is exhausted or its free list is invalid.
    pub fn allocate_router_state(&self) -> io::Result<RouterState> {
        let offset = self.mapping.pop_router_block()?;
        for byte in (4..ROUTER_STATE_BYTES).step_by(4) {
            self.mapping.word(offset + byte).store(0, Ordering::Relaxed);
        }
        self.mapping.word(offset).store(1, Ordering::Release);
        Ok(RouterState { mapping: Arc::clone(&self.mapping), offset, stable_bit: 1 })
    }

    /// Adopts the reference conveyed by one received descriptor without incrementing it.
    /// The receiver consumes each transferred reference exactly once.
    ///
    /// # Errors
    /// Returns an error for an invalid offset or a block without a positive reference count.
    pub fn adopt_router_state(&self, offset: u32) -> io::Result<RouterState> {
        if !router_block_offset(offset) { return Err(invalid()); }
        let offset = offset as usize;
        let refs = self.mapping.word(offset).load(Ordering::Acquire);
        // ipcz free blocks have a zero low halfword and a signed successor in the high halfword.
        if (refs as i32) <= 0 || (refs as u16 == 0 && self.mapping.is_free_router_block(offset)?) { return Err(invalid()); }
        Ok(RouterState { mapping: Arc::clone(&self.mapping), offset, stable_bit: 2 })
    }
}

impl RouterState {
    /// Offset encoded in the primary-buffer fragment descriptor.
    pub fn offset(&self) -> u32 { self.offset as u32 }

    /// Reserves a separate reference for transmission. Dropping the reservation
    /// before successful publication releases it.
    ///
    /// # Errors
    /// Returns an error for an invalid or exhausted reference count.
    pub fn reserve_transfer(&self) -> io::Result<RouterTransferReservation<'_>> {
        self.mapping.word(self.offset).try_update(Ordering::AcqRel, Ordering::Acquire, |refs|
            (1..i32::MAX as u32).contains(&refs).then(|| refs + 1)).map_err(|_| invalid())?;
        Ok(RouterTransferReservation { state: self, sent: false })
    }

    /// Marks this end stable once it has drained its decaying links.
    pub fn mark_stable(&self) {
        self.mapping.word(self.offset + STATUS_OFFSET).fetch_or(self.stable_bit, Ordering::Relaxed);
    }

    /// True once both sides of the central link have marked themselves stable.
    pub fn both_sides_stable(&self) -> bool {
        self.mapping.word(self.offset + STATUS_OFFSET).load(Ordering::Relaxed) & 3 == 3
    }

    fn release(&self) -> io::Result<()> {
        let previous = self.mapping.word(self.offset).try_update(Ordering::AcqRel, Ordering::Acquire, |refs|
            ((refs as i32) > 0).then(|| refs - 1)).map_err(|_| invalid())?;
        if previous == 1 { self.mapping.return_router_block(self.offset)?; }
        Ok(())
    }
}

impl Drop for RouterState {
    fn drop(&mut self) {
        if let Err(error) = self.release() { let _ = writeln!(io::stderr().lock(), "releasing router state: {error}"); }
    }
}

/// Holds an extra shared reference until the sender publishes its descriptor.
#[derive(Debug)]
pub struct RouterTransferReservation<'a> {
    state: &'a RouterState,
    sent: bool,
}

impl RouterTransferReservation<'_> {
    /// Hands the reference to the receiver after the descriptor is successfully written.
    pub fn sent(mut self) { self.sent = true; }
}

impl Drop for RouterTransferReservation<'_> {
    fn drop(&mut self) {
        if !self.sent {
            if let Err(error) = self.state.release() { let _ = writeln!(io::stderr().lock(), "releasing unsent router state: {error}"); }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_link::{accept, offer};
    use std::collections::HashSet;
    use std::os::unix::net::UnixStream;

    fn drain(link: &NodeLinkMemory) -> Vec<RouterState> {
        let mut live = Vec::new();
        loop {
            match link.allocate_router_state() {
                Ok(block) => live.push(block),
                Err(error) if error.kind() == io::ErrorKind::OutOfMemory => return live,
                Err(error) => panic!("{error}"),
            }
        }
    }

    #[test]
    fn a_free_list_successor_is_never_adopted_as_a_reference_count() -> io::Result<()> {
        let (socket, peer) = UnixStream::pair()?;
        let broker = offer(&socket)?.connect_broker(8);
        let worker = accept(&peer)?;
        let first = broker.allocate_router_state()?;
        let _second = broker.allocate_router_state()?;
        let released = first.offset();
        drop(first);
        assert_eq!(worker.adopt_router_state(released).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(worker.allocate_router_state()?.offset(), released);
        Ok(())
    }

    #[test]
    fn concurrent_owners_exhaust_and_recover_the_shared_pool() -> io::Result<()> {
        let (socket, peer) = UnixStream::pair()?;
        let broker = offer(&socket)?.connect_broker(8);
        let worker = accept(&peer)?;
        assert!(worker.adopt_router_state(POOL as u32).is_err());
        assert!(worker.adopt_router_state((POOL + ROUTER_STATE_BYTES) as u32).is_err());
        let (first, second) = std::thread::scope(|scope| {
            let broker = scope.spawn(|| drain(&broker));
            let worker = drain(&worker);
            (broker.join().unwrap(), worker)
        });
        let offsets: HashSet<_> = first.iter().chain(&second).map(RouterState::offset).collect();
        assert_eq!(first.len() + second.len(), COUNT - 1);
        assert_eq!(offsets.len(), COUNT - 1);
        std::thread::scope(|scope| {
            scope.spawn(|| drop(first));
            drop(second);
        });
        let blocks = drain(&worker);
        assert_eq!(blocks.iter().map(RouterState::offset).collect::<HashSet<_>>(), offsets);
        for state in &blocks { drop(state.reserve_transfer()?); }
        drop(blocks);
        assert_eq!(drain(&broker).len(), COUNT - 1);
        Ok(())
    }
}
