use std::io;
use std::sync::atomic::Ordering;

use super::{BLOCK_REGIONS, INITIAL_STATES_OFFSET, MAX_INITIAL_PORTALS, Mapping, ROUTER_STATE_BYTES};

#[derive(Clone, Copy, Debug)]
pub(super) struct BlockPool {
    base: usize,
    pub(super) stride: usize,
    count: usize,
}

pub(super) const ROUTERS: BlockPool = BlockPool {
    base: INITIAL_STATES_OFFSET + MAX_INITIAL_PORTALS as usize * ROUTER_STATE_BYTES,
    stride: BLOCK_REGIONS[0].0,
    count: BLOCK_REGIONS[0].1 as usize,
};

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid shared block list") }

impl BlockPool {
    pub(super) fn data(size: usize) -> Option<Self> {
        let mut base = ROUTERS.base + ROUTERS.count * ROUTERS.stride;
        for &(stride, count) in &BLOCK_REGIONS[1..] {
            if size <= stride { return Some(Self { base, stride, count: count as usize }); }
            base += stride * count as usize;
        }
        None
    }

    pub(super) fn contains(self, offset: usize) -> bool {
        offset >= self.base + self.stride && offset < self.base + self.count * self.stride
            && (offset - self.base) % self.stride == 0
    }

    pub(super) fn allocate(self, mapping: &Mapping) -> io::Result<usize> {
        let head = mapping.word(self.base);
        let mut old = head.load(Ordering::Acquire);
        loop {
            let index = self.block_after(0, old)?;
            if index == 0 { return Err(io::Error::new(io::ErrorKind::OutOfMemory, "primary block pool exhausted")); }
            let offset = self.base + index * self.stride;
            let next = self.block_after(index, mapping.word(offset).load(Ordering::Acquire));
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

    pub(super) fn is_free(self, mapping: &Mapping, offset: usize) -> io::Result<bool> {
        let head = mapping.word(self.base);
        loop {
            let observed = head.load(Ordering::Acquire);
            let mut index = self.block_after(0, observed)?;
            let mut result = Err(invalid());
            for _ in 0..self.count {
                if index == 0 { result = Ok(false); break; }
                let current = self.base + index * self.stride;
                if current == offset { result = Ok(true); break; }
                let Ok(next) = self.block_after(index, mapping.word(current).load(Ordering::Acquire)) else { break; };
                index = next;
            }
            if head.load(Ordering::Acquire) == observed { return result; }
        }
    }

    pub(super) fn release(self, mapping: &Mapping, offset: usize) -> io::Result<()> {
        let index = (offset - self.base) / self.stride;
        let head = mapping.word(self.base);
        let mut old = head.load(Ordering::Acquire);
        loop {
            let first = self.block_after(0, old)?;
            if first == index { return Err(invalid()); }
            mapping.word(offset).store(relative(index, first), Ordering::Release);
            match head.compare_exchange_weak(old, head_for(old, index), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Ok(()),
                Err(changed) => old = changed,
            }
        }
    }

    fn block_after(self, index: usize, header: u32) -> io::Result<usize> {
        let next = index as i32 + 1 + i32::from((header >> 16) as i16);
        if !(0..self.count as i32).contains(&next) { return Err(invalid()); }
        Ok(next as usize)
    }
}

fn relative(index: usize, next: usize) -> u32 {
    ((next as i32 - index as i32 - 1) as u32) << 16
}

fn head_for(previous: u32, first: usize) -> u32 {
    relative(0, first) | u32::from((previous as u16).wrapping_add(1))
}
