use resvg::{tiny_skia, usvg};
use rustix::process::{Resource, Rlimit, setrlimit};
use std::io::{self, Read, Write};
use svg::{MAX_INPUT, MAX_SIDE};
use usvg::roxmltree::Document;

fn local_urls(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    !lower.contains(['\\', '@']) && !lower.contains("/*")
        && lower.split("url(").skip(1).all(|s| {
            s.trim_start().trim_start_matches(['\'', '"']).starts_with('#')
        })
}

fn validate(doc: &Document<'_>) -> Option<bool> {
    if !doc.root_element().has_tag_name(("http://www.w3.org/2000/svg", "svg")) {
        return None;
    }
    let mut has_text = false;
    let mut expanded = 0;
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.ancestors().nth(65).is_some() {
            return None;
        }
        for attr in node.attributes() {
            if (attr.name() == "href" && !attr.value().starts_with('#'))
                || attr.name() == "base" || !local_urls(attr.value()) {
                return None;
            }
            if node.tag_name().name() == "use" && attr.name() == "href" {
                let target = doc.descendants().find(|n| n.attribute("id") == Some(&attr.value()[1..]))?;
                for child in target.descendants() {
                    expanded += 1;
                    if expanded > 4096 || child.tag_name().name() == "use" {
                        return None;
                    }
                }
            }
        }
        match node.tag_name().name() {
            "image" | "feImage" | "script" | "foreignObject" => return None,
            "style" if !local_urls(node.text().unwrap_or_default()) => return None,
            "text" => has_text = true,
            _ => {}
        }
    }
    Some(has_text)
}

#[cfg(feature = "embedded-fonts")]
fn fonts(options: &mut usvg::Options<'_>) -> Option<()> {
    for face in font_match::faces() {
        options.fontdb_mut().load_font_data(face.bytes().to_vec());
    }
    let family = |name| font_match::match_family(name, font_match::Style::REGULAR).map(|f| f.family());
    options.font_family = family("serif")?.to_owned();
    options.font_size = 16.;
    options.fontdb_mut().set_serif_family(family("serif")?);
    options.fontdb_mut().set_sans_serif_family(family("sans-serif")?);
    options.fontdb_mut().set_monospace_family(family("monospace")?);
    Some(())
}

fn raster(xml: &str) -> Option<tiny_skia::Pixmap> {
    if xml.len() > MAX_INPUT {
        return None;
    }
    let doc = Document::parse_with_options(xml, usvg::roxmltree::ParsingOptions {
        allow_dtd: false, nodes_limit: 4096,
    }).ok()?;
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    if validate(&doc)? {
        #[cfg(feature = "embedded-fonts")]
        fonts(&mut options)?;
        #[cfg(not(feature = "embedded-fonts"))]
        return None;
    }
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    for pattern in tree.patterns() {
        let (sx, sy) = pattern.transform().get_scale();
        let width = pattern.rect().width() * sx;
        let height = pattern.rect().height() * sy;
        if !(0.0..=MAX_SIDE as f32).contains(&width) || !(0.0..=MAX_SIDE as f32).contains(&height) {
            return None;
        }
    }
    let size = tree.size();
    if size.width() > MAX_SIDE as f32 || size.height() > MAX_SIDE as f32 {
        return None;
    }
    let size = size.to_int_size();
    let mut pixels = tiny_skia::Pixmap::new(size.width(), size.height())?;
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pixels.as_mut());
    Some(pixels)
}

pub fn run() -> io::Result<()> {
    for (resource, limit) in [(Resource::Core, 0), (Resource::As, 256 << 20), (Resource::Cpu, 2)] {
        setrlimit(resource, Rlimit { current: Some(limit), maximum: Some(limit) })?;
    }
    let mut xml = String::new();
    io::stdin().take(MAX_INPUT as u64 + 1).read_to_string(&mut xml)?;
    if let Some(image) = raster(&xml) {
        let mut output = io::stdout().lock();
        output.write_all(&image.width().to_be_bytes())?;
        output.write_all(&image.height().to_be_bytes())?;
        output.write_all(image.data())?;
    }
    Ok(())
}
