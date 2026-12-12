//! Pure, intentionally small Go `text/template` compatibility primitives.
//!
//! The engine parses and renders the Go template language and nothing else. The
//! functions a template can call beyond the language's core built-ins are
//! supplied by the caller through [`FuncMap`], which is the same division Go
//! itself makes: `text/template` has no helper library, and a helper set such as
//! Sprig is loaded into it by whoever wants one.
#![doc = include_str!("../README.md")]

use std::{collections::BTreeMap, fmt};

mod eval;
mod expression;
mod functions;
mod value;

use eval::render;
use expression::{Expression, parse_expression};
pub use functions::{FuncMap, Function};
pub use value::Value;

// Both parser and evaluator are exercised at this ceiling on Rust's test
// threads (which have smaller stacks than the main thread).
const HARD_DEPTH: usize = 100;

/// Bounds applied while parsing a template source.
///
/// The defaults are finite so an untrusted source cannot cause unbounded
/// allocation or parser recursion. Limits are measured in UTF-8 bytes for
/// source length and in combined control-block and pipeline-group levels
/// for nesting. The hard ceiling is 100, regardless of the requested limit.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseOptions {
    /// Maximum number of UTF-8 bytes accepted as template source.
    pub max_source_length: usize,
    /// Maximum combined depth of control structures and grouped pipelines.
    pub max_nesting_depth: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            max_source_length: 1_048_576,
            max_nesting_depth: 100,
        }
    }
}

impl ParseOptions {
    /// Creates the default safe parse limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns these options with a different source-length limit.
    #[must_use]
    pub const fn with_max_source_length(mut self, value: usize) -> Self {
        self.max_source_length = value;
        self
    }

    /// Returns these options with a different nesting limit.
    #[must_use]
    pub const fn with_max_nesting_depth(mut self, value: usize) -> Self {
        self.max_nesting_depth = value;
        self
    }
}

/// Bounds and cooperative cancellation applied during rendering.
///
/// Rendering state is local to each call, so a parsed [`Template`] can be
/// rendered concurrently with independent options and cancellation callbacks.
/// The engine checks cancellation between evaluation steps; host functions
/// must bound their own work and cannot be interrupted by the engine.
#[non_exhaustive]
#[derive(Clone, Copy)]
pub struct RenderOptions<'a> {
    /// Maximum number of UTF-8 bytes written to the final output.
    pub max_output_length: usize,
    /// Maximum estimated bytes of owned values live at once during evaluation.
    ///
    /// Defaults to 16 MiB, independent of output. This counts retained helper
    /// results and argument copies, not borrowed input, the AST, or allocations
    /// inside host callbacks before they return.
    pub max_live_value_bytes: usize,
    /// Maximum number of range iterations in one render.
    pub max_iterations: usize,
    /// Maximum number of safe helper calls in one render.
    pub max_function_calls: usize,
    /// Maximum number of named-template expansions in one render.
    pub max_template_expansions: usize,
    /// Maximum number of nested AST/value rendering levels, capped at 100.
    pub max_nesting_depth: usize,
    /// Maximum number of AST/value evaluations in one render.
    pub max_node_evaluations: usize,
    /// Optional callback checked at render evaluation boundaries.
    pub is_cancelled: Option<&'a dyn Fn() -> bool>,
    /// What a field access that names nothing produces.
    ///
    /// This mirrors the reference's `TemplateMissingValueBehavior`, and the
    /// default is its default: stop with a diagnostic.
    pub missing_value: MissingValueBehavior,
}

/// What a field access that names nothing produces.
///
/// The default reports missing fields. `Null` allows a fallback helper to
/// handle a missing final field; neither mode forgives missing parents or
/// missing map keys passed to `index`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MissingValueBehavior {
    /// Stop rendering with a missing-value diagnostic.
    #[default]
    Error,
    /// Evaluate a missing final field as `nil`, including on a scalar.
    /// When printed directly it renders as `<no value>`.
    Null,
}

impl Default for RenderOptions<'_> {
    fn default() -> Self {
        Self {
            max_output_length: 4_194_304,
            max_live_value_bytes: 16 * 1024 * 1024,
            max_iterations: 100_000,
            max_function_calls: 100_000,
            max_template_expansions: 100_000,
            max_nesting_depth: 100,
            max_node_evaluations: 1_000_000,
            is_cancelled: None,
            missing_value: MissingValueBehavior::Error,
        }
    }
}

impl fmt::Debug for RenderOptions<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RenderOptions")
            .field("max_output_length", &self.max_output_length)
            .field("max_live_value_bytes", &self.max_live_value_bytes)
            .field("max_iterations", &self.max_iterations)
            .field("max_function_calls", &self.max_function_calls)
            .field("max_template_expansions", &self.max_template_expansions)
            .field("max_nesting_depth", &self.max_nesting_depth)
            .field("max_node_evaluations", &self.max_node_evaluations)
            .field("is_cancelled", &self.is_cancelled.is_some())
            .field("missing_value", &self.missing_value)
            .finish()
    }
}

impl<'a> RenderOptions<'a> {
    /// Creates the default safe render limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns these options with a different output limit.
    #[must_use]
    pub const fn with_max_output_length(mut self, value: usize) -> Self {
        self.max_output_length = value;
        self
    }

    /// Returns these options with a different live value byte limit.
    #[must_use]
    pub const fn with_max_live_value_bytes(mut self, value: usize) -> Self {
        self.max_live_value_bytes = value;
        self
    }

    /// Returns these options with a different range-iteration limit.
    #[must_use]
    pub const fn with_max_iterations(mut self, value: usize) -> Self {
        self.max_iterations = value;
        self
    }

    /// Returns these options with a different function-call limit.
    #[must_use]
    pub const fn with_max_function_calls(mut self, value: usize) -> Self {
        self.max_function_calls = value;
        self
    }

