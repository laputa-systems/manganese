use crate::{InvalidFrame, LayerTransform, MAX_SIDE};

const LIMIT: i32 = 16_384;

/// Integer position and extent. A zero extent covers no pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub(crate) fn from_size([x, y]: [i32; 2], [width, height]: [u32; 2]) -> Result<Self, InvalidFrame> {
        let rect = Self { x, y, width, height };
        rect.validate()?;
        Ok(rect)
    }

    pub(crate) fn surface(size: [u32; 2]) -> Result<Self, InvalidFrame> {
        if size.into_iter().any(|side| !(1..=MAX_SIDE).contains(&side)) {
            return Err(InvalidFrame);
        }
        Self::from_size([0; 2], size)
    }

    pub(crate) fn validate(self) -> Result<(), InvalidFrame> {
        if self.width > LIMIT as u32 * 2 || self.height > LIMIT as u32 * 2
            || [self.x, self.y].into_iter().any(|edge| !(-LIMIT..=LIMIT).contains(&edge))
            || self.right() > LIMIT || self.bottom() > LIMIT
        {
            return Err(InvalidFrame);
        }
        Ok(())
    }

    pub(crate) fn right(self) -> i32 { self.x + self.width as i32 }
    pub(crate) fn bottom(self) -> i32 { self.y + self.height as i32 }

    pub(crate) fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = (self.right().min(other.right()) - x).max(0) as u32;
        let height = (self.bottom().min(other.bottom()) - y).max(0) as u32;
        Self { x, y, width, height }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Transform {
    matrix: [[i32; 2]; 2],
    offset: [i32; 2],
}

impl Transform {
    pub(crate) const IDENTITY: Self = Self { matrix: [[1, 0], [0, 1]], offset: [0, 0] };

    pub(crate) fn translate(offset: [i32; 2]) -> Self {
        Self { offset, ..Self::IDENTITY }
    }

    pub(crate) fn is_translation(self) -> bool {
        self.matrix == Self::IDENTITY.matrix
    }

    pub(crate) fn layer(layer: LayerTransform) -> Result<Self, InvalidFrame> {
        let [sx, sy] = layer.scale.map(i32::from);
        if !(1..=4).contains(&sx) || !(1..=4).contains(&sy)
            || layer.translation.into_iter().any(|n| !(-LIMIT..=LIMIT).contains(&n))
        {
            return Err(InvalidFrame);
        }
        let matrix = match layer.quarter_turns {
            0 => [[sx, 0], [0, sy]],
            1 => [[0, -sy], [sx, 0]],
            2 => [[-sx, 0], [0, -sy]],
            3 => [[0, sy], [-sx, 0]],
            _ => return Err(InvalidFrame),
        };
        Ok(Self { matrix, offset: layer.translation })
    }

    pub(crate) fn concat(self, local: Self) -> Result<Self, InvalidFrame> {
        if local.offset.into_iter().any(|n| !(-LIMIT..=LIMIT).contains(&n)) {
            return Err(InvalidFrame);
        }
        let matrix = self.matrix.map(|[a, b]| std::array::from_fn(|i| a * local.matrix[0][i] + b * local.matrix[1][i]));
        let offset = self.point(local.offset);
        if matrix.into_iter().flatten().chain(offset).any(|n| !(-LIMIT..=LIMIT).contains(&n)) {
            return Err(InvalidFrame);
        }
        Ok(Self { matrix, offset })
    }

    fn point(self, [x, y]: [i32; 2]) -> [i32; 2] {
        std::array::from_fn(|i| self.matrix[i][0] * x + self.matrix[i][1] * y + self.offset[i])
    }

    pub(crate) fn map(self, rect: Rect) -> Result<Rect, InvalidFrame> {
        rect.validate()?;
        let [ax, ay] = self.point([rect.x, rect.y]);
        let [bx, by] = self.point([rect.right(), rect.bottom()]);
        Rect::from_size([ax.min(bx), ay.min(by)], [ax.abs_diff(bx), ay.abs_diff(by)])
    }

}
