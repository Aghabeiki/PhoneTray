//! Offline compatibility checks for the on-device helper's wire format.
//! These tests never compile, upload, or execute Android code.

#[test]
fn helper_requires_requested_user_and_emits_mismatch_protocol() {
    let source = std::fs::read_to_string("android/CatalogHelper.java").unwrap();
    assert!(source.contains("args.length != 1"));
    assert!(source.contains("parseUserId(args[0])"));
    assert!(source.contains("getCurrentUser"));
    assert!(source.contains("UserMismatch"));
    assert!(source.contains("CATALOG_ERROR_PREFIX"));
    assert!(source.contains("user_mismatch"));
}

#[test]
fn helper_marks_bounded_early_termination_instead_of_done() {
    let source = std::fs::read_to_string("android/CatalogHelper.java").unwrap();
    assert!(source.contains("CATALOG_INCOMPLETE_PREFIX"));
    assert!(source.contains("incompleteReason = \"apps\""));
    assert!(source.contains("incompleteReason = \"time\""));
    assert!(source.contains("incompleteReason = \"bytes\""));
    assert!(source.contains("terminalRecord(count, incompleteReason)"));
}
