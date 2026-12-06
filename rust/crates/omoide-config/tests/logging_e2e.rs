//! P1-6 acceptance: the global logger writes `<data_dir>/logs/omoide.log`
//! (where Python's `configure_file_logging(settings.general.data_dir / "logs")`
//! writes), follows a profile switch, and logs panics.

use omoide_config::logging::{configure_file_logging, init_logging};
use omoide_config::{RuntimeEnv, load_settings};

#[test]
fn log_file_in_profile_logs_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let env = RuntimeEnv::isolated(tmp.path().join("omoide"));
    let settings = load_settings(&env).unwrap();

    init_logging();
    init_logging(); // idempotent
    let log_dir = settings.general.data_dir.join("logs");
    let path = configure_file_logging(&log_dir).expect("file logging enabled");
    assert_eq!(
        path,
        std::path::absolute(log_dir.join("omoide.log")).unwrap()
    );
    tracing::info!(target: "omoide_config", "hello from the e2e test");

    let _ = std::panic::catch_unwind(|| panic!("deliberate test panic"));

    // A profile switch moves the file.
    let other = tmp.path().join("other_profile").join("logs");
    let moved = configure_file_logging(&other).unwrap();
    tracing::info!(target: "omoide_config", "after the switch");

    let first = std::fs::read_to_string(&path).unwrap();
    assert!(first.contains(" app INFO [") && first.contains("] File logging enabled at: "));
    assert!(first.contains("] hello from the e2e test"));
    assert!(first.contains(" app ERROR [") && first.contains("deliberate test panic"));
    assert!(!first.contains("after the switch"));
    let second = std::fs::read_to_string(&moved).unwrap();
    assert!(second.contains("] after the switch"));
}
