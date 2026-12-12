//! Lockstep integration between `neotales-gotmpl` and `neotales-sprig`.
//!
//! The bridge keeps both core crates independent while providing checked value
//! conversion and convenient helper registration.
#![doc = include_str!("../README.md")]

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, OnceLock},
};

use neotales_gotmpl::{Error as EngineError, FuncMap, Value};
use neotales_sprig::{Context as SprigContext, Limits, Value as SprigValue};

/// Maximum nesting accepted during bridge conversion.
pub const MAX_CONVERSION_DEPTH: usize = 128;

/// Failure converting a value across the independent engine/helper value models.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ConversionError {
    /// The input exceeded [`MAX_CONVERSION_DEPTH`].
    DepthLimit,
    /// A value variant is not understood by this version of the bridge.
    UnsupportedVariant,
    /// Converting this value would exceed the byte or node budget.
    SizeLimit,
}

impl fmt::Display for ConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DepthLimit => f.write_str("value exceeds bridge conversion depth limit"),
            Self::UnsupportedVariant => f.write_str("unsupported value variant"),
            Self::SizeLimit => f.write_str("value exceeds bridge conversion size limit"),
        }
    }
}

impl std::error::Error for ConversionError {}

struct Budget {
    nodes: usize,
    bytes: usize,
    depth: usize,
}

impl Budget {
    fn new(limits: &Limits) -> Self {
        let defaults = Limits::new();
        Self {
            nodes: limits.max_items.min(defaults.max_items),
            bytes: limits.max_bytes.min(defaults.max_bytes),
            depth: limits.max_depth.min(MAX_CONVERSION_DEPTH),
        }
    }

    fn node(&mut self, depth: usize) -> Result<(), ConversionError> {
        if depth > self.depth {
            return Err(ConversionError::DepthLimit);
        }
        self.children(1)?;
        self.nodes -= 1;
        Ok(())
    }

    fn children(&self, count: usize) -> Result<(), ConversionError> {
        if count > self.nodes {
            return Err(ConversionError::SizeLimit);
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), ConversionError> {
        self.bytes = self
            .bytes
            .checked_sub(text.len())
            .ok_or(ConversionError::SizeLimit)?;
        Ok(())
    }

    fn map<T>(&mut self, entries: &BTreeMap<String, T>) -> Result<(), ConversionError> {
        self.children(entries.len())?;
        for key in entries.keys() {
            self.text(key)?;
        }
        Ok(())
    }
}

/// Caller-owned Sprig context, safe to capture in registered `Send + Sync` functions.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct Context {
    environment: Option<BTreeMap<String, String>>,
    utc_timestamp: Option<(i64, u32)>,
    limits: Limits,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field(
                "environment",
                &self.environment.as_ref().map(|_| "[redacted]"),
            )
            .field("utc_timestamp", &self.utc_timestamp)
            .field("limits", &self.limits)
            .finish()
    }
}

impl Context {
    /// Creates an empty context with Sprig's finite default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Supplies an owned environment for `env` and `expandenv`.
    #[must_use]
    pub fn with_env(mut self, environment: BTreeMap<String, String>) -> Self {
        self.environment = Some(environment);
        self
    }

    /// Supplies a UTC instant as Unix seconds and nanoseconds.
    #[must_use]
    pub fn with_utc_timestamp(mut self, seconds: i64, nanos: u32) -> Self {
        self.utc_timestamp = Some((seconds, nanos));
        self
    }

    /// Replaces the per-call helper limits.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Returns the configured per-call helper limits.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    fn sprig_context(&self) -> SprigContext<'_> {
        let borrowed = self.environment.as_ref();
        let context = borrowed
            .map_or_else(SprigContext::default, SprigContext::with_environment)
            .with_limits(self.limits);
        match self.utc_timestamp {
            Some((seconds, nanos)) => context.with_utc_timestamp(seconds, nanos),
            None => context,
        }
    }
}

/// Converts an engine value to the Sprig model under the default conversion
/// limits of 16 MiB of text, one million nodes, and 128 levels.
///
/// # Errors
/// Returns an error for excessive size, depth, or an unsupported variant.
///
/// # Panics
/// Panics if an internal conversion-frame invariant is violated.
pub fn to_sprig(value: &Value) -> Result<SprigValue, ConversionError> {
    convert_to_sprig(value, &mut Budget::new(&Limits::new()))
}

