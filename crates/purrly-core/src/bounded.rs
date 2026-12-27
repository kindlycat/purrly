//! A map for caches that would otherwise grow for as long as the app runs.

use std::borrow::Borrow;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// A map that forgets its oldest entry when a new one is over the limit.
pub struct BoundedMap<K, V> {
    map: HashMap<K, V>,
    /// The keys, oldest first.
    order: VecDeque<K>,
    limit: usize,
}

impl<K: Clone + Eq + Hash, V> BoundedMap<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            limit,
        }
    }

    pub fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.map.get(key)
    }

    pub fn contains_key<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.map.contains_key(key)
    }

    /// Adds or replaces an entry; one that is replaced keeps its age.
    pub fn insert(&mut self, key: K, value: V) {
        if self.map.insert(key.clone(), value).is_some() {
            return;
        }
        self.order.push_back(key);
        if self.order.len() > self.limit
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
    }

    pub fn retain(&mut self, keep: impl FnMut(&K, &mut V) -> bool) {
        self.map.retain(keep);
        self.order.retain(|key| self.map.contains_key(key));
    }
}

#[cfg(test)]
mod tests {
    use super::BoundedMap;

    #[test]
    fn forgets_the_oldest_entries() {
        let mut map = BoundedMap::new(2);
        map.insert("a", 1);
        map.insert("b", 2);
        map.insert("a", 3);
        assert_eq!((map.get("a"), map.get("b")), (Some(&3), Some(&2)));
        map.insert("c", 4);
        assert!(!map.contains_key("a"));
        assert_eq!((map.get("b"), map.get("c")), (Some(&2), Some(&4)));
        // A removed entry leaves room for another.
        map.retain(|key, _| *key != "b");
        map.insert("d", 5);
        assert_eq!((map.get("c"), map.get("d")), (Some(&4), Some(&5)));
    }
}
