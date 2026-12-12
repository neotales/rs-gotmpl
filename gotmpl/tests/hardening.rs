//! Tests for the resource limits and the escape hatches around them.
//!
//! These are the cases where a template is deliberately too large, too deep
//! or self-referential, and the parser or renderer has to refuse it rather
//! than allocate until the machine gives up.

// `missing_docs` is a workspace lint aimed at the published API. A test
// binary has no public API to document, so the lint firing here is noise
// rather than a finding. Scoped to this file, so an undocumented public
// item in the crate is still reported.
#![allow(missing_docs)]

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use neotales_gotmpl::{Error, FuncMap, ParseOptions, RenderOptions, Template, Value};

fn map(entries: impl IntoIterator<Item = (&'static str, Value)>) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect()
}

#[test]
fn rejects_duplicate_and_mutually_recursive_definitions() {
    assert_eq!(
        Template::parse("{{ define \"line\" }}one{{ end }}{{ define \"line\" }}two{{ end }}")
            .expect_err("a duplicate definition is refused"),
        Error::DuplicateTemplate("line".into())
    );
    assert_eq!(
        Template::parse(
            "{{ define \"a\" }}{{ template \"b\" . }}{{ end }}{{ define \"b\" }}{{ template \"a\" . }}{{ end }}"
        )
        .expect_err("a recursive definition is refused"),
        Error::RecursiveTemplate("a".into())
    );
}

#[test]
fn bounds_source_and_parse_nesting() {
    let source_error =
        Template::parse_with_options("hello", ParseOptions::default().with_max_source_length(4))
            .expect_err("source limit should be enforced");
    assert_eq!(source_error, Error::ResourceLimitExceeded);

    let depth_error = Template::parse_with_options(
        "{{ if true }}{{ if true }}{{ if true }}x{{ end }}{{ end }}{{ end }}",
        ParseOptions::default().with_max_nesting_depth(2),
    )
    .expect_err("parse nesting limit should be enforced");
    assert_eq!(depth_error, Error::ResourceLimitExceeded);
}

#[test]
fn bounds_output_iterations_and_function_calls() {
    let output = Template::parse("value={{ .value }}")
        .unwrap()
        .render_typed_with_options(
            &map([("value", Value::String("too long".into()))]),
            RenderOptions::default().with_max_output_length(8),
        )
        .expect_err("output limit should be enforced");
    assert_eq!(output, Error::ResourceLimitExceeded);

    let iterations = Template::parse("{{ range .items }}{{ . }}{{ end }}")
        .unwrap()
        .render_typed_with_options(
            &map([(
                "items",
                Value::List(vec![Value::String("a".into()), Value::String("b".into())]),
            )]),
            RenderOptions::default().with_max_iterations(1),
        );
    assert_eq!(iterations, Err(Error::ResourceLimitExceeded));

    let calls = Template::parse("{{ len .value }}{{ len .value }}")
        .unwrap()
        .render_typed_with_options(
            &map([("value", Value::String("x".into()))]),
            RenderOptions::default().with_max_function_calls(1),
        );
    assert_eq!(calls, Err(Error::ResourceLimitExceeded));

    let evaluations = Template::parse("{{ .items }}")
        .unwrap()
        .render_typed_with_options(
            &map([(
                "items",
                Value::List(vec![Value::String("a".into()), Value::String("b".into())]),
            )]),
            RenderOptions::default().with_max_node_evaluations(2),
        );
    assert_eq!(evaluations, Err(Error::ResourceLimitExceeded));
}

#[test]
fn bounds_acyclic_named_template_fanout() {
    let template = Template::parse(
        "{{ template \"root\" . }}{{ define \"root\" }}{{ template \"branch\" . }}{{ template \"branch\" . }}{{ end }}{{ define \"branch\" }}branch{{ end }}",
    )
    .unwrap();
    let result = template.render_typed_with_options(
        &BTreeMap::new(),
        RenderOptions::default().with_max_template_expansions(1),
    );
    assert_eq!(result, Err(Error::ResourceLimitExceeded));
}

#[test]
fn cancellation_is_observed_at_parse_and_render_boundaries() {
    let cancelled = || true;
    assert_eq!(
        Template::parse_with_cancellation("hello", ParseOptions::default(), &cancelled)
            .expect_err("a cancelled parse is refused"),
        Error::Cancelled
    );

    let template = Template::parse("hello").unwrap();
    let values = BTreeMap::new();
    let options = RenderOptions::default().with_cancellation(&cancelled);
    assert_eq!(
        template.render_typed_with_options(&values, options),
        Err(Error::Cancelled)
    );
}

#[test]
fn branch_variables_are_lexical_and_shadowing_is_restored() {
    let template = Template::parse(
        "{{ $value := \"outer\" }}{{ if .enabled }}{{ $value := \"if\" }}{{ $value }}{{ end }}|{{ $value }}|{{ with .child }}{{ $value := \"with\" }}{{ $value }}{{ end }}|{{ $value }}|{{ range .items }}{{ $value := \"range\" }}{{ $value }}{{ end }}|{{ $value }}",
    )
    .unwrap();
    let values = map([
        ("enabled", Value::Bool(true)),
        (
            "child",
            Value::Map(BTreeMap::from([(
                "name".into(),
                Value::String("child".into()),
            )])),
        ),
        (
            "items",
            Value::List(vec![Value::String("a".into()), Value::String("b".into())]),
        ),
    ]);
    assert_eq!(
        template.render_typed(&values).unwrap(),
        "if|outer|with|outer|rangerange|outer"
    );
}

#[test]
fn else_and_empty_branches_restore_the_outer_scope() {
    let template = Template::parse(
        "{{ $value := \"outer\" }}{{ if .enabled }}{{ $value := \"then\" }}{{ else }}{{ $value := \"else\" }}{{ $value }}{{ end }}|{{ $value }}|{{ with .empty }}{{ $value := \"bad\" }}{{ else }}{{ $value := \"empty\" }}{{ $value }}{{ end }}|{{ $value }}|{{ range .emptyItems }}{{ $value := \"bad\" }}{{ else }}{{ $value := \"empty-range\" }}{{ $value }}{{ end }}|{{ $value }}",
    )
    .unwrap();
    let values = map([
        ("enabled", Value::Bool(false)),
        ("empty", Value::String(String::new())),
        ("emptyItems", Value::List(Vec::new())),
    ]);
    assert_eq!(
        template.render_typed(&values).unwrap(),
        "else|outer|empty|outer|empty-range|outer"
    );
}

#[test]
fn root_scope_survives_nested_dot_changes() {
    let template = Template::parse(
        "{{ with .child }}{{ range .items }}{{ $.name }}={{ . }}{{ end }}{{ end }}",
    )
    .unwrap();
    let values = map([
        ("name", Value::String("root".into())),
        (
            "child",
            Value::Map(BTreeMap::from([(
                "items".into(),
                Value::List(vec![
                    Value::String("one".into()),
                    Value::String("two".into()),
                ]),
            )])),
        ),
    ]);
    assert_eq!(template.render_typed(&values).unwrap(), "root=oneroot=two");
}

#[test]
fn named_templates_isolate_variables_and_use_the_invocation_root() {
    let template = Template::parse(
        "{{ $caller := \"caller\" }}{{ template \"show\" .child }}{{ $caller }}{{ define \"show\" }}{{ $local := \"local\" }}{{ $local }}={{ $.name }}{{ end }}",
    )
    .unwrap();
    let values = map([
        ("name", Value::String("root".into())),
        (
            "child",
            Value::Map(BTreeMap::from([(
                "name".into(),
                Value::String("child".into()),
            )])),
        ),
    ]);
    assert_eq!(template.render_typed(&values).unwrap(), "local=childcaller");

    let isolated = Template::parse(
        "{{ $caller := \"caller\" }}{{ template \"show\" . }}{{ define \"show\" }}{{ $caller }}{{ end }}",
    )
    .unwrap();
    assert_eq!(
        isolated.render_typed(&BTreeMap::new()),
        Err(Error::MissingVariable("caller".into()))
    );
}

#[test]
fn compound_values_and_render_depth_are_bounded_without_recursive_rendering() {
    let mut value = Value::String("leaf".into());
    for _ in 0..128 {
        value = Value::List(vec![value]);
    }
    let result = Template::parse("{{ . }}")
        .unwrap()
        .render_typed_with_options(
            &map([("value", value)]),
            RenderOptions::default().with_max_nesting_depth(8),
        );
    assert_eq!(result, Err(Error::ResourceLimitExceeded));
}

#[test]
fn parsed_templates_can_be_rendered_concurrently_with_independent_options() {
    let template = Arc::new(Template::parse("{{ .value }}").unwrap());
    let handles = (0..8)
        .map(|index| {
            let template = Arc::clone(&template);
            thread::spawn(move || {
                let values = map([("value", Value::String(index.to_string()))]);
                template.render_typed(&values).unwrap()
            })
        })
        .collect::<Vec<_>>();
    for (index, handle) in handles.into_iter().enumerate() {
        assert_eq!(handle.join().unwrap(), index.to_string());
    }
}

#[test]
fn cancellation_can_be_requested_after_render_starts() {
    let calls = AtomicUsize::new(0);
    let cancelled = || calls.fetch_add(1, Ordering::Relaxed) > 3;
    let template = Template::parse("{{ range . }}{{ . }}{{ end }}").unwrap();
    let values = map([(
        "value",
        Value::List(
            (0..32)
                .map(|index| Value::String(index.to_string()))
                .collect(),
        ),
    )]);
    let options = RenderOptions::default().with_cancellation(&cancelled);
    assert_eq!(
        template.render_typed_with_options(&values, options),
        Err(Error::Cancelled)
    );
}

#[test]
fn groups_and_blocks_share_the_parse_and_render_depth_budget() {
    let source = "{{ range . }}{{ if true }}{{ ((.)) }}{{ end }}{{ end }}";
    let too_low = ParseOptions::default().with_max_nesting_depth(3);
    assert_eq!(
        Template::parse_with_options(source, too_low).unwrap_err(),
        Error::ResourceLimitExceeded
    );
    let template = Template::parse(source).unwrap();
    let values = BTreeMap::from([("item".into(), Value::String("x".into()))]);
    let too_low = RenderOptions::default().with_max_nesting_depth(3);
    assert_eq!(
        template.render_typed_with_options(&values, too_low),
        Err(Error::ResourceLimitExceeded)
    );
    assert_eq!(template.render_typed(&values).unwrap(), "x");
}

#[test]
fn maximum_depth_is_safe_even_when_the_requested_limit_is_unbounded() {
    let parse = ParseOptions::default().with_max_nesting_depth(usize::MAX);
    let render = RenderOptions::default().with_max_nesting_depth(usize::MAX);
    for depth in [100, 101] {
        let groups = format!("{{{{ {}1{} }}}}", "(".repeat(depth), ")".repeat(depth));
        let blocks = format!(
            "{}1{}",
            "{{ if true }}".repeat(depth),
            "{{ end }}".repeat(depth)
        );
        for source in [&groups, &blocks] {
            let parsed = Template::parse_with_options(source, parse);
            if depth == 100 {
                let parsed = parsed.unwrap();
                assert_eq!(
                    parsed
                        .clone()
                        .render_typed_with_options(&BTreeMap::new(), render)
                        .unwrap(),
                    "1"
                );
            } else {
                assert_eq!(parsed.unwrap_err(), Error::ResourceLimitExceeded);
            }
        }
    }
    let mut named = String::from(r#"{{ template "t0" . }}"#);
    for n in 0..101 {
        write!(
            named,
            r#"{{{{ define "t{n}" }}}}{{{{ template "t{}" . }}}}{{{{ end }}}}"#,
            n + 1
        )
        .unwrap();
    }
    named.push_str(r#"{{ define "t101" }}last{{ end }}"#);
    assert_eq!(
        Template::parse_with_options(&named, parse)
            .unwrap()
            .render_typed_with_options(&BTreeMap::new(), render),
        Err(Error::ResourceLimitExceeded)
    );
}

#[test]
fn long_scans_are_cancellable_before_an_action_or_comment_finishes() {
    for (prefix, suffix) in [("", ""), ("{{/*", "*/}}"), (r#"{{ ""#, r#"" }}"#)] {
        let source = format!("{prefix}{}{suffix}", "x".repeat(32_768));
        let checks = AtomicUsize::new(0);
        let cancel = || checks.fetch_add(1, Ordering::Relaxed) >= 8;
        assert_eq!(
            Template::parse_with_cancellation(&source, ParseOptions::default(), &cancel)
                .unwrap_err(),
            Error::Cancelled
        );
    }
}

#[test]
fn charges_pipeline_steps_arguments_and_field_lookup_steps() {
    let data = map([(
        "a",
        Value::Map(map([("b", Value::Map(map([("c", Value::Int(1))])))])),
    )]);
    for source in [
        "{{ .a.b.c }}",
        "{{ 1 | not | not | not }}",
        "{{ eq 1 2 3 4 5 }}",
    ] {
        let template = Template::parse(source).unwrap();
        let options = RenderOptions::default().with_max_node_evaluations(4);
        assert_eq!(
            template.render_typed_with_options(&data, options),
            Err(Error::ResourceLimitExceeded)
        );
    }
}

#[test]
fn callback_argument_preflight_and_result_validation_bound_owned_trees() {
    fn deep_value() -> Value {
        (0..2048).fold(Value::Null, |value, _| Value::List(vec![value]))
    }
    let functions = FuncMap::new()
        .with("consume", |_| {
            panic!("callback must not receive an unbounded argument")
        })
        .with("produce", |_| Ok(deep_value()));
    let value = deep_value();
    assert_eq!(value.try_render(), Err(Error::ResourceLimitExceeded));
    let data = map([("value", value)]);
    for source in ["{{ consume .value }}", "{{ produce }}"] {
        let template = Template::parse(source)
            .unwrap()
            .with_funcs(functions.clone());
        assert_eq!(
            template.render_typed(&data),
            Err(Error::ResourceLimitExceeded)
        );
    }
}

#[test]
fn bounds_unprinted_helper_results_retained_in_bindings() {
    let text = "x".repeat(4 * 1024 * 1024);
    let functions = FuncMap::new().with("produce", move |_| Ok(Value::String(text.clone())));
    let template = Template::parse(&"{{ $value := produce }}".repeat(5))
        .unwrap()
        .with_funcs(functions);
    assert_eq!(
        template.render_typed(&BTreeMap::new()),
        Err(Error::ResourceLimitExceeded)
    );
}

#[test]
fn moved_callback_arguments_share_the_copy_budget() {
    let text = "x".repeat(9 * 1024 * 1024);
    let functions = FuncMap::new()
        .with("produce", move |_| Ok(Value::String(text.clone())))
        .with("consume", |_| Ok(Value::Null));
    let template = Template::parse("{{ consume (produce) (produce) }}")
        .unwrap()
        .with_funcs(functions);
    let options = RenderOptions::new().with_max_live_value_bytes(24 * 1024 * 1024);
    assert_eq!(
        template.render_typed_with_options(&BTreeMap::new(), options),
        Err(Error::ResourceLimitExceeded)
    );
}

#[test]
fn moved_callback_arguments_charge_value_nodes_without_copying() {
    let functions = FuncMap::new()
        .with("produce", |_| Ok(Value::List(vec![Value::Null; 2])))
        .with("consume", |_| Ok(Value::Null));
    let template = Template::parse("{{ consume (produce) }}")
        .unwrap()
        .with_funcs(functions);
    let options = RenderOptions::new().with_max_node_evaluations(9);
    assert_eq!(
        template.render_typed_with_options(&BTreeMap::new(), options),
        Err(Error::ResourceLimitExceeded)
    );
    assert_eq!(
        template.render_typed(&BTreeMap::new()),
        Ok("<no value>".into())
    );
}

#[test]
fn live_budget_counts_shared_values_once_and_releases_each_scope() {
    let functions = FuncMap::new().with("produce", |_| Ok(Value::String("x".repeat(1024))));
    let template =
        Template::parse("{{ range .items }}{{ $value := produce }}{{ $alias := $value }}{{ end }}")
            .unwrap()
            .with_funcs(functions);
    let data = map([("items", Value::List(vec![Value::Null; 10]))]);
    let options = RenderOptions::new()
        .with_max_live_value_bytes(2048)
        .with_max_output_length(0);
    assert_eq!(
        template.render_typed_with_options(&data, options),
        Ok(String::new())
    );
}

#[test]
fn live_budget_counts_spare_owned_capacity_and_copies_of_owned_children() {
    let functions = FuncMap::new()
        .with("spare", |_| Ok(Value::List(Vec::with_capacity(2048))))
        .with("tree", |_| {
            Ok(Value::Map(map([(
                "child",
                Value::String("x".repeat(1024)),
            )])))
        });
    let options = RenderOptions::new().with_max_live_value_bytes(2048);
    for source in [
        "{{ $value := spare }}",
        "{{ $tree := tree }}{{ $child := $tree.child }}",
    ] {
        let template = Template::parse(source)
            .unwrap()
            .with_funcs(functions.clone());
        assert_eq!(
            template.render_typed_with_options(&BTreeMap::new(), options),
            Err(Error::ResourceLimitExceeded)
        );
    }
}

#[test]
fn legacy_expansion_is_bounded_by_depth_and_key_length() {
    let template = Template::parse("literal").unwrap();
    for key in ["a.".repeat(101), "a".repeat(4097)] {
        assert_eq!(
            template.render(&BTreeMap::from([(key, "data".into())])),
            Err(Error::ResourceLimitExceeded)
        );
    }
}

#[test]
fn diagnostic_debug_and_builtin_messages_hide_data_and_source_literals() {
    let secret = "sensitive-marker";
    let values = map([
        ("values", Value::Map(BTreeMap::new())),
        ("key", Value::String(secret.into())),
    ]);
    let template = Template::parse("{{ index .values .key }}").unwrap();
    let error = template.render_typed(&values).unwrap_err();
    assert_eq!(
        error.to_string(),
        "unsupported template action: index key not found"
    );
    assert!(!format!("{error:?}").contains(secret));
    let error = Template::parse(&format!(r#"{{{{ .missing | "{secret}" }}}}"#)).unwrap_err();
    assert!(!format!("{error:?}").contains(secret));
    let template = Template::parse(&format!(r#"{{{{ "{secret}" }}}}"#)).unwrap();
    assert!(!format!("{template:?}").contains(secret));
    let error = Error::function("fail", secret);
    assert!(!format!("{error:?}").contains(secret));
}
