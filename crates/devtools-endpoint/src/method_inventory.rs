const INVENTORY: &str = include_str!("../method-inventory.tsv");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Native,
    Renderer,
    Inspector,
}

fn rows() -> impl Iterator<Item = (&'static str, &'static str, &'static str, Option<&'static str>)> {
    INVENTORY.lines().skip(1).map(|line| {
        let mut fields = line.split('\t');
        (fields.next().expect("inventory row has a method"),
            fields.next().expect("inventory row has a route"),
            fields.next().expect("inventory row has a source"),
            fields.next())
    })
}

fn inspector_domain(method: &str) -> bool {
    matches!(method.split_once('.'), Some(("Runtime" | "Debugger" | "Profiler" | "HeapProfiler", _)))
}

pub(crate) fn route(method: &str) -> Option<Route> {
    if inspector_domain(method) {
        return (method.len() <= 128 && method.is_ascii() && !method.contains('\0')).then_some(Route::Inspector);
    }
    match rows().find(|(name, _, _, _)| *name == method) {
        Some((_, "native", _, None)) => Some(Route::Native),
        Some((_, "renderer", _, None)) => Some(Route::Renderer),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_covers_the_frozen_method_trace_and_records_every_source() {
        let frozen = include_str!("../../../oracle/frozen/cdp/methods.tsv");
        let methods = frozen.lines().skip(1).map(|line| line.split_once('\t').unwrap().0);
        assert!(rows().filter(|(_, _, source, _)| source.split("; ").any(|entry| entry == "trace"))
            .map(|(method, _, _, _)| method).eq(methods));
        assert!(rows().map(|(method, _, _, _)| method).is_sorted_by(|a, b| a < b));
        for (method, status, source, reason) in rows() {
            assert!(!source.trim().is_empty(), "{method}");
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