fn scalar_to_sprig(
    value: &Value,
    budget: &mut Budget,
) -> Result<Option<SprigValue>, ConversionError> {
    Ok(Some(match value {
        Value::String(text) => {
            budget.text(text)?;
            SprigValue::String(text.clone())
        }
        Value::Bool(value) => SprigValue::Bool(*value),
        Value::Int(value) => SprigValue::Int(*value),
        Value::Uint(value) => SprigValue::Uint(*value),
        Value::Float(value) => SprigValue::Float(*value),
        Value::Null => SprigValue::Null,
        Value::List(_) | Value::Map(_) | Value::Object { .. } | Value::Method { .. } => {
            return Ok(None);
        }
        _ => return Err(ConversionError::UnsupportedVariant),
    }))
}

fn convert_to_sprig(value: &Value, budget: &mut Budget) -> Result<SprigValue, ConversionError> {
    // Helper arguments are usually scalars. Don't allocate traversal scratch
    // for them.
    if !matches!(
        value,
        Value::List(_) | Value::Map(_) | Value::Object { .. } | Value::Method { .. }
    ) {
        budget.node(0)?;
        return scalar_to_sprig(value, budget)?.ok_or(ConversionError::UnsupportedVariant);
    }
    let mut work = vec![ToFrame::Visit(value, 0)];
    let mut results = Vec::new();
    while let Some(frame) = work.pop() {
        match frame {
            ToFrame::Visit(value, depth) => {
                budget.node(depth)?;
                if let Some(value) = scalar_to_sprig(value, budget)? {
                    results.push(value);
                    continue;
                }
                match value {
                    Value::List(values) => {
                        budget.children(values.len().saturating_add(work.len()))?;
                        work.push(ToFrame::List(values.len()));
                        work.extend(values.iter().rev().map(|v| ToFrame::Visit(v, depth + 1)));
                    }
                    Value::Map(values) => {
                        budget.children(values.len().saturating_add(work.len()))?;
                        budget.map(values)?;
                        work.push(ToFrame::Map(values.keys().cloned().collect(), None));
                        work.extend(values.values().rev().map(|v| ToFrame::Visit(v, depth + 1)));
                    }
                    Value::Object { display, members } => {
                        budget.children(members.len().saturating_add(work.len()))?;
                        budget.text(display)?;
                        budget.map(members)?;
                        work.push(ToFrame::Map(
                            members.keys().cloned().collect(),
                            Some(display.clone()),
                        ));
                        work.extend(members.values().rev().map(|v| ToFrame::Visit(v, depth + 1)));
                    }
                    Value::Method { helper, receiver } => {
                        budget.text(helper)?;
                        budget.children(1 + work.len())?;
                        work.push(ToFrame::Method(helper.clone()));
                        work.push(ToFrame::Visit(receiver, depth + 1));
                    }
                    _ => return Err(ConversionError::UnsupportedVariant),
                }
            }
            ToFrame::List(len) => {
                let values = results.split_off(results.len() - len);
                results.push(SprigValue::List(values));
            }
            ToFrame::Map(keys, display) => {
                let values = results.split_off(results.len() - keys.len());
                let members = keys.into_iter().zip(values).collect();
                results.push(match display {
                    Some(display) => SprigValue::Object { display, members },
                    None => SprigValue::Map(members),
                });
            }
            ToFrame::Method(helper) => {
                let receiver = results.pop().expect("method receiver frame");
                results.push(SprigValue::Method {
                    helper,
                    receiver: Box::new(receiver),
                });
            }
        }
    }
    Ok(results.pop().expect("root conversion frame"))
}

enum ToFrame<'a> {
    Visit(&'a Value, usize),
    List(usize),
    Map(Vec<String>, Option<String>),
    Method(String),
}

