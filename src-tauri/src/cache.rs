use std::collections::VecDeque;

use crate::translator::TranslationResult;

pub const CACHE_CAPACITY: usize = 30;

pub fn hash_ocr_google_text(text: &str) -> u64 {
    fnv1a_64(b"ocr_gg:", text.trim().as_bytes())
}

pub fn hash_ocr_ai_text(text: &str) -> u64 {
    fnv1a_64(b"ocr_ai:", text.trim().as_bytes())
}

pub fn hash_image_bytes(bytes: &[u8]) -> u64 {
    fnv1a_64(b"img:", bytes)
}

fn fnv1a_64(prefix: &[u8], data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in prefix.iter().chain(data.iter()) {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub struct TranslationCache {
    capacity: usize,
    entries: VecDeque<(u64, TranslationResult)>,
}

impl Default for TranslationCache {
    fn default() -> Self {
        Self::new(CACHE_CAPACITY)
    }
}

impl TranslationCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn get(&mut self, key: u64) -> Option<TranslationResult> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        let (k, mut val) = self.entries.remove(pos)?;
        self.entries.push_back((k, val.clone()));
        val.cached = true;
        Some(val)
    }

    pub fn put(&mut self, key: u64, mut value: TranslationResult) {
        value.cached = false;
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    pub fn latest(&self) -> Option<TranslationResult> {
        self.entries.back().map(|(_, v)| v.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translator::{Provider, TranslationRow};

    fn sample_result(vi: &str) -> TranslationResult {
        TranslationResult {
            language: "en".into(),
            rows: vec![TranslationRow {
                source: "src".into(),
                english: None,
                vietnamese: vi.into(),
            }],
            model_used: "gemini-3.1-flash-lite".into(),
            provider: Provider::Gemini,
            used_vision: false,
            ocr_text: Some("src".into()),
            cached: false,
            token_usage: crate::translator::TokenUsage::default(),
        }
    }

    #[test]
    fn lru_evicts_oldest_and_promotes_hits() {
        let mut cache = TranslationCache::new(3);
        cache.put(1, sample_result("one"));
        cache.put(2, sample_result("two"));
        cache.put(3, sample_result("three"));

        // Touch key 1 so key 2 becomes LRU.
        let hit = cache.get(1).expect("key 1 should hit");
        assert!(hit.cached);
        assert_eq!(hit.rows[0].vietnamese, "one");

        cache.put(4, sample_result("four"));
        assert!(cache.get(2).is_none());
        assert!(cache.get(1).is_some());
        assert!(cache.get(3).is_some());
        assert!(cache.get(4).is_some());
        assert_eq!(cache.latest().unwrap().rows[0].vietnamese, "four");
    }

    #[test]
    fn enforces_30_item_default_capacity_and_domain_hashes() {
        assert_ne!(hash_ocr_ai_text("hello"), hash_image_bytes(b"hello"));
        assert_eq!(hash_ocr_ai_text("  hello  "), hash_ocr_ai_text("hello"));
        assert_eq!(
            hash_ocr_google_text("  hello  "),
            hash_ocr_google_text("hello")
        );

        let gg = hash_ocr_google_text("Hello");
        let ai = hash_ocr_ai_text("Hello");
        let img = hash_image_bytes(b"Hello");
        assert_ne!(gg, ai);
        assert_ne!(gg, img);
        assert_ne!(ai, img);

        let mut cache = TranslationCache::default();
        for i in 0..35u64 {
            cache.put(i, sample_result(&format!("item-{i}")));
        }
        assert!(cache.get(0).is_none());
        assert!(cache.get(4).is_none());
        assert!(cache.get(5).is_some());
        assert!(cache.get(34).is_some());
    }
}
