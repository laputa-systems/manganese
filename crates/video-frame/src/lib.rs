//! Owned decoder output and the synchronous ABI used by the video boxes.
use std::ffi::c_void;

#[derive(Debug, PartialEq, Eq)]
pub struct Plane {
    pub source_stride: u32,
    pub packed_rows: Vec<u8>,
}

/// Decoder-native metadata. VPx uses vpx_color_space_t for matrix and -1 for absent fields.
#[derive(Debug, PartialEq, Eq)]
pub struct Color {
    pub primaries: i32,
    pub transfer: i32,
    pub matrix: i32,
    pub range: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chroma {
    Monochrome,
    I420,
    I422,
    I444,
}

/// Visible rectangle rebased to (0,0), in Y/U/V order. Samples above 8 bits are LE u16.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub packet_index: i64,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub chroma: Chroma,
    pub color: Color,
    pub planes: [Plane; 3],
}

#[repr(C)]
struct Av1Picture {
    picture: Picture,
    layout: u32,
}

#[repr(C)]
pub struct Packet {
    data: *const u8,
    size: usize,
}

#[repr(C)]
pub struct Picture {
    planes: [*const u8; 3],
    strides: [i32; 3],
    width: u32,
    height: u32,
    depth: u32,
    primaries: i32,
    transfer: i32,
    matrix: i32,
    range: i32,
    pts: i64,
}

pub type Emit = unsafe extern "C" fn(*mut c_void, *const Picture) -> i32;
pub type Decode = unsafe extern "C" fn(u32, *const Packet, usize, Emit, *mut c_void) -> i32;

unsafe extern "C" fn collect(user: *mut c_void, picture: *const Picture) -> i32 {
    // SAFETY: The caller passes the aligned vector exclusively for this callback.
    let frames = unsafe { &mut *user.cast::<Vec<Frame>>() };
    // SAFETY: The synchronous decoder keeps its aligned picture live until return.
    let p = unsafe { &*picture };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: The picture's visible rows remain readable until the callback returns.
        unsafe { copy_frame(frames, p, Chroma::I420) }
    })).unwrap_or(0)
}

unsafe extern "C" fn collect_av1(user: *mut c_void, picture: *const Picture) -> i32 {
    // SAFETY: The still-image AV1 entry passes an aligned Av1Picture and exclusive frame storage.
    let p = unsafe { &*picture.cast::<Av1Picture>() };
    let frames = unsafe { &mut *user.cast::<Vec<Frame>>() };
    let chroma = match p.layout {
        0 => Chroma::Monochrome,
        1 => Chroma::I420,
        2 => Chroma::I422,
        3 => Chroma::I444,
        _ => return 0,
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: The decoder owns the visible planar rows through this synchronous callback.
        unsafe { copy_frame(frames, &p.picture, chroma) }
    })).unwrap_or(0)
}

unsafe fn copy_frame(frames: &mut Vec<Frame>, p: &Picture, chroma: Chroma) -> i32 {
    if frames.len() == 8 || p.width == 0 || p.height == 0
        || u64::from(p.width) * u64::from(p.height) > 1 << 20 || !matches!(p.depth, 8 | 10 | 12)
    {
        return 0;
    }
    let mut planes = std::array::from_fn(|_| Plane { source_stride: 0, packed_rows: Vec::new() });
    for (index, plane) in planes.iter_mut().enumerate() {
        let (horizontal, vertical) = match (index, chroma) {
            (0, _) | (_, Chroma::I444) => (1, 1),
            (_, Chroma::I422) => (2, 1),
            (_, Chroma::I420) => (2, 2),
            (_, Chroma::Monochrome) => break,
        };
        let rows = p.height.div_ceil(vertical) as usize;
        let bytes = p.width.div_ceil(horizontal) as usize * if p.depth == 8 { 1 } else { 2 };
        let Ok(stride) = usize::try_from(p.strides[index]) else { return 0 };
        if p.planes[index].is_null() || stride < bytes {
            return 0;
        }
        plane.source_stride = stride as u32;
        plane.packed_rows.reserve(rows * bytes);
        for row in 0..rows {
            // SAFETY: Each visible row is initialized by the decoder. Padding is never read.
            let start = p.planes[index].wrapping_add(row * stride);
            let data = unsafe { std::slice::from_raw_parts(start, bytes) };
            plane.packed_rows.extend_from_slice(data);
        }
    }
    frames.push(Frame {
        packet_index: p.pts, width: p.width, height: p.height, depth: p.depth, chroma, planes,
        color: Color { primaries: p.primaries, transfer: p.transfer, matrix: p.matrix, range: p.range },
    });
    1
}

