//! Items on their way out, kept by their owner until a deadline.

use std::slice;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
struct Entry<K, T> {
    key: K,
    item: T,
    after: Option<K>,
    until: Instant,
}

// Each entry names the item in front of it, present or leaving, and no two name the same one.
// So its place survives any change to the owner's list.
#[derive(Debug, Clone)]
pub struct Leaving<K, T> {
    entries: Vec<Entry<K, T>>,
}

impl<K, T> Default for Leaving<K, T> {
    fn default() -> Self {
        Self { entries: Vec::new() }
    }
}

impl<K: Clone + PartialEq, T> Leaving<K, T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// `after` is the key of the item in front of this one before it was removed. That item may
    /// be leaving too.
    pub fn push(&mut self, key: K, item: T, after: Option<&K>, now: Instant, duration: Duration) {
        self.entries
            .retain(|entry| entry.key != key);
        let after = self.last_behind(after).cloned();
        if duration.is_zero() {
            self.reattach(&key, after);
            return;
        }
        self.entries
            .push(Entry { key, item, after, until: now + duration });
    }

    /// Cancels the exit of an item that is present again.
    pub fn take(&mut self, key: &K) -> Option<T> {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.key == *key)?;
        Some(self.entries.remove(at).item)
    }

    /// Ends the exit of an item that will not be present again.
    pub fn end(&mut self, key: &K) -> Option<T> {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.key == *key)?;
        let gone = self.entries.remove(at);
        self.reattach(&gone.key, gone.after);
        Some(gone.item)
    }

    pub fn get(&self, key: &K) -> Option<&T> {
        self.entries
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| &entry.item)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.entries
            .iter()
            .map(|entry| entry.until)
            .min()
    }

    /// Drops what is due and says whether that was anything.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.entries.len();
        while let Some(at) = self
            .entries
            .iter()
            .position(|entry| entry.until <= now)
        {
            let gone = self.entries.remove(at);
            self.reattach(&gone.key, gone.after);
        }
        self.entries.len() != before
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The present items with the leaving ones at their old places. The flag is true for an item
    /// that is leaving.
    pub fn merge<'a, F>(&'a self, present: &'a [T], key: F) -> Merge<'a, K, T, F>
    where
        F: Fn(&'a T) -> &'a K,
    {
        Merge {
            entries: &self.entries,
            present,
            rest: present.iter(),
            key,
            front: Some(None),
            stray: self.entries.iter(),
            left: self.entries.len(),
        }
    }

    fn last_behind<'a>(&'a self, front: Option<&'a K>) -> Option<&'a K> {
        let mut last = front;
        for _ in 0..self.entries.len() {
            match behind(&self.entries, last) {
                Some(entry) => last = Some(&entry.key),
                None => break,
            }
        }
        last
    }

    fn reattach(&mut self, gone: &K, after: Option<K>) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.after.as_ref() == Some(gone))
        {
            entry.after = after;
        }
    }
}

fn behind<'a, K: PartialEq, T>(
    entries: &'a [Entry<K, T>],
    front: Option<&K>,
) -> Option<&'a Entry<K, T>> {
    entries
        .iter()
        .find(|entry| entry.after.as_ref() == front)
}

#[derive(Debug, Clone)]
pub struct Merge<'a, K, T, F> {
    entries: &'a [Entry<K, T>],
    present: &'a [T],
    rest: slice::Iter<'a, T>,
    key: F,
    front: Option<Option<&'a K>>,
    stray: slice::Iter<'a, Entry<K, T>>,
    left: usize,
}

impl<'a, K: PartialEq, T, F: Fn(&'a T) -> &'a K> Merge<'a, K, T, F> {
    fn leave(&mut self, entry: &'a Entry<K, T>) -> (&'a T, bool) {
        self.left -= 1;
        self.front = Some(Some(&entry.key));
        (&entry.item, true)
    }

    // The item in front went away without a `push`.
    fn is_stray(&self, entry: &Entry<K, T>) -> bool {
        entry
            .after
            .as_ref()
            .is_some_and(|after| {
                !self
                    .present
                    .iter()
                    .any(|item| (self.key)(item) == after)
                    && !self
                        .entries
                        .iter()
                        .any(|entry| entry.key == *after)
            })
    }
}

