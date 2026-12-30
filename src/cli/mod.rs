/// CLI argument parsing and command adapter modules.
pub mod args;
/// CLI-to-use-case execution adapter and command rendering boundary.
pub mod execute;
/// Process protocol for caller-controlled full-pull publication.
pub(crate) mod external_pull;
/// Admissibility of the global keys, by leaf of the command tree.
pub mod global_flags;
/// CLI-facing output helpers.
pub mod output;
mod sessions;
/// CLI signal routing helpers.
pub mod signal;

/// Offline report generation.
pub(crate) mod report;
mod source_history;
/// Previous command-line names accepted for one release cycle; checked against the parser.
pub mod synonyms;
