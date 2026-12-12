//! Loading the Sprig helper set into `neotales-gotmpl`.
//!
//! The two libraries do not depend on each other. `neotales-sprig` is a function
//! set that names no engine, and `neotales-gotmpl` is an engine that names no
//! helper set. Their shared conversion and registration lives in the published
//! `neotales-gotmpl-sprig` bridge.
#![allow(dead_code)]

use neotales_gotmpl::FuncMap;
use neotales_sprig::FunctionGroup;

/// Every helper the crate implements, loaded as one group.
pub(crate) fn sprig_functions() -> FuncMap {
    let mut functions = FuncMap::new();
    neotales_gotmpl_sprig::register_all(&mut functions);
    functions
}

/// The helpers in one Go Sprig group.
pub(crate) fn group_functions(group: FunctionGroup) -> FuncMap {
    let mut functions = FuncMap::new();
    neotales_gotmpl_sprig::register_group(&mut functions, group.as_str(), group)
        .expect("a group name from FunctionGroup::as_str is not empty");
    functions
}

/// The helpers whose answer depends on nothing but their arguments.
pub(crate) fn hermetic_functions() -> FuncMap {
    let mut functions = FuncMap::new();
    neotales_gotmpl_sprig::register_hermetic(&mut functions);
    functions
}
