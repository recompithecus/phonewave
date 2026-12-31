//! `keys::SecretService` against a real Secret Service provider. Skipped
//! unless `SPEECHD_TEST_SECRET` is set: run it in a session that has a
//! provider and an item `service=speechd account=test` whose secret is
//! that value (`secret-tool store --label=t service speechd account test`).

use speechd::config::SecretRef;
use speechd::keys::{KeyResolver, SecretService};

#[test]
fn reads_a_key_from_the_session_secret_service() {
    let Ok(expected) = std::env::var("SPEECHD_TEST_SECRET") else {
        eprintln!("skipped: SPEECHD_TEST_SECRET is not set");
        return;
    };
    let item = |account: &str| SecretRef::SecretService {
        service: "speechd".into(),
        account: account.into(),
    };
    assert_eq!(SecretService.resolve(&item("test")).unwrap(), expected);
    let missing = SecretService.resolve(&item("no-such-account")).unwrap_err();
    assert!(missing.contains("no keyring item"), "{missing}");
}