    /// Returns these options with a different named-template expansion limit.
    #[must_use]
    pub const fn with_max_template_expansions(mut self, value: usize) -> Self {
        self.max_template_expansions = value;
        self
    }

    /// Returns these options with a different AST/value nesting limit.
    #[must_use]
    pub const fn with_max_nesting_depth(mut self, value: usize) -> Self {
        self.max_nesting_depth = value;
        self
    }

    /// Returns these options with a different total evaluation limit.
    #[must_use]
    pub const fn with_max_node_evaluations(mut self, value: usize) -> Self {
        self.max_node_evaluations = value;
        self
    }

    /// Returns these options with a cooperative cancellation callback.
    #[must_use]
    pub const fn with_cancellation(mut self, callback: &'a dyn Fn() -> bool) -> Self {
        self.is_cancelled = Some(callback);
        self
    }
    /// Sets how to evaluate a missing final field.
    #[must_use]
    pub const fn with_missing_value(mut self, behavior: MissingValueBehavior) -> Self {
        self.missing_value = behavior;
        self
    }
}

/// A parsed template, ready to render against data.
///
/// Parsing is separate from rendering on purpose: a template can be parsed,
/// inspected and rejected long before it is given any data, and parsing is where
/// every syntax error surfaces. Nothing here holds a reference to the data it
/// will be rendered against, so one parsed template can be rendered many times.
///
/// ```
/// use neotales_gotmpl::Template;
///
/// let template = Template::parse("hello {{ .name }}").expect("parses");
/// let values = [("name".to_owned(), "world".to_owned())]
///     .into_iter()
///     .collect();
/// assert_eq!(template.render(&values).expect("renders"), "hello world");
/// ```
#[derive(Clone)]
pub struct Template {
    parts: Vec<Part>,
    templates: BTreeMap<String, Vec<Part>>,
    functions: FuncMap,
}

impl fmt::Debug for Template {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("Template")
            .field("part_count", &self.parts.len())
            .field("definition_count", &self.templates.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum Part {
    Text(String),
    Expression(Expression),
    Conditional {
        condition: Expression,
        truthy: Vec<Part>,
        falsy: Vec<Part>,
    },
    Range {
        values: Expression,
        declaration: Option<RangeDeclaration>,
        body: Vec<Part>,
        empty: Vec<Part>,
    },
    With {
        value: Expression,
        body: Vec<Part>,
        empty: Vec<Part>,
    },
    Assignment {
        name: String,
        value: Expression,
    },
    Template {
        name: String,
        value: Expression,
    },
}

/// The variables a `range` binds, as in `{{ range $key, $value := .mapping }}`.
///
/// Go binds two variables for a map (the key and the value) and for a list (the
/// index and the element), and one for either. Without a declaration `.` is
/// rebound to the element and nothing else is available, which is why ranging a
/// map that way loses every key.
#[derive(Clone, Debug, Eq, PartialEq)]
struct RangeDeclaration {
    /// The key for a map, or the index for a list.
    key: Option<String>,
    /// The value for a map, or the element for a list.
    value: String,
}

/// Everything that can go wrong while parsing or rendering a template.
///
/// `Debug` prints the diagnostic code only. `Display` can include template
/// source and deliberate messages from host functions; treat it as sensitive.
#[non_exhaustive]
#[derive(Clone, Eq, PartialEq)]
pub enum Error {
    /// An action opened with `{{` and was never closed.
    UnterminatedAction,
    /// A comment opened and was never closed.
    UnterminatedComment,
    /// An action contained nothing between its delimiters.
    EmptyAction,
    /// A trim marker was not preceded and followed by whitespace, which is what
    /// makes it safe to leave newlines out of the output.
    MalformedTrimMarker,
    /// A quoted string in the template was not terminated.
    InvalidQuotedString,
    /// A character literal was malformed.
    CharacterLiteral,
    /// A range operand was neither a list, a map, nor null.
    InvalidRange,
    /// An action used a construct this parser does not implement, with the text.
    UnsupportedAction(String),
    /// A variable had no value in the supplied data, with its name.
    MissingValue(String),
    /// A template called a name the caller's [`FuncMap`] does not hold.
    ///
    /// A name that is not registered is reported rather than rendered as an
    /// empty value, because a template calling a function nobody supplied is a
    /// mistake worth stopping for.
    UnknownFunction(String),
    /// A caller-supplied function refused the call.
    ///
    /// `name` is the name it was registered under and `message` is the
    /// function's own explanation. The engine has no helper library, so it
    /// cannot restate a helper's reason and does not try to: the message is
    /// passed through unchanged.
    ///
    /// A function that was registered through [`FuncMap::register_names`] or
    /// [`FuncMap::register_group`] usually has no name of its own at the point it
    /// fails, because one closure answers for a whole list of names. That is what
    /// [`Error::from`] a `String` produces: an unnamed function error whose
    /// message stands as it was written.
    Function {
        /// The name the function was registered under, or the empty string when
        /// the message already names it.
        name: String,
        /// What the function said went wrong.
        message: String,
    },
    /// A function group was registered with an empty name.
    ///
    /// A group is how [`FuncMap::group`] reports what was loaded, so a group with
    /// no name could not be reported. Registering it is refused rather than
    /// silently dropped.
    EmptyGroupName,
    /// A control character appeared where the grammar does not allow one, with
    /// a description of which.
    UnexpectedControl(String),
    /// A referenced variable is not defined, with its name.
    MissingVariable(String),
    /// A `define` or `template` action named a template that was never defined.
    MissingTemplate(String),
    /// The same template name was defined twice, with the name.
    DuplicateTemplate(String),
    /// A template refers to itself, directly or through another, with the chain.
    RecursiveTemplate(String),
    /// A caller-supplied limit on parse or render size was reached. The bound is
    /// in the options, so this is a caller decision rather than a parser failure.
    ResourceLimitExceeded,
    /// The caller's cancellation check returned true part-way through rendering.
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnterminatedAction => output.write_str("unterminated template action"),
            Self::UnterminatedComment => output.write_str("unterminated template comment"),
            Self::EmptyAction => output.write_str("empty template action"),
            Self::MalformedTrimMarker => output.write_str("malformed template trim marker"),
            Self::InvalidQuotedString => output.write_str("invalid quoted template literal"),
            Self::CharacterLiteral => output.write_str("character literals are not supported"),
            Self::InvalidRange => output.write_str("range requires a list, map, or null"),
            Self::UnsupportedAction(action) => {
                write!(output, "unsupported template action: {action}")
            }
            Self::MissingValue(path) => write!(output, "missing template value: .{path}"),
            Self::UnknownFunction(name) => write!(output, "unknown template function: {name}"),
            // An unnamed function error's message already says what happened, so
            // it is reported as it stands rather than behind a prefix with
            // nothing between the words.
            Self::Function { name, message } if name.is_empty() => output.write_str(message),
            Self::Function { name, message } => {
                write!(output, "template function {name} failed: {message}")
            }
            Self::EmptyGroupName => output.write_str("template function group name is empty"),
            Self::UnexpectedControl(action) => {
                write!(output, "unexpected template control action: {action}")
            }
            Self::MissingVariable(name) => write!(output, "missing template variable: ${name}"),
            Self::MissingTemplate(name) => write!(output, "missing template definition: {name}"),
            Self::DuplicateTemplate(name) => {
                write!(output, "duplicate template definition: {name}")
            }
            Self::RecursiveTemplate(name) => {
                write!(output, "recursive template definition: {name}")
            }
            Self::ResourceLimitExceeded => output.write_str("template resource limit exceeded"),
            Self::Cancelled => output.write_str("template operation cancelled"),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = match self {
            Self::UnterminatedAction => "UnterminatedAction",
            Self::UnterminatedComment => "UnterminatedComment",
            Self::EmptyAction => "EmptyAction",
            Self::MalformedTrimMarker => "MalformedTrimMarker",
            Self::InvalidQuotedString => "InvalidQuotedString",
            Self::CharacterLiteral => "CharacterLiteral",
            Self::InvalidRange => "InvalidRange",
            Self::UnsupportedAction(_) => "UnsupportedAction",
            Self::MissingValue(_) => "MissingValue",
            Self::UnknownFunction(_) => "UnknownFunction",
            Self::Function { .. } => "Function",
            Self::EmptyGroupName => "EmptyGroupName",
            Self::UnexpectedControl(_) => "UnexpectedControl",
            Self::MissingVariable(_) => "MissingVariable",
            Self::MissingTemplate(_) => "MissingTemplate",
            Self::DuplicateTemplate(_) => "DuplicateTemplate",
            Self::RecursiveTemplate(_) => "RecursiveTemplate",
            Self::ResourceLimitExceeded => "ResourceLimitExceeded",
            Self::Cancelled => "Cancelled",
        };
        output.write_str(code)
    }
}

impl Error {
    /// Creates an error from a host callback. Its message is visible in `Display`.
    #[must_use]
    pub fn function(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Function {
            name: name.into(),
            message: message.into(),
        }
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    /// Reports a message from a function that did not name itself.
    ///
    /// A helper set dispatched through one closure — the shape
    /// [`FuncMap::register_names`] and [`FuncMap::register_group`] take — knows
    /// which name it is answering for inside the closure, not at the point it
    /// builds an error. This conversion is how such a closure reports a refusal
    /// without inventing a name: the message is kept as it was written, and
    /// [`fmt::Display`] prints it unchanged.
    fn from(message: String) -> Self {
        Self::Function {
            name: String::new(),
            message,
        }
    }
}

impl Template {
    /// Parses the stable literal, expression, conditional, range, and with subset.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed delimiters, unsupported actions, invalid
    /// named-template definitions, or a configured resource limit.
    pub fn parse(input: &str) -> Result<Self, Error> {
        Self::parse_with_options(input, ParseOptions::default())
    }

