use crate::DomString;

#[derive(Debug, Default)]
enum Bucket {
    #[default]
    Empty,
    Deleted,
    Occupied { key: DomString, hash: u32 },
}

/// The iteration order of a live Chromium local-storage area.
#[derive(Debug, Default)]
pub struct KeyOrder {
    buckets: Vec<Bucket>,
    live: usize,
    deleted: usize,
}

fn hash(key: &DomString) -> u32 {
    let mut bytes = Vec::new();
    if key.0.iter().all(|unit| *unit <= 0xff) {
        bytes.extend(key.0.iter().map(|unit| *unit as u8));
    } else {
        for unit in &key.0 { bytes.extend(unit.to_le_bytes()); }
    }
    let hash = (rapidhash::v1::rapidhash_v1(&bytes) & 0x00ff_ffff) as u32;
    if hash == 0 { 0x0080_0000 } else { hash }
}

impl KeyOrder {
    /// Adds a key; an existing key retains its position.
    ///
    /// # Panics
    ///
    /// Panics if the table cannot grow within the addressable capacity.
    pub fn insert(&mut self, key: &DomString) {
        if self.buckets.is_empty() { self.buckets.resize_with(8, Bucket::default); }
        let hash = hash(key);
        if !self.insert_hashed(key.clone(), hash) { return; }
        if self.live + self.deleted >= self.buckets.len() / 2 {
            let capacity = self.buckets.len();
            let target = if 6 * (self.live as u128) < 2 * (capacity as u128) { capacity } else { capacity.checked_mul(2).expect("storage key table exceeds addressable memory") };
            self.rehash(target);
        }
    }

    fn insert_hashed(&mut self, key: DomString, hash: u32) -> bool {
        let mask = self.buckets.len() - 1;
        let mut index = hash as usize & mask;
        let mut step = 0usize;
        let mut deleted = None;
        loop {
            match &self.buckets[index] {
                Bucket::Empty => {
                    let destination = deleted.unwrap_or(index);
                    if deleted.is_some() { self.deleted -= 1; }
                    self.buckets[destination] = Bucket::Occupied { key, hash };
                    self.live += 1;
                    return true;
                }
                Bucket::Deleted => deleted = Some(index),
                Bucket::Occupied { key: present, hash: stored } if *stored == hash && *present == key => return false,
                Bucket::Occupied { .. } => (),
            }
            step += 1;
            index = index.wrapping_add(step) & mask;
        }
    }

    fn rehash(&mut self, capacity: usize) {
        let old = std::mem::take(&mut self.buckets);
        self.buckets.resize_with(capacity, Bucket::default);
        self.live = 0;
        self.deleted = 0;
        for bucket in old {
            if let Bucket::Occupied { key, hash } = bucket { self.insert_hashed(key, hash); }
        }
    }

    /// Removes a key if present.
    pub fn remove(&mut self, key: &DomString) {
        if self.buckets.is_empty() { return; }
        let hash = hash(key);
        let mask = self.buckets.len() - 1;
        let mut index = hash as usize & mask;
        let mut step = 0usize;
        loop {
            match &self.buckets[index] {
                Bucket::Empty => return,
                Bucket::Occupied { key: present, hash: stored } if *stored == hash && present == key => {
                    self.buckets[index] = Bucket::Deleted;
                    self.live -= 1;
                    self.deleted += 1;
                    if self.buckets.len() > 8 && 6 * (self.live as u128) < self.buckets.len() as u128 {
                        self.rehash(self.buckets.len() / 2);
                    }
                    return;
                }
                _ => (),
            }
            step += 1;
            index = index.wrapping_add(step) & mask;
        }
    }

    /// Discards all keys and the table's previous ordering state.
    pub fn clear(&mut self) { *self = Self::default(); }

