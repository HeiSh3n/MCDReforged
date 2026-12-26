//! Port of `mcdreforged/utils/collection_utils.py`.

use std::collections::HashSet;
use std::hash::Hash;

/// Remove the duplicated items, keeping the first of each
pub fn unique_list<T: Eq + Hash + Clone>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|item| seen.insert(item.clone())).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn unique_list() {
        assert_eq!(super::unique_list(["b", "a", "b", "c", "a"]), ["b", "a", "c"]);
    }
}