    /// Parses a template with explicit source and nesting limits.
    ///
    /// # Errors
    ///
    /// Returns a parse, cancellation, or resource-limit error.
    pub fn parse_with_options(input: &str, options: ParseOptions) -> Result<Self, Error> {
        Self::parse_internal(input, options, None)
    }

    /// Parses a template with explicit limits and a cooperative cancellation
    /// callback. The callback is checked while lexing, parsing, and validating
    /// the named-template graph.
    ///
    /// # Errors
    ///
    /// Returns a parse, cancellation, or resource-limit error.
    pub fn parse_with_cancellation(
        input: &str,
        options: ParseOptions,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        Self::parse_internal(input, options, Some(is_cancelled))
    }

    fn parse_internal(
        input: &str,
        options: ParseOptions,
        is_cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<Self, Error> {
        if input.len() > options.max_source_length {
            return Err(Error::ResourceLimitExceeded);
        }
        let state = ParseState {
            options,
            is_cancelled,
        };
        state.check_cancelled()?;
        let lexemes = lex(input, &state)?;
        let mut position = 0;
        let mut templates = BTreeMap::new();
        let (parts, control) =
            parse_parts(&lexemes, &mut position, false, &mut templates, &state, 0)?;
        if let Some(control) = control {
            return Err(Error::UnexpectedControl(control.into()));
        }
        validate_named_template_graph(&templates, &state)?;
        Ok(Self {
            parts,
            templates,
            functions: FuncMap::new(),
        })
    }

    /// Replaces this template's function map. Registered functions take
    /// precedence over the built-ins, including the lazy `and` and `or`.
    ///
    /// Calling a name that is neither registered nor built in returns
    /// [`Error::UnknownFunction`].
    /// Functions live on the parsed template rather than on the render call, so
    /// one parsed template rendered concurrently uses one immutable map.
    ///
    /// ```
    /// use neotales_gotmpl::{FuncMap, Template, Value};
    ///
    /// let functions = FuncMap::new().with("twice", |arguments: &[Value]| {
    ///     let text = arguments.first().map(Value::render).unwrap_or_default();
    ///     Ok(Value::String(format!("{text}{text}")))
    /// });
    /// let template = Template::parse("{{ .name | twice }}")
    ///     .expect("parses")
    ///     .with_funcs(functions);
    /// let values = [("name".to_owned(), "go".to_owned())].into_iter().collect();
    /// assert_eq!(template.render(&values).expect("renders"), "gogo");
    /// ```
    #[must_use]
    pub fn with_funcs(mut self, functions: FuncMap) -> Self {
        self.functions = functions;
        self
    }

    /// Returns the function map this template calls.
    #[must_use]
    pub fn functions(&self) -> &FuncMap {
        &self.functions
    }

    /// Renders values without accessing host state.
    ///
    /// # Errors
    ///
    /// Returns an error when a referenced dot path is absent or a helper fails.
    pub fn render(&self, values: &BTreeMap<String, String>) -> Result<String, Error> {
        self.render_with_options(values, RenderOptions::default())
    }

    /// Renders values with explicit limits and optional cancellation.
    ///
    /// # Errors
    ///
    /// Returns a render, cancellation, or resource-limit error.
    pub fn render_with_options(
        &self,
        values: &BTreeMap<String, String>,
        options: RenderOptions<'_>,
    ) -> Result<String, Error> {
        self.render_typed_with_options(&eval::legacy_root(values, options)?, options)
    }

    /// Renders typed values without accessing host state.
    ///
    /// # Errors
    ///
    /// Returns an error when a referenced dot path is absent or a helper fails.
    pub fn render_typed(&self, values: &BTreeMap<String, Value>) -> Result<String, Error> {
        self.render_typed_with_options(values, RenderOptions::default())
    }

    /// Renders typed values with explicit limits and optional cancellation.
    ///
    /// # Errors
    ///
    /// Returns a render, cancellation, or resource-limit error.
    pub fn render_typed_with_options(
        &self,
        values: &BTreeMap<String, Value>,
        options: RenderOptions<'_>,
    ) -> Result<String, Error> {
        render(self, values, options)
    }
}

#[derive(Clone, Copy)]
struct ParseState<'a> {
    options: ParseOptions,
    is_cancelled: Option<&'a dyn Fn() -> bool>,
}

impl ParseState<'_> {
    fn poll_scan(&self, offset: usize) -> Result<(), Error> {
        if offset.is_multiple_of(1024) {
            self.check_cancelled()?;
        }
        Ok(())
    }

