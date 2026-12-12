# Changelog

## 0.1.0

### Added

- Publish `neotales-gotmpl-sprig` in lockstep with the two dependency-free core crates.
- Add core comparisons and short-circuiting `and` and `or`. Registered functions
  override built-ins, including the logical operators.
- Add explicit UTC clock snapshots and helper limits to Sprig `Context`.

### Migration from 0.0.0-alpha.2

- Replace `Value::Number(f64)` with `Value::Int(i64)` or `Value::Uint(u64)` for
  integers. Continue to use `Value::Float(f64)` for floating-point values.
  `Value::as_f64` is lossy; the checked `as_i64` and `as_u64` accessors reject
  fractional or out-of-range numbers.
- Add a fallback arm to external matches on non-exhaustive enums. Build engine
  options with `ParseOptions::new()` or `RenderOptions::new()` and their setters.
  Use `parse_with_options` and `render_typed_with_options` in place of the
  old `*_with_limits` aliases. Use `Error::function` to construct a callback error.
- Use `neotales-gotmpl-sprig` instead of copying the private adapter. Supply a clock
  to `now` and `ago` and an environment map to `env` and `expandenv`.
- Range operands must be lists, maps, or null. List indices are integers.

Grouped pipelines compile once. Rendering borrows typed inputs, and Sprig applies
limits to regex, JSON, string expansion, and collection operations. See the
[engine](gotmpl/README.md), [helper](sprig/README.md), and [bridge](gotmpl-sprig/README.md)
READMEs for compatibility details.
