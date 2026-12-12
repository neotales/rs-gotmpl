//! Pipeline AST and a single-pass, quote-aware expression parser.

use std::borrow::Cow;

use crate::{
    Error, ParseState, Part, Value, is_template_space, parse_string_literal, parse_variable_name,
};

#[derive(Clone)]
pub(super) struct Expression {
    pub stages: Vec<Invocation>,
}

#[derive(Clone)]
pub(super) struct Invocation {
    pub head: Head,
    pub arguments: Vec<Argument>,
}

#[derive(Clone)]
pub(super) enum Head {
    Name(String),
    Value(Argument),
}

#[derive(Clone)]
pub(super) enum Argument {
    Path(String),
    Variable {
        name: String,
        path: String,
    },
    Literal(Value),
    Group {
        expression: Box<Expression>,
        path: String,
    },
}

impl Argument {
    fn potentially_callable(&self) -> bool {
        match self {
            Self::Literal(_) => false,
            Self::Group { path, .. } => !path.is_empty(),
            Self::Path(_) | Self::Variable { .. } => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Open,
    Close,
    Pipe,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
}

fn tokens<'a>(input: &'a str, state: &ParseState<'_>) -> Result<Vec<Token<'a>>, Error> {
    let mut tokens = Vec::new();
    let mut chars = input.char_indices().enumerate().peekable();
    while let Some((index, (start, first))) = chars.next() {
        state.poll_scan(index)?;
        let kind = match first {
            c if is_template_space(c) => continue,
            c if c.is_whitespace() => return Err(Error::UnsupportedAction(input.into())),
            '(' => Kind::Open,
            ')' => Kind::Close,
            '|' => Kind::Pipe,
            '\'' => return Err(Error::CharacterLiteral),
            '"' | '`' => {
                let mut closed = false;
                let mut escaped = false;
                for (index, (_, c)) in chars.by_ref() {
                    state.poll_scan(index)?;
                    if first == '"' && c == '\n' {
                        return Err(Error::InvalidQuotedString);
                    }
                    if escaped {
                        escaped = false;
                    } else if first == '"' && c == '\\' {
                        escaped = true;
                    } else if c == first {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(Error::InvalidQuotedString);
                }
                Kind::Quoted
            }
            _ => {
                while let Some((index, (_, c))) = chars.peek().copied() {
                    state.poll_scan(index)?;
                    if c.is_whitespace() || matches!(c, '(' | ')' | '|' | '\'' | '"' | '`') {
                        break;
                    }
                    chars.next();
                }
                Kind::Word
            }
        };
        let end = chars.peek().map_or(input.len(), |(_, (offset, _))| *offset);
        tokens.push(Token {
            kind,
            text: &input[start..end],
            start,
        });
    }
    Ok(tokens)
}

pub(super) fn parse_expression(
    input: &str,
    state: &ParseState<'_>,
    depth: usize,
) -> Result<Expression, Error> {
    let mut parser = Parser::new(input, state)?;
    parser.finish(depth)
}

struct Parser<'source, 'options> {
    source: &'source str,
    tokens: std::vec::IntoIter<Token<'source>>,
    state: &'options ParseState<'options>,
}

impl<'source, 'options> Parser<'source, 'options> {
    fn new(input: &'source str, state: &'options ParseState<'options>) -> Result<Self, Error> {
        Ok(Self {
            source: input,
            tokens: tokens(input, state)?.into_iter(),
            state,
        })
    }

    fn peek(&self) -> Option<Token<'source>> {
        self.tokens.as_slice().first().copied()
    }

    fn unsupported(&self) -> Error {
        Error::UnsupportedAction(self.source.into())
    }

    fn finish(&mut self, depth: usize) -> Result<Expression, Error> {
        let expression = self.expression(depth)?;
        if self.peek().is_some() {
            return Err(self.unsupported());
        }
        Ok(expression)
    }

    fn expression(&mut self, depth: usize) -> Result<Expression, Error> {
        self.state.check_nesting(depth)?;
        let mut stages = vec![self.invocation(depth, false)?];
        while self.peek().is_some_and(|token| token.kind == Kind::Pipe) {
            self.tokens.next();
            stages.push(self.invocation(depth, true)?);
        }
        Ok(Expression { stages })
    }

    fn invocation(&mut self, depth: usize, piped: bool) -> Result<Invocation, Error> {
        self.state.check_cancelled()?;
        let token = self.peek().ok_or(Error::EmptyAction)?;
        if matches!(token.kind, Kind::Pipe | Kind::Close) {
            return Err(Error::EmptyAction);
        }
        if token.kind == Kind::Word && token.text == "nil" {
            return Err(Error::UnsupportedAction("nil is not a command".into()));
        }
        let head = if token.kind == Kind::Word
            && !token.text.starts_with(['.', '$'])
            && !starts_number(token.text)
            && !matches!(token.text, "true" | "false")
        {
            self.tokens.next();
            Head::Name(token.text.into())
        } else {
            Head::Value(self.argument(depth)?)
        };
        let mut arguments = Vec::new();
        while self
            .peek()
            .is_some_and(|token| !matches!(token.kind, Kind::Pipe | Kind::Close))
        {
            arguments.push(self.argument(depth)?);
        }
        if (piped || !arguments.is_empty())
            && matches!(&head, Head::Value(arg) if !arg.potentially_callable())
        {
            return Err(self.unsupported());
        }
        Ok(Invocation { head, arguments })
    }

    fn argument(&mut self, depth: usize) -> Result<Argument, Error> {
        self.state.check_cancelled()?;
        let token = self.tokens.next().ok_or(Error::EmptyAction)?;
        match token.kind {
            Kind::Open => {
                let expression = self.expression(depth + 1)?;
                let end = self
                    .tokens
                    .next()
                    .filter(|token| token.kind == Kind::Close)
                    .ok_or_else(|| self.unsupported())?;
                let path = self.peek().filter(|token| {
                    token.kind == Kind::Word
                        && token.start == end.start + 1
                        && token.text.starts_with('.')
                });
                let path = if let Some(path) = path {
                    self.tokens.next();
                    nonempty_path(&path.text[1..])?.into()
                } else {
                    String::new()
                };
                Ok(Argument::Group {
                    expression: Box::new(expression),
                    path,
                })
            }
            Kind::Quoted => Ok(Argument::Literal(Value::String(parse_string_literal(
                token.text,
            )?))),
            Kind::Word => parse_word(token.text),
            Kind::Close | Kind::Pipe => Err(self.unsupported()),
        }
    }
}

fn nonempty_path(path: &str) -> Result<&str, Error> {
    if path.split('.').any(str::is_empty) {
        return Err(Error::UnsupportedAction("empty path segment".into()));
    }
    Ok(path)
}

fn parse_word(word: &str) -> Result<Argument, Error> {
    if starts_number(word) {
        return Ok(Argument::Literal(number(word)?));
    }
    if let Some(path) = word.strip_prefix('.') {
        let path = if path.is_empty() {
            path
        } else {
            nonempty_path(path)?
        };
        return Ok(Argument::Path(path.into()));
    }
    if let Some(variable) = word.strip_prefix('$') {
        let (name, path) = match variable.split_once('.') {
            Some((name, path)) => (name, nonempty_path(path)?),
            None => (variable, ""),
        };
        return Ok(Argument::Variable {
            name: if name.is_empty() {
                String::new()
            } else {
                parse_variable_name(name)?
            },
            path: path.into(),
        });
    }
    Ok(Argument::Literal(match word {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "nil" => Value::Null,
        _ => Value::String(word.into()),
    }))
}

pub(super) fn starts_number(token: &str) -> bool {
    let unsigned = token.strip_prefix(['-', '+']).unwrap_or(token);
    let digits = unsigned.strip_prefix('.').unwrap_or(unsigned);
    digits.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

fn number(token: &str) -> Result<Value, Error> {
    let invalid = || Error::UnsupportedAction("invalid or out-of-range numeric literal".into());
    let cleaned = if token.contains('_') {
        Cow::Owned(token.replace('_', ""))
    } else {
        Cow::Borrowed(token)
    };
    let digits = cleaned.strip_prefix(['-', '+']).unwrap_or(&cleaned);
    let (digits, radix) = if let Some(rest) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (rest, 16)
    } else if let Some(rest) = digits
        .strip_prefix("0o")
        .or_else(|| digits.strip_prefix("0O"))
    {
        (rest, 8)
    } else if let Some(rest) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (rest, 2)
    } else if digits.contains(['.', 'e', 'E']) {
        return cleaned
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(Value::Float)
            .ok_or_else(invalid);
    } else if digits.len() > 1
        && digits.starts_with('0')
        && digits.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        (digits, 8)
    } else {
        (digits, 10)
    };
    let magnitude = u64::from_str_radix(digits, radix).map_err(|_| invalid())?;
    if cleaned.starts_with('-') {
        i64::try_from(-i128::from(magnitude))
            .map(Value::Int)
            .map_err(|_| invalid())
    } else {
        Ok(i64::try_from(magnitude).map_or(Value::Uint(magnitude), Value::Int))
    }
}

pub(super) fn parse_definition_name(input: &str, state: &ParseState<'_>) -> Result<String, Error> {
    let names = tokens(input, state)?;
    match names.as_slice() {
        [name] if name.kind == Kind::Quoted => parse_string_literal(name.text),
        _ => Err(Error::UnsupportedAction(input.into())),
    }
}

pub(super) fn parse_template_invocation(
    input: &str,
    state: &ParseState<'_>,
    depth: usize,
) -> Result<Part, Error> {
    let mut parser = Parser::new(input, state)?;
    let name = parser
        .tokens
        .next()
        .filter(|n| n.kind == Kind::Quoted)
        .ok_or_else(|| parser.unsupported())?;
    let name = parse_string_literal(name.text)?;
    let value = parser.finish(depth)?;
    Ok(Part::Template { name, value })
}
