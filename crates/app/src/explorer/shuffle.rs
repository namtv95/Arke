//! The shuffle behind sorting by Random ([`SortColumn::Random`]).
//!
//! A folder is shuffled each time it is entered, and once more when Random is picked again. It
//! keeps its order while it is shown (refreshed, files added or renamed), and when the tab comes
//! back to it: with Back and Forward, or up from a folder inside it.

use std::hash::{BuildHasher as _, Hasher as _};
use std::path::Path;

use arke_core::{NavKind, SortColumn, SortSpec};

use super::Explorer;
use crate::folder_views::folder_key;

/// Folders whose shuffle a tab remembers.
const REMEMBERED: usize = 200;

/// The shuffle of the folder shown, and those of the folders visited before.
pub(super) struct Shuffle {
    seed: u32,
    /// Folder key and its seed, the last visited at the end.
    visited: Vec<(String, u32)>,
}

impl Shuffle {
    pub(super) const fn new() -> Self {
        Self {
            seed: 0,
            visited: Vec::new(),
        }
    }

    pub(super) const fn seed(&self) -> u32 {
        self.seed
    }

    /// The tab stays in the folder shuffled by `seed` after all.
    pub(super) const fn restore(&mut self, seed: u32) {
        self.seed = seed;
    }

    /// Opening the folder `key`: shuffled as last time when `back` there, else anew.
    fn enter(&mut self, key: String, back: bool) {
        let last = self.visited.iter().position(|(k, _)| *k == key);
        let last = last.map(|at| self.visited.remove(at).1);
        self.seed = last.filter(|_| back).unwrap_or_else(|| self.other_seed());
        if self.visited.len() >= REMEMBERED {
            self.visited.remove(0);
        }
        self.visited.push((key, self.seed));
    }

    /// A random seed other than the current one.
    fn other_seed(&self) -> u32 {
        // Each `RandomState` has keys of its own, random ones.
        let random = std::hash::RandomState::new().build_hasher().finish();
        let seed = (random >> 32) as u32;
        if seed == self.seed {
            seed.wrapping_add(1)
        } else {
            seed
        }
    }
}

impl Explorer {
    /// `path` is about to open: sets the shuffle it will be listed in.
    pub(super) fn shuffle_on_navigate(&mut self, path: &Path, kind: NavKind) {
        let up = self
            .current_path()
            .is_some_and(|here| here != path && here.starts_with(path));
        let back = up || kind != NavKind::New;
        self.folder_view.shuffle.enter(folder_key(path), back);
    }

    /// Shuffles the folder shown anew.
    pub(super) fn reshuffle(&mut self) {
        if let Some(key) = self.display_path().map(folder_key) {
            self.folder_view.shuffle.enter(key, false);
        }
    }

    /// `sort` with the shuffle of the folder shown, if it sorts by Random.
    pub(super) fn shuffled(&self, mut sort: SortSpec) -> SortSpec {
        if sort.uses(SortColumn::Random) {
            sort.seed = self.folder_view.shuffle.seed();
        }
        sort
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_shuffled_when_entered_and_kept_when_back() {
        let mut s = Shuffle::new();
        s.enter("a".into(), false);
        let a = s.seed();
        s.enter("a/b".into(), false);
        assert_ne!(s.seed(), a);
        s.enter("a".into(), true);
        assert_eq!(s.seed(), a, "back in it");
        s.enter("a".into(), false);
        assert_ne!(s.seed(), a, "entered again");
        // Only the last shuffle of a folder is kept, and not of too many folders.
        for n in 0..REMEMBERED * 2 {
            s.enter(format!("f{n}"), false);
        }
        assert_eq!(s.visited.len(), REMEMBERED);
    }
}