    fn check_cancelled(&self) -> Result<(), Error> {
        if self.is_cancelled.is_some_and(|is_cancelled| is_cancelled()) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn check_nesting(&self, depth: usize) -> Result<(), Error> {
        self.check_cancelled()?;
        if depth > self.options.max_nesting_depth.min(HARD_DEPTH) {
            return Err(Error::ResourceLimitExceeded);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Lexeme {
    Text(String),
    Action(String),
}

fn lex(input: &str, state: &ParseState<'_>) -> Result<Vec<Lexeme>, Error> {
    let mut lexemes = Vec::new();
    let mut position = 0;
    while position < input.len() {
        state.check_cancelled()?;
        let Some(relative_start) = find_pair(&input[position..], "{{", state)? else {
            push_text_lexeme(&mut lexemes, &input[position..]);
            break;
        };
        let start = position + relative_start;
        push_text_lexeme(&mut lexemes, &input[position..start]);

        let after_open = start + 2;
        let trim_left = has_left_trim_marker(&input[after_open..]);
        if trim_left {
            trim_trailing_whitespace_lexeme(&mut lexemes);
        }
        let action_start = after_open + if trim_left { 2 } else { 0 };
        if !trim_left
            && input[action_start..].starts_with('-')
            && !expression::starts_number(&input[action_start..])
        {
            action_end(&input[action_start..], state)?;
            return Err(Error::MalformedTrimMarker);
        }

        if input[action_start..].starts_with("/*") {
            position = comment_end(input, action_start, state)?;
            continue;
        }

        let end = action_end(&input[action_start..], state)?;
        let raw_action = &input[action_start..action_start + end];
        let trim_right = has_right_trim_suffix(raw_action);
        if raw_action.ends_with('-') && !trim_right {
            return Err(Error::MalformedTrimMarker);
        }
        let action_end = raw_action.len() - if trim_right { 2 } else { 0 };
        let action = trim_ascii(&raw_action[..action_end]);
        if action.is_empty() {
            return Err(Error::EmptyAction);
        }
        lexemes.push(Lexeme::Action(action.into()));

        position = action_start + end + 2;
        if trim_right {
            let remaining = &input[position..];
            position += remaining.len() - trim_ascii_start(remaining).len();
        }
    }
    state.check_cancelled()?;
    Ok(lexemes)
}

fn push_text_lexeme(lexemes: &mut Vec<Lexeme>, text: &str) {
    if !text.is_empty() {
        lexemes.push(Lexeme::Text(text.to_owned()));
    }
}

fn parse_parts(
    lexemes: &[Lexeme],
    position: &mut usize,
    allow_control: bool,
    templates: &mut BTreeMap<String, Vec<Part>>,
    state: &ParseState<'_>,
    depth: usize,
) -> Result<(Vec<Part>, Option<&'static str>), Error> {
    let mut parts = Vec::new();
    while let Some(lexeme) = lexemes.get(*position) {
        state.check_cancelled()?;
        *position += 1;
        match lexeme {
            Lexeme::Text(text) => parts.push(Part::Text(text.clone())),
            Lexeme::Action(action) if action.starts_with("/*") => {
                return Err(Error::UnsupportedAction(action.clone()));
            }
            Lexeme::Action(action) if matches!(action.as_str(), "else" | "end") => {
                if allow_control {
                    return Ok((parts, Some(if action == "else" { "else" } else { "end" })));
                }
                return Err(Error::UnexpectedControl(action.clone()));
            }
            Lexeme::Action(action) => {
                if let Some(condition) = control_expression(action, "if") {
                    state.check_nesting(depth + 1)?;
                    let condition = parse_expression(condition, state, depth + 1)?;
                    let (truthy, falsy) =
                        parse_block(lexemes, position, templates, state, depth + 1)?;
                    parts.push(Part::Conditional {
                        condition,
                        truthy,
                        falsy,
                    });
                } else if let Some(rest) = control_expression(action, "range") {
                    state.check_nesting(depth + 1)?;
                    let (declaration, values) = parse_range_rest(rest, action)?;
                    let values = parse_expression(values, state, depth + 1)?;
                    let (body, empty) =
                        parse_block(lexemes, position, templates, state, depth + 1)?;
                    parts.push(Part::Range {
                        body,
                        empty,
                        values,
                        declaration,
                    });
                } else if let Some(value) = control_expression(action, "with") {
                    state.check_nesting(depth + 1)?;
                    let value = parse_expression(value, state, depth + 1)?;
                    let (body, empty) =
                        parse_block(lexemes, position, templates, state, depth + 1)?;
                    parts.push(Part::With { body, empty, value });
                } else if let Some(name) = control_expression(action, "define") {
                    state.check_nesting(depth + 1)?;
                    let name = expression::parse_definition_name(name, state)?;
                    let (body, empty) =
                        parse_block(lexemes, position, templates, state, depth + 1)?;
                    if !empty.is_empty() {
                        return Err(Error::UnsupportedAction(action.clone()));
                    }
                    if templates.contains_key(&name) {
                        return Err(Error::DuplicateTemplate(name));
                    }
                    templates.insert(name, body);
                } else if let Some(invocation) = control_expression(action, "template") {
                    parts.push(expression::parse_template_invocation(
                        invocation, state, depth,
                    )?);
                } else if matches!(
                    action.as_str(),
                    "if" | "range" | "with" | "define" | "template"
                ) {
                    return Err(Error::EmptyAction);
                } else if let Some((name, value)) = declaration_prefix(action) {
                    let name = parse_variable_name(
                        name.trim()
                            .strip_prefix('$')
                            .ok_or_else(|| Error::UnsupportedAction(action.clone()))?,
                    )?;
                    parts.push(Part::Assignment {
                        name,
                        value: parse_expression(value.trim(), state, depth)?,
                    });
                } else {
                    parts.push(Part::Expression(parse_expression(action, state, depth)?));
                }
            }
        }
    }
    Ok((parts, None))
}

fn control_expression<'a>(action: &'a str, keyword: &str) -> Option<&'a str> {
    let expression = action.strip_prefix(keyword)?;
    let first = expression.chars().next()?;
    is_template_space(first).then(|| trim_ascii_start(expression))
}

/// Splits the part of a `range` action that follows the keyword.
///
/// The subset accepts these Go forms:
///
/// - `{{ range .values }}` — no declaration, `.` is rebound per iteration;
/// - `{{ range $value := .values }}` — one variable, the value or element;
/// - `{{ range $key, $value := .mapping }}` — two variables, the key (or index)
///   and the value (or element);
/// - `{{ range $values }}` — a previously bound collection.
fn parse_range_rest<'a>(
    rest: &'a str,
    action: &str,
) -> Result<(Option<RangeDeclaration>, &'a str), Error> {
    let Some((head, tail)) = declaration_prefix(rest) else {
        if rest.starts_with('$')
            && rest
                .split_whitespace()
                .next()
                .is_some_and(|word| word.contains(','))
        {
            return Err(Error::UnsupportedAction(action.into()));
        }
        return Ok((None, rest));
    };
    let mut names = head.trim().split(',').map(str::trim);
    let first = names.next().unwrap_or_default();
    let second = names.next();
    if names.next().is_some() {
        return Err(Error::UnsupportedAction(action.to_owned()));
    }

    let name = |input| parse_variable_name(strip_dollar(input, action)?);
    let declaration = if let Some(second) = second {
        RangeDeclaration {
            key: Some(name(first)?),
            value: name(second)?,
        }
    } else {
        RangeDeclaration {
            key: None,
            value: name(first)?,
        }
    };
    Ok((Some(declaration), tail))
}

fn declaration_prefix(input: &str) -> Option<(&str, &str)> {
    if !input.starts_with('$') {
        return None;
    }
    let end = input.find(|c: char| {
        !c.is_ascii_alphanumeric() && !matches!(c, '$' | '_' | ',') && !is_template_space(c)
    })?;
    Some((&input[..end], input[end..].strip_prefix(":=")?))
}

/// Strips a leading `$`, which every Go template variable name carries.
fn strip_dollar<'a>(name: &'a str, action: &str) -> Result<&'a str, Error> {
    name.strip_prefix('$')
        .map(str::trim)
        .ok_or_else(|| Error::UnsupportedAction(action.to_owned()))
}

