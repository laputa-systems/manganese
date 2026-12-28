//! Browser-owned settings for installed extension documents.

use super::{AREA_KEYS, AREA_UNITS, BTreeMap, DomString, Error, PageReply, SESSION_AREAS, SESSION_KEYS,
    SESSION_UNITS, Storage, StorageKey, StorageResult, storage_failure};
use devtools_endpoint::{cbor::{Token, Tokenizer}, dispatchable::read_json_member, json_parser::to_cbor};
use profile_local_storage::Change;

fn changes(text: Vec<u16>) -> Result<BTreeMap<DomString, DomString>, StorageResult> {
    let source = String::from_utf16(&text).map_err(|_| StorageResult::Denied)?;
    let encoded = to_cbor(source.as_bytes()).map_err(|_| StorageResult::Denied)?;
    let mut tokens = Tokenizer::new(&encoded);
    if tokens.token() != Token::Envelope { return Err(StorageResult::Denied); }
    tokens.enter_envelope();
    if tokens.token() != Token::MapStart { return Err(StorageResult::Denied); }
    tokens.next();
    let mut entries = BTreeMap::new();
    let mut remaining = AREA_UNITS;
    while tokens.token() != Token::Stop {
        if entries.len() >= AREA_KEYS { return Err(StorageResult::Limit); }
        let (key, value) = read_json_member(&mut tokens).map_err(|_| StorageResult::Denied)?;
        let value = DomString(value.encode_utf16().collect());
        remaining = remaining.checked_sub(key.len() + value.0.len()).ok_or(StorageResult::Quota)?;
        if entries.insert(DomString(key), value).is_some() { return Err(StorageResult::Denied); }
    }
    Ok(entries)
}

impl Storage {
    pub(crate) fn write_settings(&mut self, key: &StorageKey, text: Vec<u16>) -> Result<PageReply, StorageResult> {
        let entries = changes(text)?;
        if entries.is_empty() { return Ok(PageReply::Done(None)); }
        self.with_area(key.clone(), |storage, key, area| {
            let mut units = area.units;
            let mut added = 0;
            for (name, value) in &entries {
                if let Some(old) = area.values.get(name) {
                    units -= old.0.len();
                } else {
                    added += 1;
                    units += name.0.len();
                }
                units += value.0.len();
            }
            let total = storage.units - area.units + units;
            if units > AREA_UNITS { return Err(Error::Quota); }
            if area.values.len() + added > AREA_KEYS || storage.keys + added > SESSION_KEYS
                || total > SESSION_UNITS || storage.areas.len() == SESSION_AREAS {
                return Err(Error::Limit);
            }
            if let Some(profile) = &mut storage.profile {
                let batch: Vec<_> = entries.iter().map(|(name, value)| Change::Set { name, value }).collect();
                profile.database.apply(key, &batch).map_err(Error::Database)?;
            }
            storage.units = total;
            storage.keys += added;
            area.units = units;
            for (name, value) in entries {
                if !area.values.contains_key(&name) { area.order.insert(&name); }
                area.values.insert(name, value);
            }
            Ok(PageReply::Done(None))
        }).map_err(storage_failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> { text.encode_utf16().collect() }

    #[test]
    fn write_validates_the_entire_object_before_publishing_a_batch() {
        let mut storage = Storage::open(None).unwrap();
        let key = StorageKey::extension_local(&"a".repeat(32), &"b".repeat(32)).unwrap();
        let first = r#"{"data":{"name":"\ud800"},"error":{"status":4}}"#;
        let second = r#"{"data":{"name":"tea","rows":[1,false]},"error":null}"#;
        storage.write_settings(&key, units(first)).unwrap();
        for invalid in [r#"{"error":null,"data":}"#, r#"{"data":7,"d\u0061ta":8}"#, "[]", "true"] {
            assert!(matches!(storage.write_settings(&key, units(invalid)), Err(StorageResult::Denied)));
        }
        let free = AREA_UNITS - storage.units;
        let fill = format!(r#"{{"pad":"{}"}}"#, "x".repeat(free - 5));
        storage.write_settings(&key, units(&fill)).unwrap();
        assert_eq!(storage.units, AREA_UNITS);
        let over = r#"{"error":null,"data":{"name":"a much longer preference"}}"#;
        assert!(matches!(storage.write_settings(&key, units(over)), Err(StorageResult::Quota)));
        for (name, value) in changes(units(first)).unwrap() {
            assert_eq!(storage.areas[&key].values[&name], value);
        }
        storage.write_settings(&key, units(r#"{"pad":null}"#)).unwrap();
        storage.write_settings(&key, units(second)).unwrap();
        for (name, value) in changes(units(second)).unwrap() {
            assert_eq!(storage.areas[&key].values[&name], value);
        }
        assert_eq!(storage.keys, 3);
        assert_eq!(storage.units, storage.areas[&key].units);
    }
}
