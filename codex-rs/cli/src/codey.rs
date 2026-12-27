// The legacy `codex` build target runs the shared CLI unit tests.
#[cfg(not(test))]
include!("main.rs");
