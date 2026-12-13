const INVENTORY: &str = include_str!("../method-inventory.tsv");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Native,
    Renderer,
    Inspector,
}

fn rows() -> impl Iterator<Item = (&'static str, &'static str, Option<&'static str>)> {
    INVENTORY.lines().skip(1).map(|line| {
        let (method, fields) = line.split_once('\t').expect("inventory row has a route");
        match fields.split_once('\t') {
            Some((route, reason)) => (method, route, Some(reason)),
            None => (method, fields, None),
        }
    })
}

fn inspector_domain(method: &str) -> bool {
    matches!(method.split_once('.'), Some(("Runtime" | "Debugger" | "Profiler" | "HeapProfiler", _)))
}

pub(crate) fn route(method: &str) -> Option<Route> {
    if inspector_domain(method) {
        return (method.len() <= 128 && method.is_ascii() && !method.contains('\0')).then_some(Route::Inspector);
    }
    match rows().find(|(name, _, _)| *name == method) {
        Some((_, "native", None)) => Some(Route::Native),
        Some((_, "renderer", None)) => Some(Route::Renderer),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_covers_exactly_the_frozen_method_trace() {
        let frozen = include_str!("../../../oracle/frozen/cdp/methods.tsv");
        let methods = frozen.lines().skip(1).map(|line| line.split_once('\t').unwrap().0);
        assert!(rows().map(|(method, _, _)| method).eq(methods));
        assert!(rows().map(|(method, _, _)| method).is_sorted_by(|a, b| a < b));
        for (method, status, reason) in rows() {
            let expected = match status {
                "native" => Some(Route::Native),
                "renderer" => Some(Route::Renderer),
                "inspector" => Some(Route::Inspector),
                "pending" => {
                    assert!(reason.is_some_and(|text| !text.trim().is_empty()), "{method}");
                    None
                }
                _ => panic!("unknown route for {method}: {status}"),
            };
            assert_eq!(route(method), expected, "{method}");
        }
    }
}
