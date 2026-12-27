use js_engine::Context;
use web_css::{Styles, Viewport};
use web_dom::{Buf, Data, Element, Tree};

fn color(cx: &Context, source: &str) -> web_dom::Result<[u8; 4]> {
    let mut tree = Tree::new(cx)?;
    let mut attributes = Buf::new();
    attributes.push(("class".into(), "box".into()));
    attributes.push(("id".into(), "probe".into()));
    tree.append(Data::Element(Element { tag: "p".into(), attributes }))?;
    tree.close()?;
    tree.close()?;
    let mut styles = Styles::default();
    styles.add(source.as_bytes())?;
    let style = styles.resolve(&tree, 1, None, Viewport { width: 800, height: 600 })?.unwrap();
    Ok(style.color.0)
}

#[test]
fn unescaped_names_reach_the_cascade() {
    let cx = Context::new(16 << 20, false).unwrap();
    assert_eq!(color(&cx, ".box { color:red }").unwrap(), [255, 0, 0, 255]);
    assert_eq!(color(&cx, "#other { color:red }").unwrap(), [0, 0, 0, 255]);
}

#[test]
fn compare_declared_colors() {
    let cx = Context::new(16 << 20, false).unwrap();
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../cases.json")).unwrap();
    assert_eq!(cases.len(), 26);
    let mut matched = Vec::new();
    let mut unsupported = 0;
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let source = case["css"].as_str().unwrap();
        let [r, g, b]: [u8; 3] = serde_json::from_value(case["rgb"].clone()).unwrap();
        match color(&cx, source) {
            Ok([red, green, blue, 255]) if [red, green, blue] == [r, g, b] => {
                matched.push(name);
                println!("{name} matched");
            }
            Ok(actual) => panic!("{name} expected {r},{g},{b},255 got {actual:?}"),
            Err(web_dom::Error::Unsupported(feature)) => {
                unsupported += 1;
                println!("{name} unsupported {feature}");
            }
            Err(web_dom::Error::Limit) => panic!("{name} exhausted the style or DOM limit"),
        }
    }
    assert_eq!(matched, ["plain", "id-selector", "class-selector", "selector-list", "invalid-list", "selector-is"]);
    assert_eq!(unsupported, 20);
    println!("{} matched, {unsupported} unsupported", matched.len());
}