fn parse_block(
    lexemes: &[Lexeme],
    position: &mut usize,
    templates: &mut BTreeMap<String, Vec<Part>>,
    state: &ParseState<'_>,
    depth: usize,
) -> Result<(Vec<Part>, Vec<Part>), Error> {
    let (body, control) = parse_parts(lexemes, position, true, templates, state, depth)?;
    if control == Some("end") {
        return Ok((body, Vec::new()));
    }
    if control == Some("else") {
        let (empty, end) = parse_parts(lexemes, position, true, templates, state, depth)?;
        if end == Some("end") {
            return Ok((body, empty));
        }
    }
    Err(Error::UnexpectedControl("missing end".into()))
}

fn validate_named_template_graph(
    templates: &BTreeMap<String, Vec<Part>>,
    state: &ParseState<'_>,
) -> Result<(), Error> {
    let mut graph = BTreeMap::new();
    for (name, parts) in templates {
        state.check_cancelled()?;
        let mut calls = Vec::new();
        collect_named_template_calls(parts, templates, &mut calls, state)?;
        graph.insert(name.as_str(), calls);
    }

    let mut states = BTreeMap::<&str, u8>::new();
    for start in graph.keys() {
        state.check_cancelled()?;
        if states.contains_key(start) {
            continue;
        }
        states.insert(*start, 1);
        let mut pending = vec![(*start, 0usize)];
        while let Some((name, next_target)) = pending.pop() {
            state.check_cancelled()?;
            let targets = graph
                .get(name)
                .expect("graph nodes are inserted before traversal");
            if next_target >= targets.len() {
                states.insert(name, 2);
                continue;
            }
            pending.push((name, next_target + 1));
            let target = targets[next_target];
            match states.get(target).copied() {
                Some(1) => return Err(Error::RecursiveTemplate(target.into())),
                Some(2) => {}
                Some(_) => unreachable!("template graph has an invalid state"),
                None => {
                    states.insert(target, 1);
                    pending.push((target, 0));
                }
            }
        }
    }
    Ok(())
}

