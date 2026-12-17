//! Filesystem configuration codecs, atomic writes, layered policy loader, watcher,
//! and multi-agent bidirectional sync for `agent-permissions`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

pub mod agent_files;
pub mod jsonc;
pub mod loader;
pub mod sync;
pub mod sync_error;
pub mod yaml_edit;

pub use agent_files::{
    CANONICAL_OWNED_KEYS, DecodeNativeResult, ParseResult, WriteAtomicError, WriteFileOptions,
    assert_unchanged, config_format_of_path, decode_native, default_file_name,
    default_omp_agent_dir, find_default_file, native_config_path, native_file_names,
    native_format_of_path, native_payload, omp_agent_dir, omp_global_config_path, parse_agent_file,
    parse_json, parse_native_json, pick_modelled, read_if_present, render_native_config,
    stringify_agent_file, validate_policy_value, write_backup, write_file_atomic, write_json_file,
    write_native_config,
};
pub use loader::{PolicyLoadError, PolicyLoadOptions, PolicyWatcher, load_policy, watch_policy};
pub use sync::{ChangeKind, FileChange, SYNC_OWNED_KEYS, SyncError, SyncOptions, SyncResult, sync};
pub use sync_error::{SyncRefusalReason, SyncRefusedError, SyncWriteError};
