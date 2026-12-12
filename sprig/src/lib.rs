//! Deterministic, side-effect-free helpers compatible with a safe Sprig subset.
//!
//! The helper set is ported from the reference implementation's
//! `SprigUpstreamParityTests`, which itself ports examples from upstream
//! Masterminds Sprig. `fixtures/sprig/upstream_parity.json` holds those
//! `(template, expected)` pairs and is the conformance oracle: a helper is not
//! finished until a pair that exercises it renders the expected bytes.
//!
//! # What "safe" means here
//!
//! Helpers do not access the process environment, host clock, filesystem,
//! network or randomness. `env` and `expandenv` use an injected environment;
//! `now` and `ago` require an explicit UTC snapshot. [`Context`] provides both
//! capabilities and finite per-call resource limits. Values and caller-authored
//! `fail` messages can contain sensitive data.
//!
//! # Registering a set of helpers
//!
//! [`FunctionGroup`] splits this crate's helpers the way Go Sprig's `genericMap`
//! is split, so a caller can register one section — [`group_names`] returns the
//! names in it — instead of every name by hand. [`hermetic_names`] is the subset
//! whose answer depends on nothing but its arguments, for a caller that needs the
//! same bytes from two runs.
//!
//! This crate is not a template engine and does not depend on one. An engine
//! loads these helpers by naming them once and dispatching on the name through
//! [`call`] or [`call_with`]. The `neotales-gotmpl-sprig` bridge owns integration
//! with `neotales-gotmpl`.
#![doc = include_str!("../README.md")]

use std::fmt::Write as _;
use std::{collections::BTreeMap, fmt};

mod context;
mod dates;
mod defaults;
mod dicts;
mod encoding;
mod env;
mod groups;
mod lists;
mod math;
mod musthelpers;
mod paths;
mod quotes;
mod regex;
mod semver;
mod strings;
mod support;
mod types;
mod urls;

pub use context::{Context, Limits};
pub use groups::{FunctionGroup, NONHERMETIC, group_names, hermetic_names};

/// The signature every helper module dispatches through.
///
/// Naming it once is not only shorter: written out inline, the type is complex
/// enough to trip `clippy::type_complexity` in all fifteen modules, and a named
/// type says what the contract *is* rather than leaving each module to spell it.
pub(crate) type Dispatch = fn(&str, &[Value], &Context<'_>) -> Option<Result<Value, Error>>;

pub use quotes::quote;

/// A value a template expression can produce.
///
/// Integers retain every bit; floating-point values retain their distinct kind.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// A text value.
    String(String),
    /// A boolean, which is also what a Go template's truthiness rules are applied
    /// to when deciding which branch to take.
    Bool(bool),
    /// An exact signed integer.
    Int(i64),
    /// An exact unsigned integer.
    Uint(u64),
    /// A binary floating-point value. NaN is unequal to every value, including itself.
    Float(f64),
    /// An explicit JSON or YAML null.
    ///
    /// Go renders a nil interface as `<no value>`, and this matches that so a
    /// template over a values file containing a null does not invent a spelling.
    Null,
    /// An ordered sequence.
    List(Vec<Value>),
    /// A keyed collection, rendered in sorted key order so output is stable.
    Map(BTreeMap<String, Value>),
    /// A value that reads as a string but is reached through named members.
    ///
    /// The reference's `TemplateValue.Object` is exactly this: a display string
    /// plus members plus methods. The display is what separates it from a plain
    /// map, and it is load-bearing rather than cosmetic — `semver` returns an
    /// object whose display is the canonical version, so
    /// `{{ semver "1.2.3" | (semver "1.3.3").Compare }}` can render the piped
    /// object and parse it back. A plain map would render its members, including
    /// the method, and no longer be a version.
    Object {
        /// How the value reads when it is rendered.
        display: String,
        /// The members reached with a field path.
        members: BTreeMap<String, Value>,
    },
    /// A value that is called rather than read.
    ///
    /// The reference's `semver` returns an object carrying a `Compare` method,
    /// and `{{ semver "1.2.3" | (semver "1.3.3").Compare }}` is a fixture case:
    /// the field is a delegate, so reading it yields something to invoke rather
    /// than something to print. A method names the helper it delegates to, and
    /// the value it was reached through is passed as that helper's first
    /// argument.
    Method {
        /// The helper the method delegates to.
        helper: String,
        /// The value the method was reached through, passed as its first
        /// argument.
        receiver: Box<Value>,
    },
}