fn collect_named_template_calls<'a>(
    parts: &'a [Part],
    definitions: &BTreeMap<String, Vec<Part>>,
    calls: &mut Vec<&'a str>,
    state: &ParseState<'_>,
) -> Result<(), Error> {
    for part in parts {
        state.check_cancelled()?;
        match part {
            Part::Template { name, .. } => {
                if definitions.contains_key(name) {
                    calls.push(name);
                }
            }
            Part::Conditional { truthy, falsy, .. } => {
                collect_named_template_calls(truthy, definitions, calls, state)?;
                collect_named_template_calls(falsy, definitions, calls, state)?;
            }
            Part::Range { body, empty, .. } | Part::With { body, empty, .. } => {
                collect_named_template_calls(body, definitions, calls, state)?;
                collect_named_template_calls(empty, definitions, calls, state)?;
            }
            Part::Text(_) | Part::Expression(_) | Part::Assignment { .. } => {}
        }
    }
    Ok(())
}

fn find_pair(input: &str, pair: &str, state: &ParseState<'_>) -> Result<Option<usize>, Error> {
    if state.is_cancelled.is_none() {
        return Ok(input.find(pair));
    }
    for (index, window) in input.as_bytes().windows(2).enumerate() {
        state.poll_scan(index)?;
        if window == pair.as_bytes() {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

fn action_end(input: &str, state: &ParseState<'_>) -> Result<usize, Error> {
    let mut quote = None;
    let mut escaped = false;
    for (count, (index, character)) in input.char_indices().enumerate() {
        state.poll_scan(count)?;
        if let Some(active_quote) = quote {
            if active_quote == '`' {
                if character == '`' {
                    quote = None;
                }
            } else {
                if character == '\n' {
                    return Err(Error::InvalidQuotedString);
                }
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == active_quote {
                    quote = None;
                }
            }
            continue;
        }

        match character {
            '"' | '`' | '\'' => quote = Some(character),
            '}' if input[index..].starts_with("}}") => return Ok(index),
            _ => {}
        }
    }
    Err(Error::UnterminatedAction)
}

fn comment_end(input: &str, start: usize, state: &ParseState<'_>) -> Result<usize, Error> {
    let body_start = start + 2;
    let Some(relative_end) = find_pair(&input[body_start..], "*/", state)? else {
        return Err(Error::UnterminatedComment);
    };
    let after_comment = body_start + relative_end + 2;
    let rest = &input[after_comment..];
    let trim_right = rest.len() >= 2 && has_right_trim_marker(rest) && rest[2..].starts_with("}}");
    if !trim_right && !rest.starts_with("}}") {
        return Err(Error::UnterminatedComment);
    }

    let delimiter_start = after_comment + if trim_right { 2 } else { 0 };
    let mut end = delimiter_start + 2;
    if trim_right {
        let following = &input[end..];
        end += following.len() - trim_ascii_start(following).len();
    }
    Ok(end)
}

fn has_left_trim_marker(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 2 && bytes[0] == b'-' && is_template_space(char::from(bytes[1]))
}

fn has_right_trim_marker(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 2 && is_template_space(char::from(bytes[0])) && bytes[1] == b'-'
}

fn has_right_trim_suffix(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 2
        && is_template_space(char::from(bytes[bytes.len() - 2]))
        && bytes[bytes.len() - 1] == b'-'
}

fn is_template_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

fn trim_ascii(input: &str) -> &str {
    input.trim_matches(is_template_space)
}

fn trim_ascii_start(input: &str) -> &str {
    input.trim_start_matches(is_template_space)
}

fn parse_variable_name(input: &str) -> Result<String, Error> {
    if input.is_empty()
        || !input
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(Error::UnsupportedAction(format!("${input}")));
    }
    Ok(input.into())
}

fn parse_string_literal(token: &str) -> Result<String, Error> {
    if token.starts_with('\'') {
        return Err(Error::CharacterLiteral);
    }
    if token.starts_with('"') {
        if !token.ends_with('"') || token.len() < 2 {
            return Err(Error::InvalidQuotedString);
        }
        return decode_quoted_string(&token[1..token.len() - 1]).ok_or(Error::InvalidQuotedString);
    }
    if token.starts_with('`') {
        if !token.ends_with('`') || token.len() < 2 {
            return Err(Error::UnsupportedAction(token.into()));
        }
        return Ok(token[1..token.len() - 1].into());
    }
    Ok(token.into())
}

fn decode_quoted_string(input: &str) -> Option<String> {
    let mut output = Vec::new();
    let mut characters = input.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            if character == '\n' {
                return None;
            }
            let mut encoded = [0; 4];
            output.extend_from_slice(character.encode_utf8(&mut encoded).as_bytes());
            continue;
        }

        match characters.next()? {
            'a' => output.push(0x07),
            'b' => output.push(0x08),
            'f' => output.push(0x0c),
            'n' => output.push(b'\n'),
            'r' => output.push(b'\r'),
            't' => output.push(b'\t'),
            'v' => output.push(0x0b),
            '\\' => output.push(b'\\'),
            '"' => output.push(b'"'),
            'x' => output.push(u8::try_from(read_radix_escape(&mut characters, 2, 16)?).ok()?),
            'u' => append_unicode_escape(&mut output, &mut characters, 4)?,
            'U' => append_unicode_escape(&mut output, &mut characters, 8)?,
            first @ '0'..='7' => {
                let mut value = u32::from(first as u8 - b'0');
                for _ in 0..2 {
                    let digit = characters.next()?;
                    if !matches!(digit, '0'..='7') {
                        return None;
                    }
                    value = value * 8 + u32::from(digit as u8 - b'0');
                }
                if value > u32::from(u8::MAX) {
                    return None;
                }
                output.push(u8::try_from(value).ok()?);
            }
            _ => return None,
        }
    }
    String::from_utf8(output).ok()
}