/// Converts a Sprig value to the engine model under the same limits as [`to_sprig`].
///
/// # Errors
/// Returns an error for excessive size, depth, or an unsupported variant.
///
/// # Panics
/// Panics if an internal conversion-frame invariant is violated.
pub fn from_sprig(value: SprigValue) -> Result<Value, ConversionError> {
    let mut budget = Budget::new(&Limits::new());
    budget.node(0)?;
    let value = match value {
        SprigValue::String(text) => {
            budget.text(&text)?;
            return Ok(Value::String(text));
        }
        SprigValue::Bool(value) => return Ok(Value::Bool(value)),
        SprigValue::Int(value) => return Ok(Value::Int(value)),
        SprigValue::Uint(value) => return Ok(Value::Uint(value)),
        SprigValue::Float(value) => return Ok(Value::Float(value)),
        SprigValue::Null => return Ok(Value::Null),
        other => other,
    };
    let mut budget = Budget::new(&Limits::new());
    let mut work = vec![FromFrame::Visit(value, 0)];
    let mut results = Vec::new();
    while let Some(frame) = work.pop() {
        match frame {
            FromFrame::Visit(value, depth) => {
                if let Err(error) = check_sprig_head(&value, depth, work.len(), &mut budget) {
                    // Owned inputs may be arbitrarily deep. Unwind the remaining
                    // unconverted nodes explicitly rather than recursively dropping
                    // the rejected subtree on the caller's stack.
                    let mut pending = vec![value];
                    pending.extend(work.into_iter().filter_map(|frame| match frame {
                        FromFrame::Visit(value, _) => Some(value),
                        _ => None,
                    }));
                    discard_sprig_values(pending);
                    return Err(error);
                }
                match value {
                    SprigValue::String(v) => results.push(Value::String(v)),
                    SprigValue::Bool(v) => results.push(Value::Bool(v)),
                    SprigValue::Int(v) => results.push(Value::Int(v)),
                    SprigValue::Uint(v) => results.push(Value::Uint(v)),
                    SprigValue::Float(v) => results.push(Value::Float(v)),
                    SprigValue::Null => results.push(Value::Null),
                    SprigValue::List(values) => {
                        work.push(FromFrame::List(values.len()));
                        work.extend(
                            values
                                .into_iter()
                                .rev()
                                .map(|v| FromFrame::Visit(v, depth + 1)),
                        );
                    }
                    SprigValue::Map(values) => {
                        let (keys, values): (Vec<_>, Vec<_>) = values.into_iter().unzip();
                        work.push(FromFrame::Map(keys, None));
                        work.extend(
                            values
                                .into_iter()
                                .rev()
                                .map(|v| FromFrame::Visit(v, depth + 1)),
                        );
                    }
                    SprigValue::Object { display, members } => {
                        let (keys, values): (Vec<_>, Vec<_>) = members.into_iter().unzip();
                        work.push(FromFrame::Map(keys, Some(display)));
                        work.extend(
                            values
                                .into_iter()
                                .rev()
                                .map(|v| FromFrame::Visit(v, depth + 1)),
                        );
                    }
                    SprigValue::Method { helper, receiver } => {
                        work.push(FromFrame::Method(helper));
                        work.push(FromFrame::Visit(*receiver, depth + 1));
                    }
                    _ => return Err(ConversionError::UnsupportedVariant),
                }
            }
            FromFrame::List(len) => {
                let values = results.split_off(results.len() - len);
                results.push(Value::List(values));
            }
            FromFrame::Map(keys, display) => {
                let values = results.split_off(results.len() - keys.len());
                let members = keys.into_iter().zip(values).collect();
                results.push(match display {
                    Some(display) => Value::Object { display, members },
                    None => Value::Map(members),
                });
            }
            FromFrame::Method(helper) => {
                let receiver = results.pop().expect("method receiver frame");
                results.push(Value::Method {
                    helper,
                    receiver: Box::new(receiver),
                });
            }
        }
    }
    Ok(results.pop().expect("root conversion frame"))
}

fn check_sprig_head(
    value: &SprigValue,
    depth: usize,
    pending: usize,
    budget: &mut Budget,
) -> Result<(), ConversionError> {
    budget.node(depth)?;
    match value {
        SprigValue::String(value) => budget.text(value),
        SprigValue::List(values) => budget.children(values.len().saturating_add(pending)),
        SprigValue::Map(entries) => {
            budget.children(entries.len().saturating_add(pending))?;
            budget.map(entries)
        }
        SprigValue::Object { display, members } => {
            budget.children(members.len().saturating_add(pending))?;
            budget.text(display)?;
            budget.map(members)
        }
        SprigValue::Method { helper, .. } => {
            budget.text(helper)?;
            budget.children(1 + pending)
        }
        SprigValue::Bool(_)
        | SprigValue::Int(_)
        | SprigValue::Uint(_)
        | SprigValue::Float(_)
        | SprigValue::Null => Ok(()),
        _ => Err(ConversionError::UnsupportedVariant),
    }
}

enum FromFrame {
    Visit(SprigValue, usize),
    List(usize),
    Map(Vec<String>, Option<String>),
    Method(String),
}

