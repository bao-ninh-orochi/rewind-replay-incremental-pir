#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

pub mod error;
pub mod layout;
pub mod noise;
pub mod patch;
pub mod pir;
pub mod prepared;
pub mod scheme;
pub mod size;

pub(crate) mod arith;
pub(crate) mod matvec;
pub(crate) mod parallel;
pub(crate) mod sampler;

pub use error::LweError;
pub use layout::Layout;
pub use noise::{
    DEFAULT_KAPPA, Geometry, MAX_PLAINTEXT_BITS, index_pir_params, max_plaintext_bits, meets_budget,
};
pub use patch::{CellDelta, patch_hint};
pub use pir::{
    Answer, Database, Hint, LweConfig, PublicMatrix, PublicParams, Query, QueryState, Seed, Setup,
    answer, compute_hint, compute_hint_parallel, expand_public_matrix,
    expand_public_matrix_parallel, query, random_seed, recover, recover_lazy, setup,
    setup_parallel,
};
pub use prepared::{
    PreparedQuery, PreparedState, prepare, query_prepared, recover_prepared, recover_prepared_lazy,
    repair_prepared, repair_prepared_state,
};
pub use scheme::{Frodo, LweScheme, Simple};
