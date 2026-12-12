//! Borrowed evaluation, render budgets, and language built-ins.

use std::{cell::Cell, cmp::Ordering, collections::BTreeMap, mem::size_of, rc::Rc};

use crate::{
    Error, FuncMap, HARD_DEPTH, MissingValueBehavior, Part, RangeDeclaration, RenderOptions,
    Template, Value,
    expression::{Argument, Expression, Head, Invocation},
    value::{self, Event, ValueRef},
};

const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;
const VALUE_BYTES: usize = size_of::<Value>();

// Shared aliases own one reservation. Returning it on drop lets later range
// iterations reuse the budget without allocating a render-wide counter.
struct LiveBytes<'budget> {
    remaining: &'budget Cell<usize>,
    reserved: usize,
}

impl LiveBytes<'_> {
    fn reserve(&mut self, bytes: usize) -> Result<(), Error> {
        let remaining = self
            .remaining
            .get()
            .checked_sub(bytes)
            .ok_or(Error::ResourceLimitExceeded)?;
        self.remaining.set(remaining);
        self.reserved += bytes;
        Ok(())
    }
}

impl Drop for LiveBytes<'_> {
    fn drop(&mut self) {
        self.remaining.set(self.remaining.get() + self.reserved);
    }
}

struct OwnedValue<'budget> {
    value: Value,
    footprint: Footprint,
    live: LiveBytes<'budget>,
}

// Caller data, AST literals and range items borrow. Reference counting stays
// local to the render, and is used only for results returned by host functions.
#[derive(Clone)]
enum EvalValue<'a, 'budget> {
    Borrowed(ValueRef<'a>),
    Owned(Rc<OwnedValue<'budget>>),
    Small(Small),
}

#[derive(Clone, Copy)]
enum Small {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
}

impl From<Small> for Value {
    fn from(value: Small) -> Self {
        match value {
            Small::Null => Self::Null,
            Small::Bool(value) => Self::Bool(value),
            Small::Int(value) => Self::Int(value),
            Small::Uint(value) => Self::Uint(value),
        }
    }
}

impl<'budget> EvalValue<'_, 'budget> {
    fn view<'b>(&'b self, scratch: &'b mut Value) -> ValueRef<'b> {
        match self {
            Self::Borrowed(value) => *value,
            Self::Owned(value) => ValueRef::Value(&value.value),
            Self::Small(value) => {
                *scratch = (*value).into();
                ValueRef::Value(scratch)
            }
        }
    }

    fn truthy(&self) -> bool {
        let mut scratch = Value::Null;
        match self.view(&mut scratch) {
            ValueRef::Value(value) => value.is_truthy(),
            ValueRef::Map(values) => !values.is_empty(),
            ValueRef::String(text) => !text.is_empty(),
        }
    }

    fn into_value(
        self,
        copies: &mut CopyBudget,
        live: &mut LiveBytes<'budget>,
        state: &mut State<'budget, '_>,
    ) -> Result<Value, Error> {
        match self {
            Self::Small(value) => {
                copies.bytes(VALUE_BYTES)?;
                Ok(value.into())
            }
            Self::Borrowed(value) => copy_argument(value, copies, live, state),
            Self::Owned(value) => match Rc::try_unwrap(value) {
                Ok(OwnedValue {
                    value,
                    footprint,
                    live: previous,
                }) => {
                    copies.bytes(footprint.bytes)?;
                    state.nodes(footprint.nodes)?;
                    // The callback argument array already paid for the root slot.
                    drop(previous);
                    live.reserve(footprint.bytes - VALUE_BYTES)?;
                    Ok(value)
                }
                Err(value) => copy_argument(ValueRef::Value(&value.value), copies, live, state),
            },
        }
    }

    fn select(
        self,
        state: &mut State<'budget, '_>,
        op: impl for<'b> FnOnce(
            ValueRef<'b>,
            &mut State<'budget, '_>,
        ) -> Result<EvalValue<'b, 'budget>, Error>,
    ) -> Result<Self, Error> {
        match self {
            Self::Borrowed(value) => op(value, state),
            other => {
                let mut scratch = Value::Null;
                match op(other.view(&mut scratch), state)? {
                    EvalValue::Small(value) => Ok(Self::Small(value)),
                    EvalValue::Owned(value) => Ok(Self::Owned(value)),
                    EvalValue::Borrowed(value) => {
                        let footprint = CopyBudget::new().validate(value, state, Storage::Copy)?;
                        let live = state.reserve_owned(footprint.bytes)?;
                        Ok(Self::Owned(Rc::new(OwnedValue {
                            value: clone_value(value),
                            footprint,
                            live,
                        })))
                    }
                }
            }
        }
    }
}

