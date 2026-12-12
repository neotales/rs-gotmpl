//! Values exchanged by the renderer and host functions.

use std::{collections::BTreeMap, fmt::Write as _};

/// A value produced by an expression or supplied by the caller.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Text.
    String(String),
    /// A boolean.
    Bool(bool),
    /// An exact signed integer.
    Int(i64),
    /// An exact unsigned integer.
    Uint(u64),
    /// A floating-point value.
    Float(f64),
    /// An explicit null, displayed as `<no value>`.
    Null,
    /// An ordered sequence.
    List(Vec<Value>),
    /// A keyed collection with deterministic key order.
    Map(BTreeMap<String, Value>),
    /// A value with a display string and named members.
    Object {
        /// The rendered value.
        display: String,
        /// Members available through field lookup.
        members: BTreeMap<String, Value>,
    },
    /// A callable member that dispatches through the caller's function map.
    Method {
        /// The registered name of the method implementation.
        helper: String,
        /// The first argument passed to the implementation.
        receiver: Box<Value>,
    },
}

impl Value {
    /// Reports Go template emptiness. Objects and methods are always present.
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

    /// Reports Go template truthiness. In particular, `"false"` and NaN are true.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        !self.is_empty()
    }

    /// Borrows a string without coercing other types.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Returns an integer value if representable as `i64`, without truncation.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Uint(value) => i64::try_from(*value).ok(),
            Self::Float(value)
                if value.fract() == 0.0
                    && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0)
                        .contains(value) =>
            {
                Some(*value as i64)
            }
            _ => None,
        }
    }

    /// Returns an integer value if representable as `u64`, without truncation.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(value) => u64::try_from(*value).ok(),
            Self::Uint(value) => Some(*value),
            Self::Float(value)
                if value.fract() == 0.0 && (0.0..18_446_744_073_709_551_616.0).contains(value) =>
            {
                Some(*value as u64)
            }
            _ => None,
        }
    }

    /// Coerces to a float, potentially losing integer precision; defaults to zero.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn as_f64(&self) -> f64 {
        match self {
            Self::Int(value) => *value as f64,
            Self::Uint(value) => *value as f64,
            Self::Float(value) => *value,
            Self::Bool(value) => f64::from(u8::from(*value)),
            Self::String(value) => value.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Coerces to bool: only the string `"true"` coerces to true.
    /// Use [`Self::is_truthy`] for template conditions.
    #[must_use]
    pub fn as_bool(&self) -> bool {
        match self {
            Self::String(value) => value == "true",
            _ => self.is_truthy(),
        }
    }

    /// Returns a copy of the elements, or a one-element list for a scalar.
    ///
    /// Null and methods return an empty list.
    #[must_use]
    pub fn as_list(&self) -> Vec<Value> {
        match self {
            Self::List(values) => values.clone(),
            Self::Null | Self::Method { .. } => Vec::new(),
            other => vec![other.clone()],
        }
    }

    /// Renders this value, returning [`crate::Error::ResourceLimitExceeded`]
    /// if its display would exceed the hard depth ceiling or 4 MiB.
    ///
    /// # Errors
    ///
    /// Returns a resource limit error when a bound is exceeded.
    pub fn try_render(&self) -> Result<String, crate::Error> {
        self.try_render_with_max_bytes(4_194_304)
    }

    /// Renders this value under the given UTF-8 byte limit and the hard
    /// ceilings of 4 MiB and 100 levels. Checks each write before appending.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::ResourceLimitExceeded`] when a bound is exceeded.
    pub fn try_render_with_max_bytes(&self, max_bytes: usize) -> Result<String, crate::Error> {
        use crate::Error;
        let max_bytes = max_bytes.min(4_194_304);
        let mut output = String::new();
        render(ValueRef::Value(self), |event| {
            match event {
                Event::Node(depth) if depth > crate::HARD_DEPTH => {
                    return Err(Error::ResourceLimitExceeded);
                }
                Event::Text(text) => {
                    if text.len() > max_bytes.saturating_sub(output.len()) {
                        return Err(Error::ResourceLimitExceeded);
                    }
                    output.push_str(text);
                }
                Event::Node(_) => {}
            }
            Ok(())
        })?;
        Ok(output)
    }

    /// Renders this value, returning `<value limit exceeded>` if it cannot fit
    /// within the bounds of [`Self::try_render`].
    #[must_use]
    pub fn render(&self) -> String {
        self.try_render()
            .unwrap_or_else(|_| "<value limit exceeded>".into())
    }
}

