# neotales-sprig

Call Sprig-compatible helpers directly on typed Rust values.

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-gotmpl)

[![Crates.io](https://img.shields.io/crates/v/neotales-sprig)](https://crates.io/crates/neotales-sprig)
[![Documentation](https://docs.rs/neotales-sprig/badge.svg)](https://docs.rs/neotales-sprig)
[![CI](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-gotmpl/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-sprig
```

## What you can do 🔧

**Compose typed helpers.** `call` takes a helper name and a slice of `Value`.
Lists and dictionaries stay typed until you render them.

```rust
use neotales_sprig::{Error, Value, call};

fn main() -> Result<(), Error> {
    assert_eq!(call("upper", &[Value::String("acme".into())])?.render(), "ACME");

    let list = call("list", &[Value::Int(2), Value::Int(3)])?;
    assert_eq!(call("join", &[Value::String("-".into()), list])?.render(), "2-3");

    let settings = call("dict", &[Value::String("replicas".into()), Value::Int(3)])?;
    assert_eq!(call("get", &[settings, Value::String("replicas".into())])?, Value::Int(3));
    Ok(())
}
```

**Supply a fallback.** `default` requires a fallback, takes an optional value
and ignores later arguments. Null, false, numeric zeros and empty strings,
lists and maps are falsy. The non-empty string `"false"` is truthy.

```rust
use neotales_sprig::{Value, call};

let fallback = Value::String("local".into());
assert_eq!(call("default", std::slice::from_ref(&fallback))?, fallback);
assert_eq!(call("default", &[fallback.clone(), Value::Int(0)])?, fallback);
assert_eq!(call("default", &[fallback, Value::String("false".into())])?.render(), "false");
# Ok::<(), neotales_sprig::Error>(())
```

**Inject the environment and UTC clock.** No helper reads the host clock or
environment. Without a snapshot, `now` and `ago` return `Error::MissingClock`.

```rust
use std::collections::BTreeMap;
use neotales_sprig::{Context, Error, Value, call, call_with};

let env = BTreeMap::from([("REGION".into(), "local".into())]);
let context = Context::with_environment(&env).with_utc_timestamp(60, 0);
let expanded = call_with("expandenv", &[Value::String("region=$REGION".into())], &context)?;
assert_eq!(expanded.render(), "region=local");
assert_eq!(call_with("now", &[], &context)?.render(), "1970-01-01T00:01:00.0000000+00:00");
let epoch = Value::String("1970-01-01T00:00:00Z".into());
assert_eq!(call_with("ago", &[epoch], &context)?.render(), "1m0s");
assert_eq!(call("now", &[]), Err(Error::MissingClock));
# Ok::<(), Error>(())
```

**Choose your helpers.** `group_names` lists one group. `hermetic_names`
excludes 11 registered names: four helpers needing context and seven date
names kept out to match the reference's hermetic inventory.

```rust
use neotales_sprig::{FunctionGroup, group_names, helper_names, hermetic_names};

assert!(group_names(FunctionGroup::Strings).contains(&"upper"));
assert!(!hermetic_names().contains(&"now"));
assert_eq!(helper_names().len() - hermetic_names().len(), 11);
```

Use [neotales-gotmpl-sprig](https://github.com/neotales/rs-gotmpl/tree/dev/gotmpl-sprig)
to register these helpers in Go-style templates. This crate implements a Sprig
subset: `regexReplaceAll` takes pattern, **replacement**, subject, rather than
Masterminds Sprig's pattern, subject, replacement. `len` is a local reflection
helper and `required` is a one-argument alias for `fail`.

## Licence

[MIT](https://github.com/neotales/rs-gotmpl/blob/dev/LICENSE.md)