/// Decode a bounded sequence, discarding partial output on rejection.
///
/// # Safety
/// The entry point must implement decoder.h, read packets only during the call and invoke
/// emit synchronously and exclusively with live pictures containing initialized visible rows.
pub unsafe fn decode(entry: Decode, variant: u32, packets: &[&[u8]]) -> Option<Vec<Frame>> {
    // SAFETY: The caller supplies a synchronous decoder that adheres to the Picture contract.
    unsafe { decode_with(entry, variant, packets, collect) }
}

/// Decode one still-image AV1 item, accepting all planar layouts.
///
/// # Safety
/// The entry point must implement the variant-1 AV1 ABI in av1.c and keep the
/// packets and emitted picture rows borrowed only within the synchronous call.
pub unsafe fn decode_av1_image(entry: Decode, packet: &[u8]) -> Option<Frame> {
    // SAFETY: The caller supplies the variant-1 AV1 entry that emits Av1Picture.
    let mut frames = unsafe { decode_with(entry, 1, &[packet], collect_av1) }?;
    if frames.len() != 1 {
        return None;
    }
    frames.pop()
}

unsafe fn decode_with(entry: Decode, variant: u32, packets: &[&[u8]], emit: Emit) -> Option<Vec<Frame>> {
    if !(1..=8).contains(&packets.len()) || packets.iter().any(|p| p.is_empty() || p.len() > 1 << 20)
        || packets.iter().map(|p| p.len() + 4).sum::<usize>() >= 1 << 20
    {
        return None;
    }
    let input: Vec<_> = packets.iter().map(|p| Packet { data: p.as_ptr(), size: p.len() }).collect();
    let mut frames = Vec::<Frame>::new();
    // SAFETY: Packet slices and exclusive callback state live through this synchronous call.
    let ok = unsafe { entry(variant, input.as_ptr(), input.len(), emit, (&raw mut frames).cast()) };
    (ok == 1).then_some(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn accept(_: u32, _: *const Packet, _: usize, _: Emit, _: *mut c_void) -> i32 {
        1
    }

    #[test]
    fn bounds_precede_native_entry() {
        // SAFETY: The stub never dereferences inputs or invokes the callback.
        let check = |packets: &[&[u8]]| unsafe { decode(accept, 0, packets) };
        assert_eq!(check(&[]), None);
        assert_eq!(check(&[&[]]), None);
        let packet: &[u8] = &[1];
        assert_eq!(check(&[packet; 9]), None);
        assert_eq!(check(&[packet; 8]), Some(Vec::new()));
        let bytes = vec![0; (1 << 20) - 4];
        assert_eq!(check(&[&bytes]), None);
        assert_eq!(check(&[&bytes[1..]]), Some(Vec::new()));
    }

    #[test]
    fn odd_high_depth_rows_exclude_padding() {
        let data = [37; 24];
        let mut picture = Picture {
            planes: [data.as_ptr(); 3], strides: [8, 6, 6], width: 3, height: 3, depth: 10,
            primaries: 1, transfer: 2, matrix: 3, range: 0, pts: 7,
        };
        let mut frames = Vec::new();
        // SAFETY: Each plane borrows the live array with at most three eight-byte rows.
        assert_eq!(unsafe { copy_frame(&mut frames, &picture, Chroma::I420) }, 1);
        assert_eq!(frames[0].planes[0].packed_rows, [37; 18]);
        assert_eq!(frames[0].planes[1].packed_rows, [37; 8]);
        assert_eq!(frames[0].planes[2].source_stride, 6);
        picture.strides[0] = 5;
        // SAFETY: The smaller stride remains inside the array.
        assert_eq!(unsafe { copy_frame(&mut frames, &picture, Chroma::I420) }, 0);
        assert_eq!(frames.len(), 1);
    }
}
