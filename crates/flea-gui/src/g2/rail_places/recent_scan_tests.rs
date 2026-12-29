use super::{scan, LIMIT};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, UNIX_EPOCH},
};

struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let parent = std::env::temp_dir().canonicalize().ok();
            let marked = self.0.is_absolute()
                && self.0.join(".flea-test-sandbox").is_file()
                && self.0.parent().and_then(|path| path.canonicalize().ok()) == parent;
            if marked {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
    }
}

fn scratch() -> Scratch {
    let base = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for attempt in 0..64u32 {
        let path = base.join(format!(
            "flea-recent-scan-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        if fs::create_dir(&path).is_ok() {
            let marker = File::create(path.join(".flea-test-sandbox")).unwrap();
            marker
                .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH))
                .unwrap();
            return Scratch(path);
        }
    }
    panic!("could not create a fresh recent-scan fixture");
}

fn file(path: &Path, second: u64) {
    let file = File::create(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(second)))
        .unwrap();
}

#[test]
fn scan_orders_modified_files_skips_hidden_directories_and_symlinks() {
    let home = scratch();
    fs::create_dir(home.join("Downloads")).unwrap();
    fs::create_dir(home.join(".private")).unwrap();
    file(&home.join("Downloads/new.zip"), 30);
    file(&home.join("older.txt"), 10);
    file(&home.join(".private/secret.txt"), 40);
    std::os::unix::fs::symlink(home.join("Downloads/new.zip"), home.join("linked.zip")).unwrap();

    let paths = scan(&home, &AtomicBool::new(false));
    let expected = [
        home.join("Downloads/new.zip"),
        home.join("older.txt"),
        home.join(".flea-test-sandbox"),
    ]
    .map(|path| path.to_string_lossy().into_owned());
    assert_eq!(
        paths, expected,
        "newest files lead; hidden directories and symlink files are not followed"
    );
    drop(home);
}

#[test]
fn scan_keeps_only_the_newest_bounded_file_set() {
    let home = scratch();
    for index in 0..LIMIT + 25 {
        file(&home.join(format!("file-{index:04}.txt")), index as u64 + 1);
    }

    let paths = scan(&home, &AtomicBool::new(false));
    assert_eq!(paths.len(), LIMIT);
    assert!(
        paths[0].ends_with("file-0524.txt"),
        "the newest timestamp is first"
    );
    assert!(
        paths[LIMIT - 1].ends_with("file-0025.txt"),
        "the oldest retained timestamp is the 500th newest"
    );
    drop(home);
}

#[test]
fn scan_can_stop_when_a_newer_request_supersedes_it() {
    let home = scratch();
    file(&home.join("one.txt"), 1);
    let cancelled = AtomicBool::new(true);
    assert!(scan(&home, &cancelled).is_empty());
    drop(home);
}
