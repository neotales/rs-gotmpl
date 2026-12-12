# Changelog

## 0.1.0

### Added

- Publish `neotales-gotmpl-sprig` in lockstep with the two dependency-free core crates.
- Add core comparisons and short-circuiting `and` and `or`. Registered functions
  override built-ins, including the logical operators.
- Add explicit UTC clock snapshots and helper limits to Sprig `Context`.
- Bound live owned template values separately from rendered output, including
  helper results that are never printed.

### Migration from 0.0.0-alpha.2

- Replace `Value::Number(f64)` with `Value::Int(i64)` or `Value::Uint(u64)` for
  integers and `Value::Float(f64)` for floating-point values. In both core
  crates, replace `Value::as_number` with `Value::as_f64`. It is lossy;
  the checked `as_i64` and `as_u64` accessors reject
  fractional or out-of-range numbers.
- Add a fallback arm to external matches on non-exhaustive enums. Build engine
  options with `ParseOptions::new()` or `RenderOptions::new()` and their setters.
  Pass the options by value, not by reference, to `Template::parse_with_options`,
  `parse_with_cancellation`, `render_with_options`, and `render_typed_with_options`.
  Replace `Template::parse_with_options_and_cancellation(source, &options, check)`
  with `Template::parse_with_cancellation(source, options, check)`.
  Replace `parse_with_limits`, `render_with_limits`, and `render_typed_with_limits`
  with `parse_with_options`, `render_with_options`, and `render_typed_with_options`,
  respectively. Use `Error::function` to construct a callback error.
- Use `neotales-gotmpl-sprig` instead of copying the private adapter. Supply a clock
  to `now` and `ago` and an environment map to `env` and `expandenv`.
- Range operands must be lists, maps, or null. List indices are integers.

Grouped pipelines compile once. Rendering borrows typed inputs, and Sprig applies
limits to regex, JSON, string expansion, and collection operations. See the
[engine](gotmpl/README.md), [helper](sprig/README.md), and [bridge](gotmpl-sprig/README.md)
READMEs for compatibility details.