// This ceiling protects bounded recursion before helpers clone or compare.
pub(crate) const MAX_VALUE_DEPTH: usize = 128;

enum RenderFrame<'a> {
    List(std::slice::Iter<'a, Value>),
    Map(std::collections::btree_map::Iter<'a, String, Value>),
}

impl Value {
    /// Returns an exact signed integer for numeric values in the `i64` range.
    ///
    /// Fractional, non-finite and non-numeric values return `None`.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Uint(value) => i64::try_from(*value).ok(),
            Self::Float(value) if value.fract() == 0.0 => truncated_i64(*value),
            _ => None,
        }
    }

    /// Returns an exact unsigned integer for numeric values in the `u64` range.
    ///
    /// Fractional, negative, non-finite and non-numeric values return `None`.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(value) => u64::try_from(*value).ok(),
            Self::Uint(value) => Some(*value),
            Self::Float(value) if value.fract() == 0.0 => truncated_u64(*value),
            _ => None,
        }
    }

    /// Reports whether this value is falsy under template truth rules.
    ///
    /// Null, false, numeric zeros (including negative zero), and empty strings,
    /// lists, and maps are falsy. Objects, methods and NaN are truthy.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::String(value) => value.is_empty(),
            Self::Bool(value) => !*value,
            Self::Int(value) => *value == 0,
            Self::Uint(value) => *value == 0,
            Self::Float(value) => *value == 0.0,
            Self::Null => true,
            Self::List(values) => values.is_empty(),
            Self::Map(values) => values.is_empty(),
            Self::Object { .. } | Self::Method { .. } => false,
        }
    }

    /// Borrows a string value, or returns `None` for other kinds.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Renders this value into a string.
    ///
    /// At most 128 levels of lists and maps are expanded; deeper collections
    /// are printed as `[...]` or `map[...]`. This convenience method has no
    /// output byte cap. Helper calls enforce [`Limits`] separately.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = self.write_rendered(&mut out);
        out
    }

    pub(crate) fn write_rendered(&self, out: &mut impl fmt::Write) -> fmt::Result {
        let mut frames = Vec::new();
        let mut current = self;
        loop {
            match current {
                Self::String(value) | Self::Object { display: value, .. } => {
                    out.write_str(value)?;
                }
                Self::Method { helper, .. } => out.write_str(helper)?,
                Self::Bool(value) => write!(out, "{value}")?,
                Self::Int(value) => write!(out, "{value}")?,
                Self::Uint(value) => write!(out, "{value}")?,
                Self::Float(value) => write_float(out, *value)?,
                Self::Null => out.write_str("<no value>")?,
                Self::List(_) if frames.len() >= MAX_VALUE_DEPTH => out.write_str("[...]")?,
                Self::Map(_) if frames.len() >= MAX_VALUE_DEPTH => out.write_str("map[...]")?,
                Self::List(values) => {
                    out.write_char('[')?;
                    let mut items = values.iter();
                    if let Some(first) = items.next() {
                        frames.push(RenderFrame::List(items));
                        current = first;
                        continue;
                    }
                    out.write_char(']')?;
                }
                Self::Map(values) => {
                    out.write_str("map[")?;
                    let mut items = values.iter();
                    if let Some((key, first)) = items.next() {
                        write!(out, "{key}:")?;
                        frames.push(RenderFrame::Map(items));
                        current = first;
                        continue;
                    }
                    out.write_char(']')?;
                }
            }
            current = loop {
                match frames.last_mut() {
                    Some(RenderFrame::List(items)) => {
                        if let Some(value) = items.next() {
                            out.write_char(' ')?;
                            break value;
                        }
                    }
                    Some(RenderFrame::Map(items)) => {
                        if let Some((key, value)) = items.next() {
                            write!(out, " {key}:")?;
                            break value;
                        }
                    }
                    None => return Ok(()),
                }
                out.write_char(']')?;
                frames.pop();
            };
        }
    }

    /// Coerces this value to a float, possibly rounding integers above 2^53.
    ///
    /// Booleans become `0.0` or `1.0`; strings are parsed after trimming.
    /// Unconvertible values return `0.0`. Use the checked integer accessors
    /// for exact integer work.
    #[must_use]
    pub fn as_f64(&self) -> f64 {
        match self {
            Self::Float(value) => *value,
            #[allow(clippy::cast_precision_loss)]
            Self::Int(value) => *value as f64,
            #[allow(clippy::cast_precision_loss)]
            Self::Uint(value) => *value as f64,
            Self::Bool(value) => f64::from(u8::from(*value)),
            Self::String(value) => value.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Reports template truthiness. Nonempty strings and NaN are truthy.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        !self.is_empty()
    }

    /// Coerces this value to a boolean. A string coerces to true only if it is
    /// `"true"`; for template conditions use [`Self::is_truthy`] instead.
    #[must_use]
    pub fn as_bool(&self) -> bool {
        match self {
            Self::String(value) => value == "true",
            _ => self.is_truthy(),
        }
    }

    /// Returns the elements of a list, or a single-element list for a scalar.
    ///
    /// Sprig's list helpers accept a scalar as a one-element list, which is what
    /// makes `append "a" "b"` and `append (list "a") "b"` both spell a two
    /// element list.
    #[must_use]
    pub fn as_list(&self) -> Vec<Value> {
        match self {
            Self::List(values) => values.clone(),
            // A null and a method are both empty: a null has no elements, and a
            // method is not a one-element list, because a helper that walks a
            // list must not find a callable in it.
            Self::Null | Self::Method { .. } => Vec::new(),
            other => vec![other.clone()],
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
pub(crate) fn truncated_i64(value: f64) -> Option<i64> {
    if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value) {
        return None;
    }
    Some(value as i64)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn truncated_u64(value: f64) -> Option<u64> {
    (0.0..18_446_744_073_709_551_616.0)
        .contains(&value)
        .then_some(value as u64)
}

/// Writes the shortest round-trip float with a signed two-digit exponent in
/// scientific notation and a fractional marker for whole decimal floats.
#[allow(clippy::items_after_statements)]
fn write_float(out: &mut impl fmt::Write, value: f64) -> fmt::Result {
    if value.is_nan() {
        return out.write_str("NaN");
    }
    if value.is_infinite() {
        return out.write_str(if value.is_sign_positive() {
            "+Inf"
        } else {
            "-Inf"
        });
    }
    if value == 0.0 || (0.0001..1_000_000.0).contains(&value.abs()) {
        write!(out, "{value}")?;
        if value.fract() == 0.0 {
            out.write_str(".0")?;
        }
        return Ok(());
    }
    // A shortest f64 mantissa has at most 17 digits and a three-digit
    // exponent. Stage just that scalar on the stack to normalize its exponent.
    struct Scientific {
        bytes: [u8; 32],
        len: usize,
    }
    impl fmt::Write for Scientific {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let end = self.len + text.len();
            self.bytes
                .get_mut(self.len..end)
                .ok_or(fmt::Error)?
                .copy_from_slice(text.as_bytes());
            self.len = end;
            Ok(())
        }
    }
    let mut scientific = Scientific {
        bytes: [0; 32],
        len: 0,
    };
    write!(scientific, "{value:e}")?;
    let text = std::str::from_utf8(&scientific.bytes[..scientific.len]).map_err(|_| fmt::Error)?;
    let (mantissa, exponent) = text.split_once('e').ok_or(fmt::Error)?;
    let (sign, digits) = exponent
        .strip_prefix('-')
        .map_or(('+', exponent), |digits| ('-', digits));
    write!(
        out,
        "{mantissa}e{sign}{}{digits}",
        if digits.len() == 1 { "0" } else { "" }
    )
}

/// Why a template helper refused to run.
///
/// Each variant is something the caller can act on. A helper that receives an
/// empty value where an empty-aware answer exists is not an error, because every
/// empty-aware helper has a defined answer for that.
#[derive(Clone, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The helper needs a caller-supplied clock.
    MissingClock,
    /// A configured resource ceiling was exceeded.
    ResourceLimit {
        /// The resource category.
        resource: &'static str,
        /// The configured ceiling.
        limit: usize,
    },
    /// The template named a helper that does not exist, with the name. A near
    /// match is the usual cause, so the message says what was expected.
    UnknownHelper(String),
    /// A helper was called with the wrong number of arguments.
    ///
    /// `expected` describes the accepted shape, which for a variadic helper is a
    /// range like `2 to 4` or `at least 1` rather than a single count.
    WrongArgumentCount {
        /// The helper that was called.
        helper: String,
        /// The shape it accepts, such as `2 to 4` or `at least 1` for a
        /// variadic helper, rather than a single count.
        expected: String,
        /// How many arguments were actually passed.
        actual: usize,
    },
    /// A helper refused its arguments for a reason the caller can act on.
    ///
    /// This is for a value of the wrong type, a non-numeric string where a number
    /// is required, or a key that is not present. It is deliberately not used for
    /// "this value is empty", because every empty-aware helper has a defined
    /// answer for that.
    InvalidArgument {
        /// The helper that refused.
        helper: String,
        /// What was wrong with the arguments.
        message: String,
    },
}

impl fmt::Debug for Error {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingClock => output.write_str("MissingClock"),
            Self::ResourceLimit { resource, limit } => output
                .debug_struct("ResourceLimit")
                .field("resource", resource)
                .field("limit", limit)
                .finish(),
            Self::UnknownHelper(_) => output.write_str("UnknownHelper"),
            Self::WrongArgumentCount { actual, .. } => output
                .debug_struct("WrongArgumentCount")
                .field("actual", actual)
                .finish_non_exhaustive(),
            Self::InvalidArgument { .. } => output.write_str("InvalidArgument"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingClock => write!(output, "helper requires a caller-supplied clock"),
            Self::ResourceLimit { resource, limit } => write!(
                output,
                "helper resource limit exceeded: {resource} (limit {limit})"
            ),
            Self::UnknownHelper(helper) => {
                write!(output, "unsupported safe Sprig helper: {helper}")
            }
            Self::WrongArgumentCount {
                helper,
                expected,
                actual,
            } => write!(
                output,
                "safe Sprig helper {helper} expects {expected} arguments, received {actual}"
            ),
            Self::InvalidArgument { helper, message } => {
                write!(output, "safe Sprig helper {helper}: {message}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Returns the fallback when `value` is empty in the supported value model.
///
/// `false`, empty strings, empty lists, and empty maps are empty. The selected
/// argument is returned without converting its value type to a string.
#[must_use]
pub fn default(fallback: &Value, value: &Value) -> Value {
    if value.is_empty() {
        fallback.clone()
    } else {
        value.clone()
    }
}

/// Checks an argument count against an inclusive range.
///
/// `max` of `None` means unbounded, which is how the variadic helpers declare
/// that they take any number of trailing arguments.
pub(crate) fn arity(
    helper: &str,
    actual: usize,
    min: usize,
    max: Option<usize>,
) -> Result<(), Error> {
    let within = actual >= min && max.is_none_or(|max| actual <= max);
    if within {
        return Ok(());
    }
    let expected = match max {
        None => format!("at least {min}"),
        Some(max) if max == min => format!("{min}"),
        Some(max) => format!("{min} to {max}"),
    };
    Err(Error::WrongArgumentCount {
        helper: helper.to_owned(),
        expected,
        actual,
    })
}

/// Reports an argument a helper cannot use.
pub(crate) fn invalid(helper: &str, message: impl Into<String>) -> Error {
    Error::InvalidArgument {
        helper: helper.to_owned(),
        message: message.into(),
    }
}

pub(crate) fn limit(resource: &'static str, limit: usize) -> Error {
    Error::ResourceLimit { resource, limit }
}

/// Evaluates a registered helper with default limits and no clock or environment.
///
/// # Errors
///
/// Returns the same errors as [`call_with`].
pub fn call(name: &str, arguments: &[Value]) -> Result<Value, Error> {
    call_with(name, arguments, &Context::new())
}

/// Evaluates a documented safe helper with access to the call site.
///
/// # Errors
///
/// Returns an error for unsupported helpers, rejected arguments, unavailable
/// capabilities, or exceeded limits.
pub fn call_with(name: &str, arguments: &[Value], context: &Context<'_>) -> Result<Value, Error> {
    if !is_helper(name) {
        return Err(Error::UnknownHelper(name.to_owned()));
    }
    let limits = context.limits();
    let structural_work = matches!(
        name,
        "deepCopy"
            | "mustDeepCopy"
            | "deepEqual"
            | "merge"
            | "mergeOverwrite"
            | "mustMerge"
            | "mustMergeOverwrite"
            | "sortAlpha"
    );
    check_value_budget(arguments, limits, 0, structural_work)?;
    // The order is the order in which the reference registers them, so a name
    // that two modules claim would resolve the same way there. No name is
    // currently claimed twice.
    for module in [
        defaults::DISPATCH,
        strings::DISPATCH,
        lists::DISPATCH,
        dicts::DISPATCH,
        types::DISPATCH,
        math::DISPATCH,
        encoding::DISPATCH,
        regex::DISPATCH,
        paths::DISPATCH,
        urls::DISPATCH,
        env::DISPATCH,
        dates::DISPATCH,
        semver::DISPATCH,
        quotes::DISPATCH,
        musthelpers::DISPATCH,
    ] {
        if let Some(result) = module(name, arguments, context) {
            let value = result?;
            check_value_budget(std::slice::from_ref(&value), limits, 0, false)?;
            return Ok(value);
        }
    }
    Err(Error::UnknownHelper(name.to_owned()))
}

/// Bounds traversal before helpers recursively clone or compare values.
fn check_value_budget(
    arguments: &[Value],
    limits: &Limits,
    extra_items: usize,
    structural_work: bool,
) -> Result<(), Error> {
    let mut budget = ValueBudget {
        items: limits.max_items,
        bytes: limits.max_bytes,
        depth: limits.max_depth.min(MAX_VALUE_DEPTH),
        remaining_items: limits
            .max_items
            .checked_sub(extra_items)
            .ok_or_else(|| limit("value nodes", limits.max_items))?,
        remaining_bytes: limits.max_bytes,
        work_limit: limits.max_work,
        remaining_work: structural_work.then_some(limits.max_work),
    };
    for value in arguments {
        budget.visit(value, 0)?;
    }
    Ok(())
}

struct ValueBudget {
    items: usize,
    bytes: usize,
    depth: usize,
    remaining_items: usize,
    remaining_bytes: usize,
    work_limit: usize,
    remaining_work: Option<usize>,
}

impl ValueBudget {
    fn charge_work(&mut self, amount: usize) -> Result<(), Error> {
        if let Some(remaining) = &mut self.remaining_work {
            *remaining = remaining
                .checked_sub(amount)
                .ok_or_else(|| limit("value work", self.work_limit))?;
        }
        Ok(())
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), Error> {
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(bytes)
            .ok_or_else(|| limit("value bytes", self.bytes))?;
        self.charge_work(bytes)
    }

    fn visit(&mut self, value: &Value, depth: usize) -> Result<(), Error> {
        if depth > self.depth {
            return Err(limit("value depth", self.depth));
        }
        self.remaining_items = self
            .remaining_items
            .checked_sub(1)
            .ok_or_else(|| limit("value nodes", self.items))?;
        self.charge_work(1)?;
        match value {
            Value::String(text) => self.charge_bytes(text.len())?,
            Value::List(items) => {
                for item in items {
                    self.visit(item, depth + 1)?;
                }
            }
            Value::Map(items) | Value::Object { members: items, .. } => {
                if let Value::Object { display, .. } = value {
                    self.charge_bytes(display.len())?;
                }
                for (key, item) in items {
                    self.charge_bytes(key.len())?;
                    self.visit(item, depth + 1)?;
                }
            }
            Value::Method { helper, receiver } => {
                self.charge_bytes(helper.len())?;
                self.visit(receiver, depth + 1)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Returns whether a helper receives its arguments already rendered as strings.
///
/// A helper that concatenates, wraps, or measures a string needs the rendered
/// form so that a number or a boolean can be printed. A helper that inspects a
/// collection, or that returns a collection, needs the typed value or it would
/// see `"[a b]"` where it needs two elements. The engine asks here rather than
/// keeping its own list, so a new helper is described in one place.
#[must_use]
pub fn takes_rendered_strings(name: &str) -> bool {
    // Every module is asked, rather than the three that happen to want rendered
    // strings today. A module that answers `false` costs one string comparison
    // on a path that is not hot, and a module added later is then described
    // correctly without anyone having to remember to wire it in here — which is
    // how a helper ends up receiving typed values it cannot use.
    strings::takes_rendered_strings(name)
        || lists::takes_rendered_strings(name)
        || defaults::takes_rendered_strings(name)
        || types::takes_rendered_strings(name)
        || dicts::takes_rendered_strings(name)
        || encoding::takes_rendered_strings(name)
        || math::takes_rendered_strings(name)
        || regex::takes_rendered_strings(name)
        || paths::takes_rendered_strings(name)
        || urls::takes_rendered_strings(name)
        || env::takes_rendered_strings(name)
        || dates::takes_rendered_strings(name)
        || semver::takes_rendered_strings(name)
        || quotes::takes_rendered_strings(name)
        || musthelpers::takes_rendered_strings(name)
}

/// Every name this crate implements, sorted.
///
/// A conformance test compares this against the reference's registered set, so a
/// helper that is added without a parity fixture is visible rather than silent.
///
/// The list includes `semver.Compare`, which is not a template helper name: a
/// `Value::Method` carries it so an engine can dispatch
/// `{{ (semver "1.3.3").Compare }}`. A caller that registers every name here can
/// render that form; one that registers only names written in templates cannot,
/// because the method has nothing to answer it.
#[must_use]
pub fn helper_names() -> Vec<&'static str> {
    registered_names().to_vec()
}

/// Reports whether a name is registered, without allocating or sorting.
#[must_use]
pub fn is_helper(name: &str) -> bool {
    registered_names().binary_search(&name).is_ok()
}

fn registered_names() -> &'static [&'static str] {
    &HELPER_NAMES.0[..HELPER_NAMES.1]
}

const HELPER_COUNT: usize = {
    let mut index = 0;
    let mut count = 0;
    while index < FunctionGroup::ALL.len() {
        count += group_names(FunctionGroup::ALL[index]).len();
        index += 1;
    }
    count
};

// Group slices are the source of truth. Flatten and sort at compile time so
// a call never allocates or initializes a lookup table.
static HELPER_NAMES: ([&str; HELPER_COUNT], usize) = {
    let mut names = [""; HELPER_COUNT];
    let mut count = 0;
    let mut group = 0;
    while group < FunctionGroup::ALL.len() {
        let entries = group_names(FunctionGroup::ALL[group]);
        let mut entry = 0;
        while entry < entries.len() {
            let name = entries[entry];
            entry += 1;
            let mut index = count;
            while index > 0 && lexically_before(name.as_bytes(), names[index - 1].as_bytes()) {
                index -= 1;
            }
            if index > 0 && !lexically_before(names[index - 1].as_bytes(), name.as_bytes()) {
                continue;
            }
            let mut shift = count;
            while shift > index {
                names[shift] = names[shift - 1];
                shift -= 1;
            }
            names[index] = name;
            count += 1;
        }
        group += 1;
    }
    (names, count)
};

const fn lexically_before(left: &[u8], right: &[u8]) -> bool {
    let mut index = 0;
    while index < left.len() && index < right.len() {
        if left[index] != right[index] {
            return left[index] < right[index];
        }
        index += 1;
    }
    left.len() < right.len()
}

#[cfg(test)]
mod public_contract_tests {
    use super::{Context, Error, Limits, Value, call, call_with, is_helper};

    #[test]
    fn exact_integers_and_checked_arithmetic() {
        let n = Value::Int(9_007_199_254_740_993);
        assert_eq!(n.render(), "9007199254740993");
        assert_eq!(n.as_i64(), Some(9_007_199_254_740_993));
        assert_eq!(Value::Uint(u64::MAX).render(), u64::MAX.to_string());
        assert_eq!(
            call("add", &[n, Value::Int(1)]).unwrap(),
            Value::Int(9_007_199_254_740_994)
        );
        assert!(call("add", &[Value::Int(i64::MAX), Value::Int(1)]).is_err());
    }

    #[test]
    fn context_limits_repeat_and_redacts_environment() {
        let limits = Limits {
            max_bytes: 3,
            ..Limits::default()
        };
        let environment = [("SECRET".to_owned(), "private-value".to_owned())].into();
        let context = Context::with_environment(&environment)
            .with_limits(limits)
            .with_utc_timestamp(1, 2);
        assert_eq!(context.unix_timestamp(), Some((1, 2)));
        assert!(!format!("{context:?}").contains("private-value"));
        assert!(matches!(
            call_with(
                "repeat",
                &[Value::Int(4), Value::String("a".into())],
                &context
            ),
            Err(Error::ResourceLimit { .. })
        ));
        assert_eq!(
            call_with(
                "repeat",
                &[Value::Int(i64::MAX), Value::String(String::new())],
                &context
            )
            .unwrap(),
            Value::String(String::new())
        );
        assert!(is_helper("len"));
        assert!(is_helper("required"));
    }
}
