//! Argument coercion shared by the helper modules.
//!
//! Go's Sprig helpers are loose about types: `toInt64` accepts a numeric string,
//! `upper` calls `fmt.Sprint` on whatever it is given, and a list helper accepts
//! a scalar as a one-element list. Reproducing that looseness in one place is
//! what keeps each helper's own code about its actual behavior.

use std::borrow::Cow;

use crate::{Error, Limits, Value};

/// A single checked text sink for helpers that expand or aggregate text.
pub(crate) struct TextBuffer {
    text: String,
    limit: usize,
}

impl TextBuffer {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit,
        }
    }

    pub(crate) fn finish(self) -> String {
        self.text
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub(crate) fn error(&self) -> Error {
        crate::limit("output bytes", self.limit)
    }
}

impl std::fmt::Write for TextBuffer {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        if value.len() > self.limit.saturating_sub(self.text.len()) {
            return Err(std::fmt::Error);
        }
        self.text.push_str(value);
        Ok(())
    }
}

pub(crate) fn bounded_text(value: &Value, limit: usize) -> Result<Cow<'_, str>, Error> {
    if let Some(text) = value.as_str() {
        if text.len() > limit {
            return Err(crate::limit("text bytes", limit));
        }
        return Ok(Cow::Borrowed(text));
    }
    let mut out = TextBuffer::new(limit);
    value.write_rendered(&mut out).map_err(|_| out.error())?;
    Ok(Cow::Owned(out.finish()))
}

/// Accounts for all rendered keys in one collection operation. Even an empty
/// key costs a work unit. Nonempty keys also charge each rendered byte,
/// including collection syntax and scalar formatting.
pub(crate) struct KeyBudget<'a> {
    limits: &'a Limits,
    bytes: usize,
    work: usize,
}

impl<'a> KeyBudget<'a> {
    pub(crate) fn new(limits: &'a Limits) -> Self {
        Self {
            limits,
            bytes: limits.max_bytes,
            work: limits.max_work,
        }
    }

    pub(crate) fn check_count(&self, count: usize) -> Result<(), Error> {
        if count > self.work {
            return Err(crate::limit("key work", self.limits.max_work));
        }
        Ok(())
    }

    pub(crate) fn render<'v>(&mut self, value: &'v Value) -> Result<Cow<'v, str>, Error> {
        self.check_count(1)?;
        self.work -= 1;
        let text = bounded_text(value, self.bytes.min(self.work)).map_err(|_| {
            if self.work < self.bytes {
                crate::limit("key work", self.limits.max_work)
            } else {
                crate::limit("key bytes", self.limits.max_bytes)
            }
        })?;
        self.bytes -= text.len();
        self.work -= text.len();
        Ok(text)
    }
}

/// Renders an argument the way Go's `fmt.Sprint` would for a string helper.
///
/// A list and a map are refused rather than rendered, because `upper (list 1 2)`
/// has no Go equivalent that does something sensible, and printing the
/// structural form would look like a result.
pub(crate) fn text(helper: &str, value: &Value) -> Result<String, Error> {
    match value {
        Value::List(_) | Value::Map(_) => Err(crate::invalid(
            helper,
            "expects a string, number, or boolean argument",
        )),
        other => Ok(other.render()),
    }
}

/// Renders an argument as a string without refusing collections.
pub(crate) fn any_text(value: &Value) -> String {
    value.render()
}

/// Coerces an argument to a signed integer, following Go's rules.
pub(crate) fn integer(helper: &str, value: &Value) -> Result<i64, Error> {
    match value {
        Value::Int(number) => Ok(*number),
        Value::Uint(number) => {
            i64::try_from(*number).map_err(|_| crate::invalid(helper, "integer out of range"))
        }
        // Go's `toInt64` truncates toward zero rather than refusing a value that
        // is not a whole number, so `{{ int 102.9 }}` is `102`. Refusing here
        // would reject a call the reference accepts.
        Value::Float(number) => crate::truncated_i64(*number).ok_or_else(|| {
            crate::invalid(
                helper,
                "expects a finite number in the signed integer range",
            )
        }),
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::String(text) => {
            let trimmed = text.trim();
            trimmed
                .parse::<i64>()
                .map_err(|_| crate::invalid(helper, "expects an integer"))
        }
        _ => Err(crate::invalid(helper, "expects an integer")),
    }
}

/// Coerces a finite arithmetic operand, following Go's numeric coercions.
pub(crate) fn float(helper: &str, value: &Value) -> Result<f64, Error> {
    let number = match value {
        #[allow(clippy::cast_precision_loss)]
        Value::Int(number) => *number as f64,
        #[allow(clippy::cast_precision_loss)]
        Value::Uint(number) => *number as f64,
        Value::Float(number) => *number,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::String(text) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| crate::invalid(helper, "expects a number"))?,
        _ => return Err(crate::invalid(helper, "expects a number")),
    };
    if !number.is_finite() {
        return Err(crate::invalid(helper, "expects a finite number"));
    }
    Ok(number)
}

/// Coerces an argument to a list, accepting a scalar as one element.
pub(crate) fn list(value: &Value) -> Vec<Value> {
    value.as_list()
}

/// Coerces an argument to a map, refusing anything else.
pub(crate) fn map<'a>(
    helper: &str,
    value: &'a Value,
) -> Result<&'a std::collections::BTreeMap<String, Value>, Error> {
    match value {
        Value::Map(entries) => Ok(entries),
        _ => Err(crate::invalid(helper, "expects a map")),
    }
}

#[cfg(test)]
mod tests {
    use super::{float, integer, list, text};
    use crate::Value;

    #[test]
    fn an_integer_is_read_from_a_number_a_bool_or_a_numeric_string() {
        assert_eq!(integer("x", &Value::Int(42)), Ok(42));
        assert_eq!(integer("x", &Value::Float(42.9)), Ok(42));
        assert_eq!(integer("x", &Value::Bool(true)), Ok(1));
        assert_eq!(integer("x", &Value::String(" 42 ".to_owned())), Ok(42));
        assert!(integer("x", &Value::String("neo".to_owned())).is_err());
    }

    #[test]
    fn a_float_is_read_the_same_way_and_keeps_its_fraction() {
        assert_eq!(float("x", &Value::Float(1.5)), Ok(1.5));
        assert_eq!(float("x", &Value::Bool(false)), Ok(0.0));
        assert_eq!(float("x", &Value::String(" 1.5 ".to_owned())), Ok(1.5));
        assert!(float("x", &Value::Null).is_err());
    }

    /// A collection is refused by `text` rather than rendered, because a
    /// rendered list would look like a plausible string result.
    #[test]
    fn a_collection_is_refused_where_a_string_is_wanted() {
        let list_value = Value::List(vec![Value::String("a".to_owned())]);
        assert!(text("x", &list_value).is_err());
        assert_eq!(
            text("x", &Value::String("a".to_owned())),
            Ok("a".to_owned())
        );
        assert_eq!(text("x", &Value::Int(1)), Ok("1".to_owned()));
    }

    #[test]
    fn a_scalar_is_a_one_element_list() {
        assert_eq!(list(&Value::String("a".to_owned())).len(), 1);
        assert_eq!(list(&Value::List(vec![Value::Null])).len(), 1);
    }
}
