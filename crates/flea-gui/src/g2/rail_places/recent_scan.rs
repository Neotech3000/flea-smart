//! The Recent place's bounded, background walk for files changed anywhere under Home.
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

pub(crate) const LIMIT: usize = 500;

type Candidate = Reverse<(SystemTime, PathBuf)>;

/// Returns the 500 newest regular files below Home, without following symlinks or entering hidden directories.
pub(crate) fn scan(home: &std::path::Path, cancelled: &AtomicBool) -> Vec<String> {
    let Ok(root) = home.canonicalize() else {
        return Vec::new();
    };
    if !root.is_dir() {
        return Vec::new();
    }

    let mut pending = vec![root];
    let mut newest: BinaryHeap<Candidate> = BinaryHeap::with_capacity(LIMIT + 1);
    while let Some(directory) = pending.pop() {
        if cancelled.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancelled.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let name = entry.file_name();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !hidden(&name) {
                    pending.push(entry.path());
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            let candidate = Reverse((modified, entry.path()));
            if newest.len() < LIMIT {
                newest.push(candidate);
            } else if newest.peek().is_some_and(|oldest| {
                let (candidate_time, candidate_path) = &candidate.0;
                let (oldest_time, oldest_path) = &oldest.0;
                candidate_time.cmp(oldest_time).is_gt()
                    || (candidate_time == oldest_time && candidate_path < oldest_path)
            }) {
                newest.pop();
                newest.push(candidate);
            }
        }
    }

    let mut paths: Vec<_> = newest.into_iter().map(|Reverse(item)| item).collect();
    paths.sort_by(|(left_time, left_path), (right_time, right_path)| {
        right_time
            .cmp(left_time)
            .then_with(|| left_path.cmp(right_path))
    });
    paths
        .into_iter()
        .map(|(_, path)| flea::bytename::path_text(&path).into_owned())
        .collect()
}

fn hidden(name: &OsStr) -> bool {
    name.as_bytes().first() == Some(&b'.')
}

#[cfg(test)]
#[path = "recent_scan_tests.rs"]
mod tests;
