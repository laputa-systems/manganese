use profile_local_storage::{DomString, KeyOrder};

fn key(value: &str) -> DomString { DomString::from(value) }
fn strings(order: &KeyOrder) -> Vec<String> { order.keys().map(|key| String::from_utf16(&key.0).unwrap()).collect() }

#[test]
fn renderer_insertion_deletion_and_reinsertion() {
    let mut order = KeyOrder::default();
    for name in ["b", "z", "a"] { order.insert(&key(name)); }
    assert_eq!(strings(&order), ["z", "a", "b"]);
    order.remove(&key("z"));
    assert_eq!(strings(&order), ["a", "b"]);
    order.insert(&key("z"));
    order.insert(&key("z"));
    assert_eq!(strings(&order), ["z", "a", "b"]);
}

#[test]
fn renderer_unicode_and_persistent_reopen() {
    let names = [key("b"), key("z"), key("a"), key("é"), key("Ā"), key("😀"), DomString(vec![0xd800]), DomString(vec![0xdc00]), key("")];
    let mut order = KeyOrder::default();
    for name in &names { order.insert(name); }
    let indices = [0, 5, 8, 2, 6, 3, 1, 7, 4];
    assert_eq!(order.keys().collect::<Vec<_>>(), indices.map(|i| &names[i]));
    order.clear();
    let encoded_order = [4, 5, 6, 7, 8, 2, 0, 1, 3];
    for i in encoded_order { order.insert(&names[i]); }
    let indices = [4, 5, 8, 2, 6, 3, 1, 7, 0];
    assert_eq!(order.keys().collect::<Vec<_>>(), indices.map(|i| &names[i]));
}

#[test]
fn renderer_growth_shrink_and_tombstones() {
    let mut order = KeyOrder::default();
    for i in 0..32 { order.insert(&key(&format!("key-{i}"))); }
    let grown = [2,28,9,10,6,11,30,17,16,23,8,19,22,12,7,5,20,0,24,26,4,18,25,3,21,14,15,1,27,31,13,29];
    assert_eq!(strings(&order), grown.map(|i| format!("key-{i}")));
    for i in 0..27 { order.remove(&key(&format!("key-{i}"))); }
    assert_eq!(strings(&order), ["key-28", "key-30", "key-27", "key-31", "key-29"]);
    for i in 0..20 { order.insert(&key(&format!("key-{i}"))); }
    let regrown = [28,2,12,9,10,7,5,6,0,11,4,18,30,3,17,14,15,16,1,27,31,29,8,13,19];
    assert_eq!(strings(&order), regrown.map(|i| format!("key-{i}")));
}

#[test]
fn renderer_hashes_lengths_across_rapid_hash_blocks() {
    let mut order = KeyOrder::default();
    for length in 0..90 { order.insert(&key(&"x".repeat(length))); }
    let expected = [7, 39, 56, 74, 61, 69, 24, 48, 70, 87, 20, 38, 44, 36, 30, 59, 65, 57, 42, 63, 12, 19, 0, 11, 9, 31, 58, 8, 17, 14, 6, 13, 86, 53, 35, 4, 25, 26, 83, 50, 21, 2, 52, 67, 55, 49, 64, 80, 3, 76, 51, 23, 82, 71, 79, 88, 10, 46, 28, 40, 72, 43, 89, 29, 16, 5, 45, 77, 78, 75, 60, 66, 47, 27, 81, 73, 15, 54, 1, 34, 18, 37, 84, 22, 33, 62, 41, 32, 85, 68];
    assert_eq!(order.keys().map(|key| key.0.len()).collect::<Vec<_>>(), expected);
}