// An unwrapped input map and a borrowed map Value use the same traversal.
#[derive(Clone, Copy)]
pub(crate) enum ValueRef<'a> {
    Value(&'a Value),
    Map(&'a BTreeMap<String, Value>),
    String(&'a str),
}

pub(crate) enum Event<'a> {
    Node(usize),
    Text(&'a str),
}

enum Frame<'a> {
    List(std::slice::Iter<'a, Value>),
    Map(std::collections::btree_map::Iter<'a, String, Value>),
}

pub(crate) fn render<E>(
    mut current: ValueRef<'_>,
    mut sink: impl FnMut(Event<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let mut stack = Vec::new();
    loop {
        sink(Event::Node(stack.len()))?;
        let frame = match current {
            ValueRef::Map(values) | ValueRef::Value(Value::Map(values)) => {
                sink(Event::Text("map["))?;
                Some(Frame::Map(values.iter()))
            }
            ValueRef::Value(Value::List(values)) => {
                sink(Event::Text("["))?;
                Some(Frame::List(values.iter()))
            }
            ValueRef::String(text) => {
                sink(Event::Text(text))?;
                None
            }
            ValueRef::Value(
                Value::String(text)
                | Value::Object { display: text, .. }
                | Value::Method { helper: text, .. },
            ) => {
                sink(Event::Text(text))?;
                None
            }
            ValueRef::Value(Value::Bool(value)) => {
                sink(Event::Text(if *value { "true" } else { "false" }))?;
                None
            }
            ValueRef::Value(Value::Null) => {
                sink(Event::Text("<no value>"))?;
                None
            }
            ValueRef::Value(Value::Int(v)) => {
                sink(Event::Text(&v.to_string()))?;
                None
            }
            ValueRef::Value(Value::Uint(v)) => {
                sink(Event::Text(&v.to_string()))?;
                None
            }
            ValueRef::Value(Value::Float(v)) => {
                sink(Event::Text(&format_float(*v)))?;
                None
            }
        };
        let mut first = frame.is_some();
        if let Some(frame) = frame {
            stack.push(frame);
        }
        loop {
            let Some(frame) = stack.last_mut() else {
                return Ok(());
            };
            let next = match frame {
                Frame::List(iter) => iter.next().map(|value| (None, value)),
                Frame::Map(iter) => iter.next().map(|(key, value)| (Some(key), value)),
            };
            if let Some((key, value)) = next {
                if !first {
                    sink(Event::Text(" "))?;
                }
                if let Some(key) = key {
                    sink(Event::Text(key))?;
                    sink(Event::Text(":"))?;
                }
                current = ValueRef::Value(value);
                break;
            }
            stack.pop();
            sink(Event::Text("]"))?;
            first = false;
        }
    }
}

fn format_float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value.is_sign_positive() {
            "+Inf"
        } else {
            "-Inf"
        }
        .into();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("finite float exponent");
    let exponent: i32 = exponent.parse().expect("decimal exponent");
    if !(-4..6).contains(&exponent) {
        let mut output = mantissa.to_owned();
        let sign = if exponent < 0 { '-' } else { '+' };
        let _ = write!(output, "e{sign}{:02}", exponent.unsigned_abs());
        return output;
    }
    let mut output = value.to_string();
    if !output.contains('.') {
        output.push_str(".0");
    }
    output
}
