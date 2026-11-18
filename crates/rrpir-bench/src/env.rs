//! [`RunMeta`] — the two environment-supplied columns every CSV row in this
//! crate carries: which commit produced the number, and which machine ran
//! it.
//!
//! # Purpose
//!
//! A wall-clock number is meaningless without knowing what code and what
//! hardware produced it. `scripts/lib.sh` sets `RRPIR_GIT_COMMIT` (the
//! checked-out commit) and `RRPIR_MACHINE` (see `docs/bench-machine.md`)
//! before invoking any bench binary; [`RunMeta::from_env`] reads them, with
//! `"unknown"` as the honest fallback for a bench run by hand outside those
//! scripts.

/// The two environment-supplied provenance columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMeta {
    /// `RRPIR_GIT_COMMIT`, or `"unknown"`.
    pub git_commit: String,
    /// `RRPIR_MACHINE`, or `"unknown"`.
    pub machine: String,
    /// `RRPIR_BUILD_TAG`, or `"baseline"`: which compiler configuration
    /// built this binary (module docs).
    pub build: String,
}

impl RunMeta {
    /// Read both variables from the process environment.
    pub fn from_env() -> Self {
        Self::from_vars(
            std::env::var("RRPIR_GIT_COMMIT").ok(),
            std::env::var("RRPIR_MACHINE").ok(),
            std::env::var("RRPIR_BUILD_TAG").ok(),
        )
    }

    /// [`Self::from_env`]'s logic, parameterized so it has a unit test that
    /// does not mutate the process environment (`std::env::set_var` is
    /// `unsafe` on this toolchain and forbidden by this workspace's
    /// `unsafe_code = "forbid"` lint, and mutating real env vars would race
    /// against sibling tests running in parallel besides).
    fn from_vars(
        git_commit: Option<String>,
        machine: Option<String>,
        build: Option<String>,
    ) -> Self {
        Self {
            git_commit: git_commit.unwrap_or_else(|| "unknown".to_string()),
            machine: machine.unwrap_or_else(|| "unknown".to_string()),
            build: build
                .filter(|b| !b.is_empty() && !b.contains(','))
                .unwrap_or_else(|| "baseline".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_unknown_when_unset() {
        let m = RunMeta::from_vars(None, None, None);
        assert_eq!(m.git_commit, "unknown");
        assert_eq!(m.machine, "unknown");
        assert_eq!(m.build, "baseline");
    }

    #[test]
    fn passes_through_when_set() {
        let m = RunMeta::from_vars(
            Some("abc123".to_string()),
            Some("dev-mac".to_string()),
            Some("v3".to_string()),
        );
        assert_eq!(m.git_commit, "abc123");
        assert_eq!(m.machine, "dev-mac");
        assert_eq!(m.build, "v3");
    }

    /// A tag that would break the comma-separated CSV (no quoting) or is
    /// empty falls back to `baseline`.
    #[test]
    fn unusable_build_tag_falls_back_to_baseline() {
        for bad in ["", "a,b"] {
            let m = RunMeta::from_vars(None, None, Some(bad.to_string()));
            assert_eq!(m.build, "baseline");
        }
    }
}
