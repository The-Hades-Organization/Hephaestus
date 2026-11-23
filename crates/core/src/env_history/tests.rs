use super::*;

fn prints(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, print)| ((*name).to_string(), (*print).to_string()))
        .collect()
}

fn key() -> EnvHistoryKey {
    EnvHistoryKey::from_master(&[7; key::MASTER_BYTES]).unwrap()
}

#[test]
fn diff_separates_added_removed_and_changed_by_fingerprint() {
    let before = prints(&[("KEEP", "a"), ("EDIT", "b"), ("GONE", "c")]);
    let after = prints(&[("KEEP", "a"), ("EDIT", "x"), ("NEW", "d")]);
    let diff = diff_fingerprints(&before, &after);
    assert_eq!(diff.added, ["NEW"]);
    assert_eq!(diff.removed, ["GONE"]);
    assert_eq!(diff.changed, ["EDIT"]);
}

#[test]
fn diff_of_equal_sets_is_empty() {
    let same = prints(&[("A", "1")]);
    assert_eq!(diff_fingerprints(&same, &same), NameDiff::default());
}

#[test]
fn retention_outside_the_range_is_refused() {
    assert!(EnvHistory::new(key(), 0).is_err());
    assert!(EnvHistory::new(key(), MAX_RETENTION + 1).is_err());
    assert_eq!(
        EnvHistory::new(key(), DEFAULT_RETENTION)
            .unwrap()
            .retention(),
        50
    );
}

#[test]
fn snapshot_keeps_the_text_and_decodes_the_values() {
    let snapshot = EnvSnapshot::parse("A=1\n# nota\nB=\"x \\\"y\\\" \\\\z\"\nA=2\n".to_string());
    assert_eq!(snapshot.values["A"], "2");
    assert_eq!(snapshot.values["B"], "x \"y\" \\z");
    assert!(snapshot.text.contains("# nota"));
}

#[test]
fn fingerprints_cover_every_name_without_exposing_values() {
    let history = EnvHistory::new(key(), 5).unwrap();
    let snapshot = EnvSnapshot::parse("TOKEN=segredo-123\nMODE=prod\n".to_string());
    let prints = history.fingerprints("loja", &snapshot).unwrap();
    assert_eq!(prints.len(), 2);
    assert!(prints.values().all(|p| !p.contains("segredo")));
}
