//! Explicit capabilities and resource limits for helper calls.

use std::{
    collections::BTreeMap,
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{Error, invalid};

/// Finite per-call ceilings for helper work and intermediate results.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Limits {
    /// Maximum bytes in an input or output where a helper allocates from it.
    pub max_bytes: usize,
    /// Maximum collection elements or nodes visited in one operation.
    pub max_items: usize,
    /// Maximum nesting depth for recursive operations.
    pub max_depth: usize,
    /// Maximum operation-specific work units.
    pub max_work: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self::new()
    }
}

impl Limits {
    /// Returns the default limits: 16 MiB, 1 million nodes, 128 levels, and
    /// 10 million work units. Helpers may impose lower hard ceilings.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_items: 1_000_000,
            max_depth: 128,
            max_work: 10_000_000,
        }
    }
}

/// Explicit call-site capabilities; no process environment or clock is read.
#[derive(Clone, Copy, Default)]
#[non_exhaustive]
pub struct Context<'a> {
    /// The caller-provided environment, if any.
    pub environment: Option<&'a BTreeMap<String, String>>,
    clock: Option<(i64, u32)>,
    limits: Limits,
}

impl fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("environment", &self.environment.map(|_| "[redacted]"))
            .field("clock", &self.clock)
            .field("limits", &self.limits)
            .finish()
    }
}

impl<'a> Context<'a> {
    /// Creates a context with default limits and no clock or environment.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            environment: None,
            clock: None,
            limits: Limits::new(),
        }
    }

    /// Builds a context over a caller-supplied environment.
    #[must_use]
    pub fn with_environment(environment: &'a BTreeMap<String, String>) -> Self {
        Self {
            environment: Some(environment),
            ..Self::default()
        }
    }

    /// Supplies an instant in UTC as Unix seconds and nanoseconds.
    ///
    /// Date helpers reject invalid nanoseconds or timestamps outside years
    /// 0001 through 9999 when they use the snapshot.
    #[must_use]
    pub const fn with_utc_timestamp(mut self, seconds: i64, nanos: u32) -> Self {
        self.clock = Some((seconds, nanos));
        self
    }

    /// Converts a caller-supplied `SystemTime` to the UTC snapshot without
    /// reading the clock.
    ///
    /// # Errors
    ///
    /// Returns an error if the Unix seconds cannot be represented as an `i64`.
    /// Date helpers apply their narrower civil-time range when called.
    pub fn with_system_time(self, time: SystemTime) -> Result<Self, Error> {
        let nanos_per_second = 1_000_000_000;
        let total = match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => {
                i128::from(duration.as_secs()) * nanos_per_second
                    + i128::from(duration.subsec_nanos())
            }
            Err(error) => {
                let duration = error.duration();
                -(i128::from(duration.as_secs()) * nanos_per_second
                    + i128::from(duration.subsec_nanos()))
            }
        };
        let out_of_range = || invalid("clock", "timestamp outside the Unix seconds range");
        let seconds =
            i64::try_from(total.div_euclid(nanos_per_second)).map_err(|_| out_of_range())?;
        let nanos =
            u32::try_from(total.rem_euclid(nanos_per_second)).map_err(|_| out_of_range())?;
        Ok(self.with_utc_timestamp(seconds, nanos))
    }

    /// Returns the supplied UTC snapshot, if one was provided.
    #[must_use]
    pub const fn unix_timestamp(&self) -> Option<(i64, u32)> {
        self.clock
    }

    /// Overrides the default per-call limits.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Returns the per-call limits.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Looks up a name without consulting the process environment.
    #[must_use]
    pub fn lookup(&self, name: &str) -> Option<&'a str> {
        self.environment
            .and_then(|environment| environment.get(name))
            .map(String::as_str)
    }
}
