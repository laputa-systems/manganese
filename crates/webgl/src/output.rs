use super::{Context, Pixel};

/// WebGL1 comparison between the incoming and stored depth.
#[derive(Clone, Copy, Debug)]
pub enum DepthFunc { Never, Less, Equal, LessEqual, Greater, NotEqual, GreaterEqual, Always }

impl DepthFunc {
    pub(super) fn passes(self, z: f32, stored: f32) -> bool {
        match self {
            Self::Never => false,
            Self::Less => z < stored,
            Self::Equal => z == stored,
            Self::LessEqual => z <= stored,
            Self::Greater => z > stored,
            Self::NotEqual => z != stored,
            Self::GreaterEqual => z >= stored,
            Self::Always => true,
        }
    }
}

/// Core WebGL1 blend equations.
#[derive(Clone, Copy, Debug)]
pub enum Equation { Add, Subtract, ReverseSubtract }

/// Multipliers for a source or destination component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    Zero, One, SrcColor, OneMinusSrcColor, DstColor, OneMinusDstColor,
    SrcAlpha, OneMinusSrcAlpha, DstAlpha, OneMinusDstAlpha, ConstantColor,
    OneMinusConstantColor, ConstantAlpha, OneMinusConstantAlpha, SrcAlphaSaturate,
}

impl Factor {
    fn scale(self, i: usize, src: [f32;4], dst: [f32;4], constant: [f32;4]) -> f32 {
        match self {
            Self::Zero => 0.,
            Self::One => 1.,
            Self::SrcColor => src[i],
            Self::OneMinusSrcColor => 1.-src[i],
            Self::DstColor => dst[i],
            Self::OneMinusDstColor => 1.-dst[i],
            Self::SrcAlpha => src[3],
            Self::OneMinusSrcAlpha => 1.-src[3],
            Self::DstAlpha => dst[3],
            Self::OneMinusDstAlpha => 1.-dst[3],
            Self::ConstantColor => constant[i],
            Self::OneMinusConstantColor => 1.-constant[i],
            Self::ConstantAlpha => constant[3],
            Self::OneMinusConstantAlpha => 1.-constant[3],
            Self::SrcAlphaSaturate if i == 3 => 1.,
            Self::SrcAlphaSaturate => src[3].min(1.-dst[3]),
        }
    }
}

/// One RGB or alpha blend operation.
#[derive(Clone, Copy, Debug)]
pub struct Blend {
    pub equation: Equation,
    pub source: Factor,
    pub destination: Factor,
}

impl Blend {
    pub(super) const SOURCE_ALPHA: Self = Self {
        equation: Equation::Add, source: Factor::SrcAlpha, destination: Factor::OneMinusSrcAlpha,
    };

    fn valid(self) -> bool {
        self.destination != Factor::SrcAlphaSaturate && !matches!(
            (self.source,self.destination),
            (Factor::ConstantColor | Factor::OneMinusConstantColor, Factor::ConstantAlpha | Factor::OneMinusConstantAlpha)
            | (Factor::ConstantAlpha | Factor::OneMinusConstantAlpha, Factor::ConstantColor | Factor::OneMinusConstantColor)
        )
    }
}

impl Context {
    /// Set separate RGB and alpha operations without changing blend enablement.
    /// Invalid factors or nonfinite constants leave the previous state intact.
    pub fn blend_separate(&mut self, rgb: Blend, alpha: Blend, constant: [f32;4]) -> Option<()> {
        if !rgb.valid() || !alpha.valid() || !constant.iter().all(|v| v.is_finite()) { return None; }
        self.operations = [rgb, alpha];
        self.constant = constant.map(|v| v.clamp(0.,1.));
        Some(())
    }

    /// Select the comparison used when depth testing is enabled.
    pub fn depth_func(&mut self, func: DepthFunc) { self.comparison = func; }

    /// Select RGBA channels writable by draws and clears.
    pub fn color_mask(&mut self, mask: [bool;4]) { self.channels = mask; }

    /// Enable or disable writes by depth clears and passing depth tests.
    pub fn depth_mask(&mut self, enabled: bool) { self.write_depth = enabled; }

    pub(super) fn write_color(&mut self, x: usize, y: usize, color: Pixel) {
        for (i, value) in color.into_iter().enumerate() {
            if self.channels[i] { self.pixels[y][x][i] = value; }
        }
    }

    pub(super) fn fragment_output(&mut self, x: usize, y: usize, z: f32, color: [f32;4]) {
        if self.depth_test {
            if !self.comparison.passes(z, self.depth[y][x]) { return; }
            if self.write_depth { self.depth[y][x] = z; }
        }
        let src = color.map(|v| v.clamp(0.,1.));
        let result = if self.blend {
            let dst = self.pixels[y][x].map(|v| f32::from(u16::from(v)*257)*(1./65535.));
            std::array::from_fn(|i| {
                let op = self.operations[usize::from(i == 3)];
                let s = src[i] * op.source.scale(i, src, dst, self.constant);
                let d = dst[i] * op.destination.scale(i, src, dst, self.constant);
                match op.equation {
                    Equation::Add => s+d,
                    Equation::Subtract => s-d,
                    Equation::ReverseSubtract => d-s,
                }
            })
        } else { src };
        self.write_color(x, y, result.map(|v| (v*255.).round_ties_even() as u8));
    }
}
