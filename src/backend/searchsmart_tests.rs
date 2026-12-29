use crate::backend::searchsession::Session;
use crate::backend::testdir::TestDir;
use std::fs::File;
use std::time::{Duration, SystemTime};

fn tree(name: &str, files: &[&str]) -> TestDir {
    let tree = TestDir::new(name);
    for file in files {
        let path = tree.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    tree
}

fn search(tree: &TestDir, query: &str) -> Vec<String> {
    let scope = tree.path().to_str().unwrap();
    let mut session = Session::open_sync(scope, scope, false);
    session.priors = None;
    crate::backend::searchsession::smart::set_test_enabled(true);
    let answer = session.query(1, query, 200).unwrap();
    answer.rows.into_iter().map(|row| row.0).collect()
}

fn position(rows: &[String], path: &str) -> usize {
    rows.iter()
        .position(|row| row == path)
        .unwrap_or_else(|| panic!("{path} missing from {rows:?}"))
}

fn set_age(path: &std::path::Path, days: u64) {
    let time = SystemTime::now() - Duration::from_secs(days * 86_400 + 3600);
    File::open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(time))
        .unwrap();
}

#[test]
fn smart_multi_word_matches_underscored_names() {
    let t = tree("smart-underscore", &["Documents/School/Global_Issues_Final_Project.docx", "Documents/other.txt"]);
    let rows = search(&t, "global issues");
    position(&rows, "Documents/School/Global_Issues_Final_Project.docx");
}

#[test]
fn smart_multi_word_matches_words_in_any_order() {
    let t = tree("smart-order", &["Documents/School/Global Issues Final Project.docx", "Documents/other.txt"]);
    let rows = search(&t, "issues global");
    position(&rows, "Documents/School/Global Issues Final Project.docx");
}

#[test]
fn smart_multi_word_matches_across_folder_and_file_with_hyphen() {
    let t = tree("smart-hyphen", &["Work/led-matrix/README.md", "Work/other/README.md"]);
    let rows = search(&t, "led matrix");
    position(&rows, "Work/led-matrix/README.md");
}

#[test]
fn smart_multi_word_matches_abbreviated_second_word() {
    let t = tree("smart-abbrev", &["Documents/School/Precal/homework-3.pdf", "Documents/School/Precal/notes.pdf"]);
    let rows = search(&t, "precal hw");
    position(&rows, "Documents/School/Precal/homework-3.pdf");
}

#[test]
fn smart_ignores_accents() {
    let t = tree("smart-accent", &["Documents/Career/résumé.pdf", "Documents/Career/cover.pdf"]);
    let rows = search(&t, "resume");
    position(&rows, "Documents/Career/résumé.pdf");
}

#[test]
fn smart_multi_word_tolerates_a_typo_in_one_word() {
    let t = tree("smart-typo-word", &["Documents/School/Global_Issues_Final_Project.docx", "Documents/other.txt"]);
    let rows = search(&t, "globol issues");
    position(&rows, "Documents/School/Global_Issues_Final_Project.docx");
}

#[test]
fn smart_three_letter_word_tolerates_a_typo() {
    let t = tree("smart-three", &["Documents/tax-2025.pdf", "Documents/other.txt"]);
    let rows = search(&t, "txa");
    position(&rows, "Documents/tax-2025.pdf");
}

#[test]
fn smart_typo_match_stays_below_a_clean_match() {
    let t = tree("smart-typo-below", &["budget.txt", "bugdet-notes.txt"]);
    let rows = search(&t, "budget");
    let clean = position(&rows, "budget.txt");
    let typo = position(&rows, "bugdet-notes.txt");
    assert!(clean < typo, "clean match leads the typo match: {rows:?}");
}

#[test]
fn smart_recently_modified_file_ranks_higher_among_comparable_matches() {
    let t = tree("smart-recent", &["a/report-draft.txt", "b/report-draft.txt"]);
    set_age(&t.path().join("a/report-draft.txt"), 400);
    set_age(&t.path().join("b/report-draft.txt"), 400);
    set_age(&t.path().join("a"), 400);
    set_age(&t.path().join("b"), 0);
    let rows = search(&t, "report draft");
    let newer = position(&rows, "b/report-draft.txt");
    let older = position(&rows, "a/report-draft.txt");
    assert!(newer < older, "recently touched folder leads: {rows:?}");
}

#[test]
fn smart_relaxed_fallback_returns_close_matches_when_no_file_has_every_word() {
    let t = tree("smart-relaxed", &["Documents/School/Precal/homework-3.pdf", "Pictures/vacation.jpg"]);
    let rows = search(&t, "precal zebra");
    position(&rows, "Documents/School/Precal/homework-3.pdf");
    assert!(!rows.iter().any(|row| row == "Pictures/vacation.jpg"), "{rows:?}");
}
