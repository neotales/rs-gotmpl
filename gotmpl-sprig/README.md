# neotales-gotmpl-sprig

Converts values and registers Sprig helpers in `neotales-gotmpl`.

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-gotmpl)

[![Crates.io](https://img.shields.io/crates/v/neotales-gotmpl-sprig)](https://crates.io/crates/neotales-gotmpl-sprig)
[![Documentation](https://docs.rs/neotales-gotmpl-sprig/badge.svg)](https://docs.rs/neotales-gotmpl-sprig)
[![CI](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-gotmpl@0.1.0 neotales-gotmpl-sprig@0.1.0 neotales-sprig@0.1.0
```

## What you can do 🔧

**Render deployment labels with Sprig.** Start with `register_hermetic` if you
do not need environment or clock helpers. Use `register_group` if you only need
one category. The bridge preserves `Int`, `Uint`, and `Float` when it converts typed values.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, FuncMap, Template, Value};
use neotales_gotmpl_sprig::register_hermetic;

fn main() -> Result<(), Error> {
    let mut functions = FuncMap::new();
    register_hermetic(&mut functions);
    let template = Template::parse(r#"app: {{ .name | upper | quote }}; id: {{ .id | toJson }}"#)?
        .with_funcs(functions);
    let values = BTreeMap::from([
        ("name".into(), Value::String("acme".into())),
        ("id".into(), Value::Uint(u64::MAX)),
    ]);
    assert_eq!(template.render_typed(&values)?, "app: \"ACME\"; id: 18446744073709551615");
    Ok(())
}
```

**Capture an environment and a clock snapshot.** The `_with_context` registration
functions take ownership of the context. Pass only the entries templates may read.
The snapshot is fixed for every render using that map.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, FuncMap, Template};
use neotales_gotmpl_sprig::{Context, register_all_with_context};
use neotales_sprig::Limits;

let mut limits = Limits::new();
limits.max_bytes = 4096;
let context = Context::new()
    .with_env(BTreeMap::from([("REGION".into(), "eu-west".into())]))
    .with_utc_timestamp(60, 0)
    .with_limits(limits);
let mut functions = FuncMap::new();
register_all_with_context(&mut functions, context);
let template = Template::parse(r#"{{ env "REGION" }} @ {{ now | date "2006-01-02" }} ({{ ago 0 }})"#)?
    .with_funcs(functions);
assert_eq!(template.render_typed(&BTreeMap::new())?, "eu-west @ 1970-01-01 (1m0s)");
# Ok::<(), Error>(())
```

Use `neotales_gotmpl_sprig::call` or `call_with` to invoke one helper directly,
without registering it in a `FuncMap`. Both wrap Sprig errors, including
`MissingClock`, as `neotales_gotmpl::Error::Function`. `to_sprig_value` and
`from_sprig_value` return `BridgeError` for unsupported variants or conversion
limits. The bridge does not read host state.

| Area | 0.1.0 behavior |
| --- | --- |
| `regexReplaceAll` | Takes pattern, replacement, subject. Masterminds Sprig takes pattern, subject, replacement. |
| Built-in names | Registered Sprig helpers override engine built-ins with the same name, including `len`. |

See the [engine README](https://github.com/neotales/rs-gotmpl/blob/dev/gotmpl/README.md)
and [Sprig README](https://github.com/neotales/rs-gotmpl/blob/dev/sprig/README.md)
for the supported Go syntax and helper behavior.

## Licence

[MIT](https://github.com/neotales/rs-gotmpl/blob/dev/LICENSE.md) · [x0craft](https://github.com/x0craft)
