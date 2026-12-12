# neotales-gotmpl-sprig

Converts values and registers Sprig helpers in `neotales-gotmpl`.

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-gotmpl)

[![Crates.io](https://img.shields.io/crates/v/neotales-gotmpl-sprig)](https://crates.io/crates/neotales-gotmpl-sprig)
[![Documentation](https://docs.rs/neotales-gotmpl-sprig/badge.svg)](https://docs.rs/neotales-gotmpl-sprig)
[![CI](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-gotmpl@0.1.0 neotales-gotmpl-sprig@0.1.0
```

## What you can do 🔧

**Render deployment labels with Sprig.** Start with `register_hermetic` if you
do not need environment or clock helpers. Use `register_group` if you only need
one category. The bridge preserves `Int`, `Uint`, and `Float` when it converts typed values.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, FuncMap, Template, Value};
use neotales_gotmpl_sprig::register_hermetic;

let mut functions = FuncMap::new();
register_hermetic(&mut functions);
let template = Template::parse(r#"app: {{ .name | upper | quote }}; id: {{ .id | toJson }}"#)?
    .with_funcs(functions);
let values = BTreeMap::from([
    ("name".into(), Value::String("acme".into())),
    ("id".into(), Value::Uint(u64::MAX)),
]);
assert_eq!(template.render_typed(&values)?, "app: \"ACME\"; id: 18446744073709551615");
# Ok::<(), Error>(())
```

**Capture an environment and a clock snapshot.** The `_with_context` registration
functions take ownership of the context. Pass only the entries templates may read.
The snapshot is fixed for every render using that map.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, FuncMap, Template};
use neotales_gotmpl_sprig::{Context, register_all_with_context};

let context = Context::new()
    .with_env(BTreeMap::from([("REGION".into(), "eu-west".into())]))
    .with_utc_timestamp(0, 0);
let mut functions = FuncMap::new();
register_all_with_context(&mut functions, context);
let template = Template::parse(r#"{{ env "REGION" }} @ {{ now | date "2006-01-02" }}"#)?
    .with_funcs(functions);
assert_eq!(template.render_typed(&BTreeMap::new())?, "eu-west @ 1970-01-01");
# Ok::<(), Error>(())
```

Use `call` or `call_with` to invoke one helper. `to_sprig` and `from_sprig` return
typed conversion errors for unsupported variants or size and depth limits. The bridge
does not read host state. Consult the [engine
README](https://github.com/neotales/rs-gotmpl/blob/dev/gotmpl/README.md) and the
[Sprig README](https://github.com/neotales/rs-gotmpl/blob/dev/sprig/README.md) for
compatibility notes. Registered helpers override engine built-ins with the same name,
including Sprig's standalone `len`.

## Licence

[MIT](https://github.com/neotales/rs-gotmpl/blob/dev/LICENSE.md) · [x0craft](https://github.com/x0craft)