impl<'a, K: PartialEq, T, F: Fn(&'a T) -> &'a K> Iterator for Merge<'a, K, T, F> {
    type Item = (&'a T, bool);

    fn next(&mut self) -> Option<Self::Item> {
        if self.left > 0
            && let Some(front) = self.front.take()
            && let Some(entry) = behind(self.entries, front)
        {
            return Some(self.leave(entry));
        }
        if let Some(item) = self.rest.next() {
            self.front = Some(Some((self.key)(item)));
            return Some((item, false));
        }
        while self.left > 0
            && let Some(entry) = self.stray.next()
        {
            if self.is_stray(entry) {
                return Some(self.leave(entry));
            }
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let present = self.rest.len();
        (present, Some(present + self.left))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[derive(Debug, Clone, PartialEq)]
    struct Item(char);

    struct Owner {
        items: Vec<Item>,
        leaving: Leaving<char, Item>,
        start: Instant,
    }

    impl Owner {
        fn new(items: &str) -> Self {
            Self {
                items: items.chars().map(Item).collect(),
                leaving: Leaving::new(),
                start: Instant::now(),
            }
        }

        fn remove_for(&mut self, key: char, at: Duration, duration: Duration) {
            let index = self.index(key);
            let item = self.items.remove(index);
            let front = index
                .checked_sub(1)
                .map(|front| self.items[front].0);
            self.leaving.push(
                key,
                item,
                front.as_ref(),
                self.start + at,
                duration,
            );
        }

        fn remove(&mut self, key: char) {
            self.remove_for(key, Duration::ZERO, 120 * MS);
        }

        fn index(&self, key: char) -> usize {
            self.items
                .iter()
                .position(|item| item.0 == key)
                .expect("a present item")
        }

        /// Leaving items in brackets.
        fn shown(&self) -> String {
            let mut shown = String::new();
            for (item, leaving) in self
                .leaving
                .merge(&self.items, |item| &item.0)
            {
                if leaving {
                    shown.extend(['(', item.0, ')']);
                } else {
                    shown.push(item.0);
                }
            }
            shown
        }
    }

    #[test]
    fn an_exit_that_ends_early_leaves_the_others_in_place() {
        let mut owner = Owner::new("abcd");
        owner.remove('b');
        owner.remove('c');
        assert_eq!(owner.shown(), "a(b)(c)d");
        assert_eq!(owner.leaving.end(&'b'), Some(Item('b')));
        assert_eq!(owner.shown(), "a(c)d");
        assert_eq!(owner.leaving.end(&'b'), None);
    }

    #[test]
    fn an_item_stays_until_its_deadline() {
        let mut owner = Owner::new("abc");
        assert_eq!(owner.leaving.next_deadline(), None);
        owner.remove('b');
        let deadline = owner.start + 120 * MS;
        assert_eq!(owner.leaving.next_deadline(), Some(deadline));
        assert_eq!(owner.leaving.get(&'b'), Some(&Item('b')));
        assert!(!owner.leaving.expire(deadline - MS));
        assert_eq!(owner.shown(), "a(b)c");
        assert!(owner.leaving.expire(deadline));
        assert_eq!(owner.shown(), "ac");
        assert!(owner.leaving.is_empty());
        assert_eq!(owner.leaving.next_deadline(), None);
        assert!(!owner.leaving.expire(deadline + MS));
    }

    #[test]
    fn the_next_deadline_is_the_earliest_one() {
        let mut owner = Owner::new("abc");
        owner.remove_for('a', Duration::ZERO, 300 * MS);
        owner.remove_for('b', 50 * MS, 100 * MS);
        owner.remove_for('c', 60 * MS, 120 * MS);
        assert_eq!(
            owner.leaving.next_deadline(),
            Some(owner.start + 150 * MS)
        );
        assert!(
            owner
                .leaving
                .expire(owner.start + 150 * MS)
        );
        assert_eq!(owner.shown(), "(a)(c)");
        assert_eq!(
            owner.leaving.next_deadline(),
            Some(owner.start + 180 * MS)
        );
        assert!(
            owner
                .leaving
                .expire(owner.start + 400 * MS)
        );
        assert_eq!(owner.shown(), "");
    }

    #[test]
    fn a_zero_duration_holds_nothing() {
        let mut owner = Owner::new("abc");
        owner.remove_for('b', Duration::ZERO, Duration::ZERO);
        assert!(owner.leaving.is_empty());
        assert_eq!(owner.leaving.next_deadline(), None);
        assert_eq!(owner.shown(), "ac");
    }

    #[test]
    fn an_item_added_again_cancels_its_exit() {
        let mut owner = Owner::new("abc");
        owner.remove('b');
        owner.remove('c');
        assert_eq!(owner.shown(), "a(b)(c)");
        let back = owner
            .leaving
            .take(&'b')
            .expect("still leaving");
        owner.items.push(back);
        assert_eq!(
            owner.shown(),
            "ab(c)",
            "what was behind it stays behind it"
        );
        assert_eq!(owner.leaving.take(&'b'), None);
        assert!(
            owner
                .leaving
                .expire(owner.start + 120 * MS)
        );
        assert_eq!(owner.shown(), "ab");
    }

    #[test]
    fn a_second_exit_of_the_same_key_replaces_the_first() {
        let mut owner = Owner::new("ab");
        owner.remove('b');
        owner.items.push(Item('b'));
        owner.remove_for('b', 50 * MS, 120 * MS);
        assert_eq!(owner.shown(), "a(b)");
        assert_eq!(
            owner.leaving.next_deadline(),
            Some(owner.start + 170 * MS)
        );
    }

    #[test]
    fn items_keep_their_places_in_every_order_of_removal() {
        for order in ["bcd", "bdc", "cbd", "cdb", "dbc", "dcb"] {
            let mut owner = Owner::new("abcde");
            for (at, key) in order.chars().enumerate() {
                owner.remove_for(key, at as u32 * 10 * MS, 120 * MS);
            }
            assert_eq!(owner.shown(), "a(b)(c)(d)e", "{order}");
            let first = order
                .chars()
                .next()
                .expect("three keys");
            assert!(
                owner
                    .leaving
                    .expire(owner.start + 120 * MS)
            );
            assert_eq!(
                owner.shown(),
                "a(b)(c)(d)e".replace(&format!("({first})"), ""),
                "{order}"
            );
        }
        let mut owner = Owner::new("abc");
        for key in "abc".chars() {
            owner.remove(key);
        }
        assert_eq!(owner.shown(), "(a)(b)(c)");
    }

    #[test]
    fn a_list_replaced_as_a_whole_names_the_old_item_in_front() {
        let mut owner = Owner::new("abcde");
        let old = std::mem::replace(
            &mut owner.items,
            "xae".chars().map(Item).collect(),
        );
        let mut front = None;
        for item in old {
            let key = item.0;
            if !owner.items.contains(&item) {
                owner
                    .leaving
                    .push(key, item, front.as_ref(), owner.start, 120 * MS);
            }
            front = Some(key);
        }
        assert_eq!(owner.shown(), "xa(b)(c)(d)e");
    }

    #[test]
    fn a_change_to_the_present_items_moves_no_leaving_one() {
        let mut owner = Owner::new("abcd");
        owner.remove('c');
        owner.items.insert(0, Item('x'));
        owner.items.insert(3, Item('y'));
        assert_eq!(owner.shown(), "xab(c)yd");
        owner.remove_for('b', Duration::ZERO, Duration::ZERO);
        assert_eq!(
            owner.shown(),
            "xa(c)yd",
            "the item in front left without an exit"
        );
        owner.items.retain(|item| item.0 != 'a');
        assert_eq!(
            owner.shown(),
            "xyd(c)",
            "the item in front went without a word"
        );
    }

    #[test]
    fn clear_drops_everything() {
        let mut owner = Owner::new("abc");
        owner.remove('a');
        owner.remove('c');
        owner.leaving.clear();
        assert!(owner.leaving.is_empty());
        assert_eq!(owner.leaving.next_deadline(), None);
        assert_eq!(owner.shown(), "b");
    }
}