fn read_radix_escape(
    characters: &mut std::str::Chars<'_>,
    count: usize,
    radix: u32,
) -> Option<u32> {
    let mut value = 0;
    for _ in 0..count {
        let character = characters.next()?;
        let digit = character
            .to_digit(radix)
            .filter(|_| character.is_ascii_hexdigit())?;
        value = value * radix + digit;
    }
    Some(value)
}

fn append_unicode_escape(
    output: &mut Vec<u8>,
    characters: &mut std::str::Chars<'_>,
    count: usize,
) -> Option<()> {
    let value = read_radix_escape(characters, count, 16)?;
    let character = char::from_u32(value)?;
    let mut encoded = [0; 4];
    output.extend_from_slice(character.encode_utf8(&mut encoded).as_bytes());
    Some(())
}

fn trim_trailing_whitespace_lexeme(lexemes: &mut [Lexeme]) {
    if let Some(Lexeme::Text(text)) = lexemes.last_mut() {
        let trimmed_len = text.trim_end_matches(is_template_space).len();
        text.truncate(trimmed_len);
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, FuncMap, MissingValueBehavior, RenderOptions, Template, Value};
    use std::collections::BTreeMap;

    // Hot-path regression: check buffer reuse rather than a wall-clock deadline.
    #[test]
    fn repeated_left_trim_comments_do_not_copy_retained_text() {
        use super::{Lexeme, trim_trailing_whitespace_lexeme};

        let body = "é".repeat(128 * 1024);
        let mut text = body.clone();
        text.push_str(" \t\r\n");
        let buffer = text.as_ptr();
        let mut lexemes = [Lexeme::Text(text)];
        for _ in 0..2 {
            trim_trailing_whitespace_lexeme(&mut lexemes);
            let Lexeme::Text(text) = &lexemes[0] else {
                unreachable!();
            };
            assert_eq!(text.as_ptr(), buffer, "trim must reuse the buffer");
            assert_eq!(text.len(), body.len());
        }

        let source = format!("{body} \n{}", "{{- /* ignored */}}".repeat(16_384));
        assert_eq!(
            Template::parse(&source)
                .unwrap()
                .render_typed(&BTreeMap::new())
                .unwrap(),
            body
        );
    }

    #[test]
    fn renders_dot_paths_comments_and_whitespace_trimming() {
        let template = Template::parse("hello {{- .env.NAME -}} {{/* ignored */}}!").unwrap();
        let values = BTreeMap::from([("env.NAME".into(), "acme".into())]);
        assert_eq!(template.render(&values).unwrap(), "helloacme!");
    }

    #[test]
    fn reports_missing_values_without_substitution() {
        let template = Template::parse("{{ .env.MISSING }}").unwrap();
        assert!(template.render(&BTreeMap::new()).is_err());
    }

    /// `Null` only forgives a value a helper can stand in for.
    ///
    /// `{{ .env.MISSING.DATABASE }}` has no value to walk into and no helper to
    /// receive one, so forgiving it would turn a typo into a silently empty
    /// field — the failure mode `Error` exists to prevent.
    #[test]
    fn null_does_not_forgive_walking_through_a_missing_value() {
        let template = Template::parse("{{ .env.MISSING.DATABASE }}").expect("parses");
        let lenient = RenderOptions {
            missing_value: MissingValueBehavior::Null,
            ..RenderOptions::default()
        };
        assert!(
            template
                .render_with_options(&BTreeMap::new(), lenient)
                .is_err(),
            "walking through a value that does not exist is a mistake either way"
        );
    }

    /// A name the caller's map does not hold is reported, never rendered as an
    /// empty value.
    ///
    /// This is what the parity suite relies on to mean anything: a suite where an
    /// unknown function silently rendered nothing would pass by not trying.
    #[test]
    fn an_unknown_function_is_reported_rather_than_rendered() {
        let error = Template::parse("{{ notAHelper \"x\" }}")
            .unwrap()
            .render(&BTreeMap::new())
            .expect_err("an unknown function must not render");
        assert_eq!(error, Error::UnknownFunction("notAHelper".to_owned()));
    }

    /// The language's own builtins need no function map at all.
    #[test]
    fn the_builtins_need_no_function_map() {
        let template = Template::parse(r#"{{ len "abc" }}|{{ index "abc" 0 }}"#).unwrap();
        assert_eq!(template.render(&BTreeMap::new()).unwrap(), "3|97");
    }

    /// A registered function receives the evaluated arguments, with a piped value
    /// appended as the last one.
    #[test]
    fn a_registered_function_receives_the_evaluated_arguments() {
        let functions = FuncMap::new().with("add-all", |arguments: &[Value]| {
            Ok(Value::Int(arguments.iter().filter_map(Value::as_i64).sum()))
        });
        let template = Template::parse("{{ add-all 1 2 3 }}|{{ 4 | add-all }}")
            .expect("parses")
            .with_funcs(functions);
        assert_eq!(template.render(&BTreeMap::new()).expect("renders"), "6|4");
    }

    /// A function that refuses stops the render and its own message is what the
    /// caller sees.
    #[test]
    fn a_function_that_refuses_stops_the_render() {
        let functions = FuncMap::new().with("refuse", |_: &[Value]| {
            Err(Error::Function {
                name: "refuse".to_owned(),
                message: "not today".to_owned(),
            })
        });
        let error = Template::parse("{{ refuse }}")
            .expect("parses")
            .with_funcs(functions)
            .render(&BTreeMap::new())
            .expect_err("the function refused");
        assert_eq!(
            error.to_string(),
            "template function refuse failed: not today"
        );
    }

    #[test]
    fn renders_typed_nested_paths_with_range_and_with_dot_scoping() {
        let template = Template::parse(
            "{{ range .services }}{{ with .meta }}{{ .name }}={{ .port }};{{ end }}{{ else }}empty{{ end }}",
        )
        .unwrap();
        let values = BTreeMap::from([(
            "services".into(),
            Value::List(vec![
                Value::Map(BTreeMap::from([(
                    "meta".into(),
                    Value::Map(BTreeMap::from([
                        ("name".into(), Value::String("api".into())),
                        ("port".into(), Value::String("8080".into())),
                    ])),
                )])),
                Value::Map(BTreeMap::from([(
                    "meta".into(),
                    Value::Map(BTreeMap::from([
                        ("name".into(), Value::String("web".into())),
                        ("port".into(), Value::String("3000".into())),
                    ])),
                )])),
            ]),
        )]);
        assert_eq!(
            template.render_typed(&values).unwrap(),
            "api=8080;web=3000;"
        );
    }

    #[test]
    fn preserves_outer_dot_for_empty_with_and_range() {
        let template = Template::parse(
            "{{ with .missing }}bad{{ else }}{{ .name }}{{ end }}:{{ range .items }}bad{{ else }}{{ .name }}{{ end }}",
        )
        .unwrap();
        let values = BTreeMap::from([
            ("name".into(), Value::String("acme".into())),
            ("missing".into(), Value::String(String::new())),
            ("items".into(), Value::List(Vec::new())),
        ]);
        assert_eq!(template.render_typed(&values).unwrap(), "acme:acme");
    }

    #[test]
    fn ranges_maps_in_key_order() {
        let template = Template::parse("{{ range .labels }}{{ . }};{{ end }}").unwrap();
        let values = BTreeMap::from([(
            "labels".into(),
            Value::Map(BTreeMap::from([
                ("b".into(), Value::String("second".into())),
                ("a".into(), Value::String("first".into())),
            ])),
        )]);
        assert_eq!(template.render_typed(&values).unwrap(), "first;second;");
    }

    #[test]
    fn supports_variables_and_root_scope_across_dot_changes() {
        let template = Template::parse(
            "{{ $prefix := .prefix }}{{ range .items }}{{ $prefix }}{{ . }}={{ $.suffix }};{{ end }}",
        )
        .unwrap();
        let values = BTreeMap::from([
            ("prefix".into(), Value::String("item-".into())),
            ("suffix".into(), Value::String("ok".into())),
            (
                "items".into(),
                Value::List(vec![Value::String("a".into()), Value::String("b".into())]),
            ),
        ]);
        assert_eq!(
            template.render_typed(&values).unwrap(),
            "item-a=ok;item-b=ok;"
        );
    }

    #[test]
    fn requires_spaced_trim_markers_and_trims_only_ascii_whitespace() {
        let template = Template::parse("a \t\n{{- .value -}}\r\n\tb").unwrap();
        let values = BTreeMap::from([("value".into(), "x".into())]);
        assert_eq!(template.render(&values).unwrap(), "axb");

        let unicode = Template::parse("a\u{00a0}{{- .value}}\u{00a0}b").unwrap();
        assert_eq!(unicode.render(&values).unwrap(), "a\u{00a0}x\u{00a0}b");

        assert!(Template::parse("a{{-.value}}b").is_err());
        assert!(Template::parse("a{{ .value-}}b").is_err());
    }

    #[test]
    fn validates_comment_closure_before_discarding_comments() {
        let template = Template::parse("a{{/* comment }} still */}}b").unwrap();
        assert_eq!(template.render(&BTreeMap::new()).unwrap(), "ab");

        for source in [
            "{{/* unterminated }}",
            "{{/* comment */ }}",
            "{{/* comment */",
            "{{}}",
            "{{   }}",
            "{{ | .value }}",
            "{{ .value | }}",
        ] {
            assert!(Template::parse(source).is_err(), "accepted {source:?}");
        }
    }

    #[test]
    fn rejects_character_literals_and_raw_newlines_in_quoted_strings() {
        for source in [
            "{{ 'x' }}",
            "{{ default 'x' .value }}",
            "{{ \"line\nbreak\" }}",
        ] {
            assert!(Template::parse(source).is_err(), "accepted {source:?}");
        }
    }

    #[test]
    fn renders_named_templates_with_nested_calls() {
        let template = Template::parse(
            "{{ define \"line\" }}{{ .name }}{{ end }}{{ define \"list\" }}{{ range . }}{{ template \"line\" . }};{{ end }}{{ end }}{{ template \"list\" .items }}",
        )
        .unwrap();
        let values = BTreeMap::from([(
            "items".into(),
            Value::List(vec![
                Value::Map(BTreeMap::from([(
                    "name".into(),
                    Value::String("api".into()),
                )])),
                Value::Map(BTreeMap::from([(
                    "name".into(),
                    Value::String("web".into()),
                )])),
            ]),
        )]);
        assert_eq!(template.render_typed(&values).unwrap(), "api;web;");
    }
}
