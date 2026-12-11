use std::fmt::{Debug, Formatter};

#[derive(Default, Clone, Eq, PartialEq)]
pub struct OrderedMap<K, V> {
    items: Vec<(K, V)>
}

impl<K: PartialEq, V: SortKeyExtract> OrderedMap<K, V> {
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let prev = self.remove(&key);
        self.items.push((key, value));
        self.sort();
        prev
    }

    fn sort(&mut self) {
        self.items
            .sort_by_key(|(_, a)| a.sort_key());
    }

    /// Mutates every value and restores the sort order afterwards.
    pub fn update_all<F: FnMut(&K, &mut V)>(&mut self, mut f: F) {
        for (key, value) in &mut self.items {
            f(key, value);
        }
        self.sort();
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        if let Some(index) = self.items.iter().position(|(k, _)| k == key) {
            Some(self.items.remove(index).1)
        } else {
            None
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.items.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.items.iter().map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

impl<K: Debug, V: Debug> Debug for OrderedMap<K, V> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.items.iter().map(|(k, v)| (k, v)))
            .finish()
    }
}

pub trait SortKeyExtract {
    type Key: Ord;
    fn sort_key(&self) -> Self::Key;
}
