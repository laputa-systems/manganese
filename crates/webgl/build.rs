use naga::{ShaderStage, front::glsl, valid::{Capabilities, ValidationFlags, Validator}};

fn validate(stage: ShaderStage, source: &str) {
    let module = glsl::Frontend::default()
        .parse(&glsl::Options::from(stage), source)
        .expect("parse lowered GLSL");
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .expect("validate triangle shader");
}

fn main() {
    // Naga accepts desktop GLSL with explicit bindings and separate textures and samplers.
    let vertex = include_str!("src/triangle.vert")
        .replace("#version 100", "#version 450")
        .replace("attribute vec2 position", "layout(location=0) in vec2 position")
        .replace("attribute vec2 texcoord", "layout(location=1) in vec2 texcoord")
        .replace("varying highp", "layout(location=0) out");
    let fragment = include_str!("src/nearest.frag")
        .replace("#version 100", "#version 450")
        .replace("precision highp float;", "layout(location=0) out vec4 color;")
        .replace("varying highp", "layout(location=0) in")
        .replace("uniform sampler2D image;", "layout(binding=0) uniform texture2D tex; layout(binding=1) uniform sampler nearest;")
        .replace("gl_FragColor", "color")
        .replace("texture2D(image,", "texture(sampler2D(tex, nearest),");
    validate(ShaderStage::Vertex, &vertex);
    validate(ShaderStage::Fragment, &fragment);
}