struct Scope<'a, 'budget> {
    root: EvalValue<'a, 'budget>,
    dot: EvalValue<'a, 'budget>,
    parent: Option<&'a Scope<'a, 'budget>>,
    bindings: Vec<(&'a str, EvalValue<'a, 'budget>)>,
}

impl<'a, 'budget> Scope<'a, 'budget> {
    fn root(dot: EvalValue<'a, 'budget>) -> Self {
        Self {
            root: dot.clone(),
            dot,
            parent: None,
            bindings: Vec::new(),
        }
    }

    fn child(parent: &'a Self, dot: EvalValue<'a, 'budget>) -> Self {
        Self {
            root: parent.root.clone(),
            dot,
            parent: Some(parent),
            bindings: Vec::new(),
        }
    }

    fn variable(
        &self,
        name: &str,
        state: &mut State<'_, '_>,
    ) -> Result<EvalValue<'a, 'budget>, Error> {
        let mut next = Some(self);
        while let Some(scope) = next {
            state.node()?;
            for (key, value) in scope.bindings.iter().rev() {
                state.node()?;
                if *key == name {
                    return Ok(value.clone());
                }
            }
            next = scope.parent;
        }
        Err(Error::MissingVariable(name.into()))
    }
}

struct State<'budget, 'options> {
    options: RenderOptions<'options>,
    functions: &'budget FuncMap,
    definitions: &'budget BTreeMap<String, Vec<Part>>,
    live_bytes: &'budget Cell<usize>,
    iterations: usize,
    calls: usize,
    expansions: usize,
    evaluations: usize,
    output: String,
}

impl<'budget> State<'budget, '_> {
    fn live_reservation(&self) -> LiveBytes<'budget> {
        LiveBytes {
            remaining: self.live_bytes,
            reserved: 0,
        }
    }

    fn reserve_owned(&self, bytes: usize) -> Result<LiveBytes<'budget>, Error> {
        const RC_OVERHEAD: usize =
            size_of::<OwnedValue<'_>>() - VALUE_BYTES + 2 * size_of::<usize>();
        let mut live = self.live_reservation();
        live.reserve(
            bytes
                .checked_add(RC_OVERHEAD)
                .ok_or(Error::ResourceLimitExceeded)?,
        )?;
        Ok(live)
    }

    fn depth(&self, depth: usize) -> Result<(), Error> {
        self.cancelled()?;
        if depth > self.options.max_nesting_depth.min(HARD_DEPTH) {
            return Err(Error::ResourceLimitExceeded);
        }
        Ok(())
    }

    fn cancelled(&self) -> Result<(), Error> {
        check_cancelled(self.options)
    }

    fn node(&mut self) -> Result<(), Error> {
        self.cancelled()?;
        charge(&mut self.evaluations, self.options.max_node_evaluations)
    }

    fn nodes(&mut self, count: usize) -> Result<(), Error> {
        self.cancelled()?;
        self.can_evaluate(count)?;
        self.evaluations += count;
        Ok(())
    }

    fn can_evaluate(&self, count: usize) -> Result<(), Error> {
        if count
            > self
                .options
                .max_node_evaluations
                .saturating_sub(self.evaluations)
        {
            return Err(Error::ResourceLimitExceeded);
        }
        Ok(())
    }

    fn append(&mut self, text: &str) -> Result<(), Error> {
        self.cancelled()?;
        if text.len()
            > self
                .options
                .max_output_length
                .saturating_sub(self.output.len())
        {
            return Err(Error::ResourceLimitExceeded);
        }
        self.output.push_str(text);
        Ok(())
    }

    fn print(&mut self, value: &EvalValue<'_, '_>, depth: usize) -> Result<(), Error> {
        value::render(value.view(&mut Value::Null), |event| match event {
            Event::Node(child_depth) => {
                self.depth(depth + child_depth)?;
                self.node()
            }
            Event::Text(text) => self.append(text),
        })
    }
}

