//! A bounded cache that keeps what is in use: two generations of values,
//! for the fonts and paragraph styles the macOS and iOS text engines make.

use std::hash::Hash;

use rustc_hash::FxHashMap;

/// Values by key, at most `LIMIT` in each of two generations. A value made
/// goes into the young generation; when that is full it becomes the old
/// one, and the old one's values, not asked for since, go. A value found in
/// the old generation moves back to the young one. So keys that keep coming
/// (an animated `fontSize`'s, a new one every frame) push out only what is
/// no longer asked for, where clearing everything at the limit would make
/// every value in use again.
pub struct Generations<K, V, const LIMIT: usize> {
    young: FxHashMap<K, V>,
    old: FxHashMap<K, V>,
}

impl<K, V, const LIMIT: usize> Default for Generations<K, V, LIMIT> {
    fn default() -> Self {
        Generations {
            young: FxHashMap::default(),
            old: FxHashMap::default(),
        }
    }
}

impl<K: Eq + Hash, V: Clone, const LIMIT: usize> Generations<K, V, LIMIT> {
    /// The value of `key`, made by `make` when neither generation has it.
    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> V {
        if let Some(value) = self.young.get(&key) {
            return value.clone();
        }
        let value = self.old.remove(&key).unwrap_or_else(make);
        if self.young.len() >= LIMIT {
            // The old generation's values were not asked for while the young
            // one filled: they go, and their map takes the next generation.
            std::mem::swap(&mut self.young, &mut self.old);
            self.young.clear();
        }
        self.young.insert(key, value.clone());
        value
    }

    /// Drops every value.
    pub fn clear(&mut self) {
        self.young.clear();
        self.old.clear();
    }

    /// How many values it holds: at most twice `LIMIT`.
    pub fn len(&self) -> usize {
        self.young.len() + self.old.len()
    }

    /// Whether it holds no value.
    pub fn is_empty(&self) -> bool {
        self.young.is_empty() && self.old.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values asked for every frame are made once while a new key comes
    /// every frame (an animated `fontSize`), and it stays bounded.
    #[test]
    fn keeps_values_in_use_while_new_keys_come() {
        let mut cache = Generations::<u32, u32, 8>::default();
        let mut made = 0;
        for frame in 0..1000 {
            for steady in 0..4 {
                cache.get_or_insert_with(steady, || {
                    made += 1;
                    steady
                });
            }
            let animated = 1000 + frame;
            cache.get_or_insert_with(animated, || {
                made += 1;
                animated
            });
            assert!(cache.len() <= 16);
        }
        assert_eq!(made, 4 + 1000);
    }

    /// It holds at most two generations: the latest keys stay, the first go.
    #[test]
    fn holds_at_most_two_generations() {
        let mut cache = Generations::<u32, u32, 4>::default();
        for key in 0..100 {
            cache.get_or_insert_with(key, || key);
        }
        assert!(cache.len() <= 8);
        let mut made = 0;
        cache.get_or_insert_with(99, || {
            made += 1;
            99
        });
        assert_eq!(made, 0);
        cache.get_or_insert_with(0, || {
            made += 1;
            0
        });
        assert_eq!(made, 1);
    }

    /// A value found in the old generation moves back to the young one and
    /// outlives the next turnover; one not asked for goes with it.
    #[test]
    fn an_old_value_asked_for_moves_back() {
        let mut cache = Generations::<u32, u32, 2>::default();
        cache.get_or_insert_with(1, || 1);
        cache.get_or_insert_with(2, || 2);
        // Young full: 1 and 2 are the old generation.
        cache.get_or_insert_with(3, || 3);
        let mut made = 0;
        cache.get_or_insert_with(1, || {
            made += 1;
            1
        });
        // Young (3, 1) full again: 2 goes.
        cache.get_or_insert_with(4, || 4);
        cache.get_or_insert_with(1, || {
            made += 1;
            1
        });
        assert_eq!(made, 0);
        cache.get_or_insert_with(2, || {
            made += 1;
            2
        });
        assert_eq!(made, 1);
    }

    #[test]
    fn clear_drops_every_value() {
        let mut cache = Generations::<u32, u32, 2>::default();
        for key in 0..5 {
            cache.get_or_insert_with(key, || key);
        }
        assert!(!cache.is_empty());
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }
}
