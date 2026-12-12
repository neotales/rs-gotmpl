# neotales-gotmpl

Parses and renders a Go `text/template` subset with typed values and resource limits.

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-gotmpl)

[![Crates.io](https://img.shields.io/crates/v/neotales-gotmpl)](https://crates.io/crates/neotales-gotmpl)
[![Documentation](https://docs.rs/neotales-gotmpl/badge.svg)](https://docs.rs/neotales-gotmpl)
[![CI](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-gotmpl
```

## What you can do 🔧

**Render typed deployment settings.** Parse once and render against a borrowed map.
`Value::Int` and `Value::Uint` keep all 64 bits. The function receives the piped value
as its last argument.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, FuncMap, RenderOptions, Template, Value};

fn main() -> Result<(), Error> {
    let mut functions = FuncMap::new();
    functions.register("image", |args| match args {
        [Value::String(tag)] => Ok(Value::String(format!("example/api:{tag}"))),
        _ => Err(Error::function("image", "expected an image tag")),
    });

    let template = Template::parse("image: {{ .tag | image }}\nreplicas: {{ .replicas }}\n")?
        .with_funcs(functions);
    let values = BTreeMap::from([
        ("tag".into(), Value::String("v1.2.3".into())),
        ("replicas".into(), Value::Int(3)),
    ]);
    let options = RenderOptions::new()
        .with_max_output_length(128)
        .with_max_node_evaluations(100);
    assert_eq!(
        template.render_typed_with_options(&values, options)?,
        "image: example/api:v1.2.3\nreplicas: 3\n"
    );
    assert!(matches!(
        template.render_typed_with_options(&values, options.with_max_output_length(4)),
        Err(Error::ResourceLimitExceeded)
    ));
    Ok(())
}
```

**Choose how to handle missing fields.** Strict lookup is the default. `Null` lets
a final missing field reach a fallback helper. It does not forgive a missing parent
or a missing map key passed to `index`.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, MissingValueBehavior, RenderOptions, Template};

let template = Template::parse(r#"{{ or .region "local" }}"#)?;
let values = BTreeMap::new();
assert!(matches!(template.render_typed(&values), Err(Error::MissingValue(_))));
let options = RenderOptions::new().with_missing_value(MissingValueBehavior::Null);
assert_eq!(template.render_typed_with_options(&values, options)?, "local");
# Ok::<(), Error>(())
```

**Choose the functions a template can call.** The engine includes `len`, `index`,
`eq`, `ne`, `lt`, `le`, `gt`, `ge`, `not`, `and`, and `or`. The logical built-ins
short-circuit and return an operand. `eq` compares its first operand with each
remaining operand until one matches.

```rust
use std::collections::BTreeMap;
use neotales_gotmpl::{Error, Template};

let template = Template::parse(concat!(
    r#"{{ eq "stage" "dev" "stage" }}|{{ ge 3 2 }}"#,
    r#"|{{ and false (index "x" 2) }}|{{ or "ready" (index "x" 2) }}"#,
))?;
assert_eq!(template.render_typed(&BTreeMap::new())?, "true|true|false|ready");
# Ok::<(), Error>(())
```

Registered functions override built-ins. A registered `and` or `or` evaluates
all arguments like any other callback. `with_funcs` replaces the entire map.
See the [Sprig bridge README](https://github.com/neotales/rs-gotmpl/blob/dev/gotmpl-sprig/README.md)
to register a helper set.

**Bound evaluation.** `ParseOptions` caps source bytes and nesting. `RenderOptions`
caps output bytes, estimated live owned value bytes, iterations, calls, template
expansions, evaluations, and depth. The live value budget counts unprinted helper
results while they are held by the engine. It does not count borrowed input or
allocations made inside callbacks before they return. Cancellation is cooperative.
Host callbacks must manage their own work, allocation, and side effects. The
engine performs no I/O and does not escape output for HTML.

| Area | 0.1.0 behavior |
| --- | --- |
| Pipelines and scope | Grouped pipelines, `$` and `:=`, `if`, `with`, list/map `range`, `define`, and `template` with explicit data. Maps iterate by sorted key. |
| Compared with Go | Mixed integer/float comparisons use exact integer ordering. Whole decimal floats retain `.0` when printed. String `index` returns a byte; missing map keys error. |
| Deferred to 0.2.0 | Custom delimiters, full Go `missingkey` modes, `else if`/`else with`, reassignment, integer ranges, `break`/`continue`, `block`, rune literals, `print`/`printf`/`println`, `call`, and escaping functions. |

## Licence

[MIT](https://github.com/neotales/rs-gotmpl/blob/dev/LICENSE.md) · [x0craft](https://github.com/x0craft)