fn charge(counter: &mut usize, limit: usize) -> Result<(), Error> {
    if *counter >= limit {
        return Err(Error::ResourceLimitExceeded);
    }
    *counter += 1;
    Ok(())
}

fn check_cancelled(options: RenderOptions<'_>) -> Result<(), Error> {
    if options.is_cancelled.is_some_and(|cancelled| cancelled()) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

pub(super) fn render(
    template: &Template,
    values: &BTreeMap<String, Value>,
    options: RenderOptions<'_>,
) -> Result<String, Error> {
    let live_bytes = Cell::new(options.max_live_value_bytes);
    let mut state = State {
        options,
        functions: &template.functions,
        definitions: &template.templates,
        live_bytes: &live_bytes,
        iterations: 0,
        calls: 0,
        expansions: 0,
        evaluations: 0,
        output: String::new(),
    };
    let scope = Scope::root(EvalValue::Borrowed(ValueRef::Map(values)));
    render_parts(&template.parts, scope, &mut state, 0)?;
    Ok(state.output)
}

fn render_parts<'a, 'budget>(
    parts: &'a [Part],
    mut scope: Scope<'a, 'budget>,
    state: &mut State<'budget, '_>,
    depth: usize,
) -> Result<(), Error> {
    state.depth(depth)?;
    for part in parts {
        state.node()?;
        match part {
            Part::Text(value) => state.append(value)?,
            Part::Expression(expression) => {
                let value = expression.evaluate(&scope, state, depth)?;
                state.print(&value, depth)?;
            }
            Part::Assignment { name, value } => {
                let value = value.evaluate(&scope, state, depth)?;
                scope.bindings.push((name, value));
            }
            Part::Template { name, value } => {
                state.depth(depth + 1)?;
                let dot = value.evaluate(&scope, state, depth)?;
                let parts = state
                    .definitions
                    .get(name)
                    .ok_or_else(|| Error::MissingTemplate(name.clone()))?;
                charge(&mut state.expansions, state.options.max_template_expansions)?;
                // Parse-time graph validation rules out cycles. A named template
                // inherits only its explicit argument, not the caller's bindings.
                render_parts(parts, Scope::root(dot), state, depth + 1)?;
            }
            Part::Conditional {
                condition,
                truthy,
                falsy,
            } => {
                state.depth(depth + 1)?;
                let branch = if condition.evaluate(&scope, state, depth + 1)?.truthy() {
                    truthy
                } else {
                    falsy
                };
                render_parts(
                    branch,
                    Scope::child(&scope, scope.dot.clone()),
                    state,
                    depth + 1,
                )?;
            }
            Part::With { value, body, empty } => {
                state.depth(depth + 1)?;
                let value = value.evaluate(&scope, state, depth + 1)?;
                let (branch, dot) = if value.truthy() {
                    (body, value)
                } else {
                    (empty, scope.dot.clone())
                };
                render_parts(branch, Scope::child(&scope, dot), state, depth + 1)?;
            }
            Part::Range {
                values,
                declaration,
                body,
                empty,
            } => {
                state.depth(depth + 1)?;
                let values = values.evaluate(&scope, state, depth + 1)?;
                let mut scratch = Value::Null;
                let values = values.view(&mut scratch);
                range(
                    values,
                    declaration.as_ref(),
                    body,
                    empty,
                    &scope,
                    state,
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn range<'budget>(
    values: ValueRef<'_>,
    declaration: Option<&RangeDeclaration>,
    body: &[Part],
    empty: &[Part],
    scope: &Scope<'_, 'budget>,
    state: &mut State<'budget, '_>,
    depth: usize,
) -> Result<(), Error> {
    let mut run = |value, key: RangeKey<'_>| {
        state.cancelled()?;
        charge(&mut state.iterations, state.options.max_iterations)?;
        let dot = EvalValue::Borrowed(ValueRef::Value(value));
        let mut inner = Scope::child(scope, dot.clone());
        if let Some(declaration) = declaration {
            if let Some(name) = &declaration.key {
                inner.bindings.push((name, key.value()?));
            }
            inner.bindings.push((&declaration.value, dot));
        }
        render_parts(body, inner, state, depth)
    };
    match values {
        ValueRef::Value(Value::List(values)) if !values.is_empty() => {
            for (index, value) in values.iter().enumerate() {
                run(value, RangeKey::Position(index))?;
            }
            Ok(())
        }
        ValueRef::Map(values) | ValueRef::Value(Value::Map(values)) if !values.is_empty() => {
            for (key, value) in values {
                run(value, RangeKey::Key(key))?;
            }
            Ok(())
        }
        ValueRef::Map(_) | ValueRef::Value(Value::List(_) | Value::Map(_) | Value::Null) => {
            render_parts(empty, Scope::child(scope, scope.dot.clone()), state, depth)
        }
        _ => Err(Error::InvalidRange),
    }
}

enum RangeKey<'a> {
    Position(usize),
    Key(&'a str),
}

impl<'a> RangeKey<'a> {
    fn value<'budget>(self) -> Result<EvalValue<'a, 'budget>, Error> {
        Ok(match self {
            Self::Position(index) => EvalValue::Small(Small::Int(
                i64::try_from(index).map_err(|_| Error::ResourceLimitExceeded)?,
            )),
            Self::Key(key) => EvalValue::Borrowed(ValueRef::String(key)),
        })
    }
}

impl Expression {
    fn evaluate<'a, 'budget>(
        &'a self,
        scope: &Scope<'a, 'budget>,
        state: &mut State<'budget, '_>,
        depth: usize,
    ) -> Result<EvalValue<'a, 'budget>, Error> {
        state.depth(depth)?;
        let mut piped = None;
        for stage in &self.stages {
            state.node()?;
            piped = Some(stage.evaluate(scope, piped, state, depth)?);
        }
        piped.ok_or(Error::EmptyAction)
    }
}

impl Argument {
    fn evaluate<'a, 'budget>(
        &'a self,
        scope: &Scope<'a, 'budget>,
        state: &mut State<'budget, '_>,
        depth: usize,
    ) -> Result<EvalValue<'a, 'budget>, Error> {
        state.node()?;
        match self {
            Self::Literal(value) => Ok(EvalValue::Borrowed(ValueRef::Value(value))),
            Self::Path(path) => lookup(scope.dot.clone(), path, state),
            Self::Variable { name, path } => {
                let value = if name.is_empty() {
                    scope.root.clone()
                } else {
                    scope.variable(name, state)?
                };
                lookup(value, path, state)
            }
            Self::Group { expression, path } => {
                state.depth(depth + 1)?;
                let value = expression.evaluate(scope, state, depth + 1)?;
                lookup(value, path, state)
            }
        }
    }
}

impl Invocation {
    fn evaluate<'a, 'budget>(
        &'a self,
        scope: &Scope<'a, 'budget>,
        piped: Option<EvalValue<'a, 'budget>>,
        state: &mut State<'budget, '_>,
        depth: usize,
    ) -> Result<EvalValue<'a, 'budget>, Error> {
        let mut scratch = Value::Null;
        let receiver;
        let (name, implicit) = match &self.head {
            Head::Name(name) => (name.as_str(), None),
            Head::Value(argument) => {
                receiver = argument.evaluate(scope, state, depth)?;
                match receiver.view(&mut scratch) {
                    ValueRef::Value(Value::Method { helper, receiver }) => {
                        (helper.as_str(), Some(receiver.as_ref()))
                    }
                    _ if self.arguments.is_empty() && piped.is_none() => return Ok(receiver),
                    _ => return Err(Error::UnsupportedAction("value is not callable".into())),
                }
            }
        };
        charge(&mut state.calls, state.options.max_function_calls)?;
        let count = self.arguments.len() + usize::from(piped.is_some());
        if let Some(function) = state.functions.get(name) {
            let count = count + usize::from(implicit.is_some());
            state.can_evaluate(count)?;
            let slots = count
                .checked_mul(VALUE_BYTES)
                .ok_or(Error::ResourceLimitExceeded)?;
            if slots > MAX_COPY_BYTES {
                return Err(Error::ResourceLimitExceeded);
            }
            let mut live = state.live_reservation();
            live.reserve(slots)?;
            let mut owned = Vec::with_capacity(count);
            let mut budget = CopyBudget::new();
            if let Some(receiver) = implicit {
                owned.push(copy_argument(
                    ValueRef::Value(receiver),
                    &mut budget,
                    &mut live,
                    state,
                )?);
            }
            for argument in &self.arguments {
                owned.push(argument.evaluate(scope, state, depth)?.into_value(
                    &mut budget,
                    &mut live,
                    state,
                )?);
            }
            if let Some(value) = piped {
                owned.push(value.into_value(&mut budget, &mut live, state)?);
            }
            state.cancelled()?;
            let result = function(&owned)?;
            drop(owned);
            drop(live);
            return own_callback_result(result, state);
        }
        if implicit.is_some() {
            return Err(Error::UnknownFunction(name.into()));
        }
        let mut arguments = self.arguments.iter();
        let mut piped = piped;
        let mut next = |state: &mut State<'budget, '_>| -> Result<EvalValue<'a, 'budget>, Error> {
            if let Some(argument) = arguments.next() {
                argument.evaluate(scope, state, depth)
            } else if let Some(piped) = piped.take() {
                state.node()?;
                Ok(piped)
            } else {
                Err(Error::UnsupportedAction("missing command argument".into()))
            }
        };
        builtin(name, count, &mut next, state)
    }
}

fn builtin<'a, 'budget>(
    name: &str,
    count: usize,
    next: &mut impl FnMut(&mut State<'budget, '_>) -> Result<EvalValue<'a, 'budget>, Error>,
    state: &mut State<'budget, '_>,
) -> Result<EvalValue<'a, 'budget>, Error> {
    use Ordering::{Equal, Greater, Less};
    let boolean = |value| Ok(EvalValue::Small(Small::Bool(value)));
    let invalid = || Error::UnsupportedAction(format!("{name} received {count} arguments"));
    match name {
        "and" | "or" => {
            if count == 0 {
                return Err(invalid());
            }
            let is_or = name == "or";
            let mut value = next(state)?;
            for _ in 1..count {
                if value.truthy() == is_or {
                    return Ok(value);
                }
                value = next(state)?;
            }
            Ok(value)
        }
        "not" if count == 1 => boolean(!next(state)?.truthy()),
        "len" if count == 1 => {
            let value = next(state)?;
            let length = length(value.view(&mut Value::Null))?;
            let length = i64::try_from(length).map_err(|_| Error::ResourceLimitExceeded)?;
            Ok(EvalValue::Small(Small::Int(length)))
        }
        "index" if count >= 1 => {
            let mut indexed = Ok(next(state)?);
            for _ in 1..count {
                let key = next(state)?;
                indexed = indexed.and_then(|value| {
                    state.node()?;
                    value.select(state, |value, _| index(value, key.view(&mut Value::Null)))
                });
            }
            indexed
        }
        "eq" if count >= 2 => {
            let first = next(state)?;
            let mut scratch = Value::Null;
            let first = first.view(&mut scratch);
            // Go evaluates all arguments but compares only until the first match.
            let mut matched = Ok(false);
            for _ in 1..count {
                let other = next(state)?;
                if matched == Ok(false) {
                    matched = compare(first, other.view(&mut Value::Null), true)
                        .map(|order| order == Some(Ordering::Equal));
                }
            }
            boolean(matched?)
        }
        "ne" | "lt" | "le" | "gt" | "ge" if count == 2 => {
            let first = next(state)?;
            let second = next(state)?;
            let order = compare(
                first.view(&mut Value::Null),
                second.view(&mut Value::Null),
                name == "ne",
            )?;
            boolean(match name {
                "ne" => order != Some(Equal),
                "lt" => order == Some(Less),
                "le" => matches!(order, Some(Less | Equal)),
                "gt" => order == Some(Greater),
                _ => matches!(order, Some(Greater | Equal)),
            })
        }
        "not" | "len" | "index" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" => Err(invalid()),
        _ => Err(Error::UnknownFunction(name.into())),
    }
}

fn lookup<'a, 'budget>(
    value: EvalValue<'a, 'budget>,
    path: &str,
    state: &mut State<'budget, '_>,
) -> Result<EvalValue<'a, 'budget>, Error> {
    if path.is_empty() {
        return Ok(value);
    }
    value.select(state, |mut current, state| {
        let mut segments = path.split('.').peekable();
        while let Some(segment) = segments.next() {
            state.node()?;
            let found = members(current).and_then(|map| map.get(segment));
            match found {
                Some(value) => current = ValueRef::Value(value),
                None if segments.peek().is_none()
                    && state.options.missing_value == MissingValueBehavior::Null =>
                {
                    return Ok(EvalValue::Small(Small::Null));
                }
                None => return Err(Error::MissingValue(path.into())),
            }
        }
        Ok(EvalValue::Borrowed(current))
    })
}

fn members(value: ValueRef<'_>) -> Option<&BTreeMap<String, Value>> {
    match value {
        ValueRef::Map(map)
        | ValueRef::Value(Value::Map(map) | Value::Object { members: map, .. }) => Some(map),
        _ => None,
    }
}

fn kind(value: ValueRef<'_>) -> &'static str {
    match value {
        ValueRef::String(_) | ValueRef::Value(Value::String(_)) => "string",
        ValueRef::Value(Value::Bool(_)) => "bool",
        ValueRef::Value(Value::Int(_)) => "int",
        ValueRef::Value(Value::Uint(_)) => "uint",
        ValueRef::Value(Value::Float(_)) => "float",
        ValueRef::Value(Value::Null) => "null",
        ValueRef::Value(Value::List(_)) => "list",
        ValueRef::Map(_) | ValueRef::Value(Value::Map(_)) => "map",
        ValueRef::Value(Value::Object { .. }) => "object",
        ValueRef::Value(Value::Method { .. }) => "method",
    }
}

fn text(value: ValueRef<'_>) -> Option<&str> {
    match value {
        ValueRef::String(text) => Some(text),
        ValueRef::Value(Value::String(text)) => Some(text),
        _ => None,
    }
}

fn length(value: ValueRef<'_>) -> Result<usize, Error> {
    match value {
        ValueRef::Value(Value::List(values)) => Ok(values.len()),
        value => text(value)
            .map(str::len)
            .or_else(|| members(value).map(BTreeMap::len))
            .ok_or_else(|| {
                Error::UnsupportedAction(format!("len does not accept {}", kind(value)))
            }),
    }
}

fn index<'a, 'budget>(
    value: ValueRef<'a>,
    key: ValueRef<'_>,
) -> Result<EvalValue<'a, 'budget>, Error> {
    if let Some(text) = text(value) {
        let position = position(key, text.len())?;
        return Ok(EvalValue::Small(Small::Uint(u64::from(
            text.as_bytes()[position],
        ))));
    }
    let found = match value {
        ValueRef::Value(Value::List(values)) => &values[position(key, values.len())?],
        ValueRef::Map(values) | ValueRef::Value(Value::Map(values)) => {
            let key = text(key).ok_or_else(|| {
                Error::UnsupportedAction(format!("index expects a string key, got {}", kind(key)))
            })?;
            values
                .get(key)
                .ok_or_else(|| Error::UnsupportedAction("index key not found".into()))?
        }
        _ => {
            return Err(Error::UnsupportedAction(format!(
                "cannot index {}",
                kind(value)
            )));
        }
    };
    Ok(EvalValue::Borrowed(ValueRef::Value(found)))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn position(key: ValueRef<'_>, length: usize) -> Result<usize, Error> {
    let range_error =
        || Error::UnsupportedAction(format!("index position out of range for {length} entries"));
    let value = match key {
        ValueRef::Value(Value::Int(value)) => u64::try_from(*value).map_err(|_| range_error())?,
        ValueRef::Value(Value::Uint(value)) => *value,
        // Keep the reference's acceptance of whole float positions, without a
        // saturating cast at the upper boundary.
        ValueRef::Value(Value::Float(value))
            if value.fract() == 0.0 && (0.0..18_446_744_073_709_551_616.0).contains(value) =>
        {
            *value as u64
        }
        _ => {
            return Err(Error::UnsupportedAction(format!(
                "index requires a nonnegative integer position; got {}",
                kind(key)
            )));
        }
    };
    let position = usize::try_from(value).map_err(|_| range_error())?;
    if position >= length {
        return Err(range_error());
    }
    Ok(position)
}

enum Numeric {
    Exact(i128),
    Float(f64),
}

fn numeric(value: ValueRef<'_>) -> Option<Numeric> {
    match value {
        ValueRef::Value(Value::Int(n)) => Some(Numeric::Exact(i128::from(*n))),
        ValueRef::Value(Value::Uint(n)) => Some(Numeric::Exact(i128::from(*n))),
        ValueRef::Value(Value::Float(n)) => Some(Numeric::Float(*n)),
        _ => None,
    }
}

#[allow(clippy::cast_possible_truncation)]
fn compare_integer_float(exact: i128, decimal: f64) -> Option<Ordering> {
    // Integers fit in [-2^63, 2^64). Only convert the float to an integer,
    // never round the exact operand to the nearest representable float.
    if decimal.is_nan() {
        return None;
    }
    if decimal < -9_223_372_036_854_775_808.0 {
        return Some(Ordering::Greater);
    }
    if decimal >= 18_446_744_073_709_551_616.0 {
        return Some(Ordering::Less);
    }
    let integer_part = decimal.trunc() as i128;
    Some(exact.cmp(&integer_part).then_with(|| {
        0.0f64
            .partial_cmp(&decimal.fract())
            .unwrap_or(Ordering::Equal)
    }))
}

fn compare(
    left: ValueRef<'_>,
    right: ValueRef<'_>,
    equality: bool,
) -> Result<Option<Ordering>, Error> {
    use Numeric::{Exact, Float};
    if let (Some(left), Some(right)) = (numeric(left), numeric(right)) {
        return Ok(match (left, right) {
            (Exact(left), Exact(right)) => Some(left.cmp(&right)),
            (Float(left), Float(right)) => left.partial_cmp(&right),
            (Exact(left), Float(right)) => compare_integer_float(left, right),
            (Float(left), Exact(right)) => {
                compare_integer_float(right, left).map(Ordering::reverse)
            }
        });
    }
    if let (Some(left), Some(right)) = (text(left), text(right)) {
        return Ok(Some(left.cmp(right)));
    }
    match (left, right) {
        (ValueRef::Value(Value::Null), ValueRef::Value(Value::Null)) if equality => {
            Ok(Some(Ordering::Equal))
        }
        (ValueRef::Value(Value::Null), _) | (_, ValueRef::Value(Value::Null)) if equality => {
            Ok(None)
        }
        (ValueRef::Value(Value::Bool(left)), ValueRef::Value(Value::Bool(right))) if equality => {
            Ok(Some(left.cmp(right)))
        }
        _ => Err(Error::UnsupportedAction(format!(
            "cannot compare {} and {}",
            kind(left),
            kind(right)
        ))),
    }
}

// Preflight before any recursive clone. No allocation for scalar callbacks
// beyond the argument array; ensure compound scratch is proportional to depth.
struct CopyBudget {
    bytes: usize,
}

struct Footprint {
    bytes: usize,
    nodes: usize,
}

#[derive(Clone, Copy)]
enum Storage {
    Copy,
    Owned,
}

impl Storage {
    fn text_bytes(self, text: &String) -> usize {
        match self {
            Self::Copy => text.len(),
            Self::Owned => text.capacity(),
        }
    }
}

enum Children<'a> {
    List(std::slice::Iter<'a, Value>),
    Map(std::collections::btree_map::Iter<'a, String, Value>),
    Receiver(Option<&'a Value>),
}

impl CopyBudget {
    fn new() -> Self {
        Self {
            bytes: MAX_COPY_BYTES,
        }
    }

    fn bytes(&mut self, count: usize) -> Result<(), Error> {
        self.bytes = self
            .bytes
            .checked_sub(count)
            .ok_or(Error::ResourceLimitExceeded)?;
        Ok(())
    }

    fn validate(
        &mut self,
        mut current: ValueRef<'_>,
        state: &mut State<'_, '_>,
        storage: Storage,
    ) -> Result<Footprint, Error> {
        let initial_bytes = self.bytes;
        let initial_evaluations = state.evaluations;
        let mut stack = Vec::new();
        loop {
            state.depth(stack.len())?;
            state.node()?;
            self.bytes(VALUE_BYTES)?;
            match current {
                ValueRef::String(text) => self.bytes(text.len())?,
                ValueRef::Map(values) | ValueRef::Value(Value::Map(values)) => {
                    stack.push(Children::Map(values.iter()));
                }
                ValueRef::Value(value) => match value {
                    Value::List(values) => {
                        if matches!(storage, Storage::Owned) {
                            self.bytes(
                                (values.capacity() - values.len()).saturating_mul(VALUE_BYTES),
                            )?;
                        }
                        stack.push(Children::List(values.iter()));
                    }
                    Value::Object { display, members } => {
                        self.bytes(storage.text_bytes(display))?;
                        stack.push(Children::Map(members.iter()));
                    }
                    Value::Method { helper, receiver } => {
                        self.bytes(storage.text_bytes(helper))?;
                        stack.push(Children::Receiver(Some(receiver)));
                    }
                    Value::String(text) => self.bytes(storage.text_bytes(text))?,
                    _ => {}
                },
            }
            loop {
                let Some(frame) = stack.last_mut() else {
                    return Ok(Footprint {
                        bytes: initial_bytes - self.bytes,
                        nodes: state.evaluations - initial_evaluations,
                    });
                };
                let next = match frame {
                    Children::List(iter) => iter.next(),
                    Children::Map(iter) => {
                        if let Some((key, value)) = iter.next() {
                            self.bytes(size_of::<String>())?;
                            self.bytes(storage.text_bytes(key))?;
                            Some(value)
                        } else {
                            None
                        }
                    }
                    Children::Receiver(receiver) => receiver.take(),
                };
                if let Some(value) = next {
                    current = ValueRef::Value(value);
                    break;
                }
                stack.pop();
            }
        }
    }
}

fn copy_argument(
    value: ValueRef<'_>,
    budget: &mut CopyBudget,
    live: &mut LiveBytes<'_>,
    state: &mut State<'_, '_>,
) -> Result<Value, Error> {
    let footprint = budget.validate(value, state, Storage::Copy)?;
    live.reserve(footprint.bytes - VALUE_BYTES)?;
    Ok(clone_value(value))
}

fn clone_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Value(value) => value.clone(),
        ValueRef::Map(values) => Value::Map(values.clone()),
        ValueRef::String(value) => Value::String(value.into()),
    }
}

fn own_callback_result<'budget, 'a>(
    value: Value,
    state: &mut State<'budget, '_>,
) -> Result<EvalValue<'a, 'budget>, Error> {
    let mut budget = CopyBudget {
        bytes: MAX_COPY_BYTES.min(state.live_bytes.get()),
    };
    let reserved = budget
        .validate(ValueRef::Value(&value), state, Storage::Owned)
        .and_then(|footprint| {
            let live = state.reserve_owned(footprint.bytes)?;
            Ok((footprint, live))
        });
    match reserved {
        Ok((footprint, live)) => Ok(EvalValue::Owned(Rc::new(OwnedValue {
            value,
            footprint,
            live,
        }))),
        Err(error) => {
            drop_iteratively(value);
            Err(error)
        }
    }
}

fn drop_iteratively(mut value: Value) {
    enum Remaining {
        List(std::vec::IntoIter<Value>),
        Map(std::collections::btree_map::IntoValues<String, Value>),
    }
    let mut pending = Vec::new();
    loop {
        match value {
            Value::List(children) => pending.push(Remaining::List(children.into_iter())),
            Value::Map(children)
            | Value::Object {
                members: children, ..
            } => {
                pending.push(Remaining::Map(children.into_values()));
            }
            Value::Method { receiver, .. } => {
                value = *receiver;
                continue;
            }
            _ => {}
        }
        loop {
            let Some(children) = pending.last_mut() else {
                return;
            };
            let next = match children {
                Remaining::List(children) => children.next(),
                Remaining::Map(children) => children.next(),
            };
            if let Some(child) = next {
                value = child;
                break;
            }
            pending.pop();
        }
    }
}

pub(super) fn legacy_root(
    values: &BTreeMap<String, String>,
    options: RenderOptions<'_>,
) -> Result<BTreeMap<String, Value>, Error> {
    check_cancelled(options)?;
    let mut root = BTreeMap::new();
    let mut nodes = 0;
    let mut bytes = MAX_COPY_BYTES;
    for (path, value) in values {
        bytes = bytes
            .checked_sub(path.len())
            .and_then(|left| left.checked_sub(value.len()))
            .ok_or(Error::ResourceLimitExceeded)?;
        if path.len() > 4096 {
            return Err(Error::ResourceLimitExceeded);
        }
        let mut entries = &mut root;
        let mut segments = path.split('.').peekable();
        let mut depth = 0;
        while let Some(key) = segments.next() {
            check_cancelled(options)?;
            charge(&mut nodes, options.max_node_evaluations)?;
            if depth > options.max_nesting_depth.min(HARD_DEPTH) {
                return Err(Error::ResourceLimitExceeded);
            }
            if segments.peek().is_none() {
                entries.insert(key.into(), Value::String(value.clone()));
                break;
            }
            let Value::Map(children) = entries
                .entry(key.into())
                .or_insert_with(|| Value::Map(BTreeMap::new()))
            else {
                break;
            };
            entries = children;
            depth += 1;
        }
    }
    Ok(root)
}
