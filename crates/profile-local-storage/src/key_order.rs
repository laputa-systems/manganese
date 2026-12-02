/*
 * Copyright (C) 2005, 2006, 2007, 2008, 2011, 2012 Apple Inc. All rights
 * reserved.
 * Copyright (C) 2008 David Levin <levin@chromium.org>
 *
 * This library is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Library General Public
 * License as published by the Free Software Foundation; either
 * version 2 of the License, or (at your option) any later version.
 *
 * This library is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU Library
 * General Public License for more details.
 *
 * You should have received a copy of the GNU Library General Public License
 * along with this library; see the file COPYING.LIB.  If not, write to
 * the Free Software Foundation, Inc., 51 Franklin Street, Fifth Floor,
 * Boston, MA 02110-1301, USA.
 *
 */

/*
 * rapidhash - Very fast, high quality, platform-independent hashing algorithm.
 * Copyright (C) 2024 Nicolas De Carli
 *
 * Based on 'wyhash', by Wang Yi <godspeed_china@yeah.net>
 *
 * BSD 2-Clause License (https://www.opensource.org/licenses/bsd-license.php)
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions are
 * met:
 *
 *    * Redistributions of source code must retain the above copyright
 *      notice, this list of conditions and the following disclaimer.
 *    * Redistributions in binary form must reproduce the above
 *      copyright notice, this list of conditions and the following disclaimer
 *      in the documentation and/or other materials provided with the
 *      distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 * "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 * LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
 * A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
 * OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
 * SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
 * LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
 * DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
 * THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 * (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
 * OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 *
 * You can contact the author at:
 *   - rapidhash source repository: https://github.com/Nicoshev/rapidhash
 */

use crate::DomString;

#[derive(Default)]
/// The pinned renderer's local-storage key enumeration, including mutation history.
/// A reopened renderer must insert persisted keys in encoded-byte order before applying mutations.
pub struct KeyOrder {
    buckets: Vec<Bucket>,
    keys: usize,
    deleted: usize,
}

#[derive(Default)]
enum Bucket {
    #[default]
    Empty,
    Deleted,
    Occupied(DomString),
}

impl KeyOrder {
    pub fn insert(&mut self, key: &DomString) {
        if self.buckets.is_empty() { self.rehash(8); }
        let mask = self.buckets.len() - 1;
        let mut index = hash(key) as usize & mask;
        let mut step = 0;
        let mut deleted = None;
        loop {
            match &self.buckets[index] {
                Bucket::Empty => break,
                Bucket::Deleted => deleted = Some(index),
                Bucket::Occupied(existing) if existing == key => return,
                Bucket::Occupied(_) => {}
            }
            step += 1;
            index = (index + step) & mask;
        }
        if let Some(slot) = deleted {
            index = slot;
            self.deleted -= 1;
        }
        self.buckets[index] = Bucket::Occupied(key.clone());
        self.keys += 1;
        if (self.keys + self.deleted) * 2 >= self.buckets.len() {
            let size = if self.keys * 6 < self.buckets.len() * 2 { self.buckets.len() } else { self.buckets.len() * 2 };
            self.rehash(size);
        }
    }

    pub fn remove(&mut self, key: &DomString) {
        if self.buckets.is_empty() { return; }
        let mask = self.buckets.len() - 1;
        let mut index = hash(key) as usize & mask;
        let mut step = 0;
        loop {
            match &self.buckets[index] {
                Bucket::Empty => return,
                Bucket::Occupied(existing) if existing == key => break,
                _ => {}
            }
            step += 1;
            index = (index + step) & mask;
        }
        self.buckets[index] = Bucket::Deleted;
        self.keys -= 1;
        self.deleted += 1;
        if self.keys * 6 < self.buckets.len() && self.buckets.len() > 8 {
            self.rehash(self.buckets.len() / 2);
        }
    }

    pub fn clear(&mut self) { *self = Self::default(); }

    pub fn keys(&self) -> impl Iterator<Item = &DomString> {
        self.buckets.iter().filter_map(|bucket| match bucket { Bucket::Occupied(key) => Some(key), _ => None })
    }

    fn rehash(&mut self, size: usize) {
        let old = std::mem::replace(&mut self.buckets, std::iter::repeat_with(Bucket::default).take(size).collect());
        self.deleted = 0;
        let mask = size - 1;
        for bucket in old {
            if let Bucket::Occupied(key) = bucket {
                let mut index = hash(&key) as usize & mask;
                let mut step = 0;
                while !matches!(self.buckets[index], Bucket::Empty) {
                    step += 1;
                    index = (index + step) & mask;
                }
                self.buckets[index] = Bucket::Occupied(key);
            }
        }
    }
}

fn mix(a: u64, b: u64) -> u64 {
    let product = u128::from(a) * u128::from(b);
    (product as u64) ^ ((product >> 64) as u64)
}

fn read32(bytes: &[u8], offset: usize) -> u64 {
    u64::from(u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
}
fn read64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn hash(key: &DomString) -> u32 {
    let bytes: Vec<u8> = if key.0.iter().all(|unit| *unit <= 255) {
        key.0.iter().map(|unit| *unit as u8).collect()
    } else {
        key.0.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    };
    let len = bytes.len();
    let secret = [0x2d358dccaa6c78a5, 0x8bb84b93962eacc9, 0x4b33a62ed433d4a3];
    let mut seed = 0xbdd89aa982704029;
    seed ^= mix(seed ^ secret[0], secret[1]) ^ len as u64;
    let (mut a, mut b);
    if len <= 16 {
        if len >= 4 {
            let last = len - 4;
            a = (read32(&bytes, 0) << 32) | read32(&bytes, last);
            let delta = (len & 24) >> (len >> 3);
            b = (read32(&bytes, delta) << 32) | read32(&bytes, last - delta);
        } else if len > 0 {
            a = (u64::from(bytes[0]) << 56) | (u64::from(bytes[len >> 1]) << 32) | u64::from(bytes[len - 1]);
            b = 0;
        } else {
            a = 0;
            b = 0;
        }
    } else {
        let mut left = len;
        let mut offset = 0;
        if left > 48 {
            let mut see1 = seed;
            let mut see2 = seed;
            loop {
                seed = mix(read64(&bytes, offset) ^ secret[0], read64(&bytes, offset + 8) ^ seed);
                see1 = mix(read64(&bytes, offset + 16) ^ secret[1], read64(&bytes, offset + 24) ^ see1);
                see2 = mix(read64(&bytes, offset + 32) ^ secret[2], read64(&bytes, offset + 40) ^ see2);
                offset += 48;
                left -= 48;
                if left < 48 { break; }
            }
            seed ^= see1 ^ see2;
        }
        if left > 16 {
            seed = mix(read64(&bytes, offset) ^ secret[2], read64(&bytes, offset + 8) ^ seed ^ secret[1]);
            if left > 32 { seed = mix(read64(&bytes, offset + 16) ^ secret[2], read64(&bytes, offset + 24) ^ seed); }
        }
        a = read64(&bytes, offset + left - 16);
        b = read64(&bytes, offset + left - 8);
    }
    a ^= secret[1];
    b ^= seed;
    let product = u128::from(a) * u128::from(b);
    let result = mix(product as u64 ^ secret[0] ^ len as u64, (product >> 64) as u64 ^ secret[1]) as u32 & 0x00ff_ffff;
    if result == 0 { 0x0080_0000 } else { result }
}