    /// Iterates keys in the order exposed by the live storage area.
    pub fn keys(&self) -> impl Iterator<Item = &DomString> {
        self.buckets.iter().filter_map(|bucket| match bucket { Bucket::Occupied { key, .. } => Some(key), _ => None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DomString, encode};

    fn keys(order: &KeyOrder) -> Vec<DomString> { order.keys().cloned().collect() }
    fn strings(values: &[&str]) -> Vec<DomString> { values.iter().map(|value| DomString::from(*value)).collect() }

    #[test]
    fn hydrogen_order_tracks_mutations_unicode_and_reopen() {
        let mut order = KeyOrder::default();
        for key in strings(&["b", "z", "a"]) { order.insert(&key); }
        assert_eq!(keys(&order), strings(&["z", "a", "b"]));
        order.remove(&DomString::from("z"));
        assert_eq!(keys(&order), strings(&["a", "b"]));
        order.insert(&DomString::from("z"));
        assert_eq!(keys(&order), strings(&["z", "a", "b"]));
        order.clear();
        let unicode = vec![DomString::from("b"), DomString::from("z"), DomString::from("a"), DomString::from("é"), DomString::from("Ā"), DomString::from("😀"), DomString(vec![0xd800]), DomString(vec![0xdc00]), DomString::from("")];
        for key in &unicode { order.insert(key); }
        let expected = vec![unicode[0].clone(), unicode[5].clone(), unicode[8].clone(), unicode[2].clone(), unicode[6].clone(), unicode[3].clone(), unicode[1].clone(), unicode[7].clone(), unicode[4].clone()];
        assert_eq!(keys(&order), expected);
        order.insert(&unicode[0]);
        assert_eq!(keys(&order), expected);
        let mut persisted = unicode.clone();
        persisted.sort_by_key(encode);
        let mut reopened = KeyOrder::default();
        for key in &persisted { reopened.insert(key); }
        let expected = vec![unicode[4].clone(), unicode[5].clone(), unicode[8].clone(), unicode[2].clone(), unicode[6].clone(), unicode[3].clone(), unicode[1].clone(), unicode[7].clone(), unicode[0].clone()];
        assert_eq!(keys(&reopened), expected);
    }

    #[test]
    fn hydrogen_order_after_growth_shrink_and_regrowth() {
        let mut order = KeyOrder::default();
        let key = |n| DomString::from(format!("key-{n}").as_str());
        for n in 0..32 { order.insert(&key(n)); }
        let numbers = |order: &KeyOrder| order.keys().map(|key| String::from_utf16(&key.0).expect("ascii").strip_prefix("key-").expect("prefix").parse::<usize>().expect("number")).collect::<Vec<_>>();
        assert_eq!(numbers(&order), vec![2,28,9,10,6,11,30,17,16,23,8,19,22,12,7,5,20,0,24,26,4,18,25,3,21,14,15,1,27,31,13,29]);
        for n in 0..27 { order.remove(&key(n)); }
        assert_eq!(numbers(&order), vec![28,30,27,31,29]);
        for n in 0..20 { order.insert(&key(n)); }
        assert_eq!(numbers(&order), vec![28,2,12,9,10,7,5,6,0,11,4,18,30,3,17,14,15,16,1,27,31,29,8,13,19]);
    }
    #[test]
    fn hydrogen_order_for_hash_length_boundaries() {
        let mut order = KeyOrder::default();
        for length in 0..99 { order.insert(&DomString::from("x".repeat(length).as_str())); }
        let lengths: Vec<_> = order.keys().map(|key| key.0.len()).collect();
        assert_eq!(lengths, vec![7,39,56,74,61,69,24,48,70,87,20,38,44,93,36,30,59,65,57,96,42,63,12,19,92,0,11,9,31,58,8,17,14,6,97,13,86,53,35,4,25,26,83,50,21,2,52,67,55,49,64,80,3,76,51,23,82,71,79,88,10,46,28,40,72,43,94,89,90,29,98,16,5,45,77,78,75,60,66,47,27,95,81,73,15,54,1,34,18,37,84,22,33,62,41,91,32,85,68]);
    }

    #[test]
    fn insertion_reuses_the_last_tombstone_in_the_probe_sequence() {
        let collision_keys: Vec<_> = (0..1000).map(|n| DomString::from(format!("collision-{n}").as_str()))
            .filter(|key| hash(key) & 7 == 0).take(4).collect();
        assert_eq!(collision_keys.len(), 4);
        let mut order = KeyOrder::default();
        for key in &collision_keys[..3] { order.insert(key); }
        order.remove(&collision_keys[0]);
        order.remove(&collision_keys[2]);
        order.insert(&collision_keys[3]);
        assert_eq!(keys(&order), vec![collision_keys[1].clone(), collision_keys[3].clone()]);
        order.remove(&DomString::from("not present"));
        assert_eq!(keys(&order), vec![collision_keys[1].clone(), collision_keys[3].clone()]);
    }

}