fn discard_sprig_values(pending: Vec<SprigValue>) {
    enum Pending {
        List(std::vec::IntoIter<SprigValue>),
        Map(std::collections::btree_map::IntoValues<String, SprigValue>),
    }
    let mut frames = vec![Pending::List(pending.into_iter())];
    while let Some(frame) = frames.last_mut() {
        let item = match frame {
            Pending::List(iter) => iter.next(),
            Pending::Map(iter) => iter.next(),
        };
        let Some(mut item) = item else {
            frames.pop();
            continue;
        };
        loop {
            match item {
                SprigValue::List(values) => frames.push(Pending::List(values.into_iter())),
                SprigValue::Map(values)
                | SprigValue::Object {
                    members: values, ..
                } => {
                    frames.push(Pending::Map(values.into_values()));
                }
                SprigValue::Method { receiver, .. } => {
                    item = *receiver;
                    continue;
                }
                _ => {}
            }
            break;
        }
    }
}

/// Calls one registered Sprig helper.
///
/// # Errors
/// Returns an engine error if the helper is unknown or the call fails.
pub fn call(name: &str, arguments: &[Value]) -> Result<Value, EngineError> {
    call_with(name, arguments, &Context::default())
}

/// Calls a Sprig helper with the supplied owned bridge context.
///
/// # Errors
/// Returns an engine error if the helper is unknown or the call fails.
pub fn call_with(name: &str, arguments: &[Value], context: &Context) -> Result<Value, EngineError> {
    invoke(name, arguments, &context.sprig_context())
}

fn invoke(
    name: &str,
    arguments: &[Value],
    context: &SprigContext<'_>,
) -> Result<Value, EngineError> {
    if !neotales_sprig::is_helper(name) {
        return Err(EngineError::UnknownFunction(name.to_owned()));
    }
    let rendered = neotales_sprig::takes_rendered_strings(name);
    let mut budget = Budget::new(context.limits());
    let conversion_error = |e: ConversionError| EngineError::function(name, e.to_string());
    budget.children(arguments.len()).map_err(conversion_error)?;
    let mut converted = Vec::with_capacity(arguments.len());
    for arg in arguments {
        converted.push(if rendered {
            budget.node(0).map_err(conversion_error)?;
            if let Value::String(text) = arg {
                budget.text(text).map_err(conversion_error)?;
                SprigValue::String(text.clone())
            } else {
                let text = arg.try_render()?;
                budget.text(&text).map_err(conversion_error)?;
                SprigValue::String(text)
            }
        } else {
            convert_to_sprig(arg, &mut budget).map_err(conversion_error)?
        });
    }
    neotales_sprig::call_with(name, &converted, context)
        .and_then(|value| {
            from_sprig(value).map_err(|e| neotales_sprig::Error::InvalidArgument {
                helper: name.to_owned(),
                message: e.to_string(),
            })
        })
        .map_err(|e| EngineError::function(name, e.to_string()))
}

/// Registers all Sprig helper names; existing function names are replaced.
pub fn register_all(functions: &mut FuncMap) {
    register_names(functions, all_names(), Context::default());
}

/// Registers every helper in one named Sprig group.
///
/// # Errors
/// Returns an error if the group label is empty.
pub fn register_group(
    functions: &mut FuncMap,
    label: &str,
    group: neotales_sprig::FunctionGroup,
) -> Result<(), EngineError> {
    functions.register_group(
        label,
        neotales_sprig::group_names(group),
        closure(Context::default()),
    )
}

/// Registers all helpers whose answers are hermetic.
pub fn register_hermetic(functions: &mut FuncMap) {
    register_names(functions, hermetic_names(), Context::default());
}

/// Registers all helpers with an owned context captured by their dispatch closure.
pub fn register_all_with_context(functions: &mut FuncMap, context: Context) {
    register_names(functions, all_names(), context);
}

/// Registers a named helper group with an owned context.
///
/// # Errors
/// Returns an error if the group label is empty.
pub fn register_group_with_context(
    functions: &mut FuncMap,
    label: &str,
    group: neotales_sprig::FunctionGroup,
    context: Context,
) -> Result<(), EngineError> {
    functions.register_group(label, neotales_sprig::group_names(group), closure(context))
}

/// Registers hermetic helpers with an owned context.
pub fn register_hermetic_with_context(functions: &mut FuncMap, context: Context) {
    register_names(functions, hermetic_names(), context);
}

fn all_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(neotales_sprig::helper_names)
}

fn hermetic_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(neotales_sprig::hermetic_names)
}

fn register_names(functions: &mut FuncMap, names: &[&str], context: Context) {
    functions.register_names(names, closure(context));
}

fn closure(
    context: Context,
) -> impl Fn(&str, &[Value]) -> Result<Value, EngineError> + Send + Sync + 'static {
    let context = Arc::new(context);
    move |name, args| call_with(name, args, &context)
}
