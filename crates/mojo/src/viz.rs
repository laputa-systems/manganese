//! Selected compositor frame sink payload layouts from Chromium's Viz Mojom.

use crate::{Error, Message, Nullability, StructVersion, read};

const SET_PARAMS: u32 = 54424619;
const SET_NEEDS_BEGIN_FRAME: u32 = 1321258161;
const DID_NOT_PRODUCE_FRAME: u32 = 191617998;
const EXPECT_NEW_LOCAL_SURFACE_ID: u32 = 1550241225;
const BEGIN_FRAME_PAUSED_CHANGED: u32 = 227083623;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameSinkRequest {
    SetParams {
        wants_animate_only_begin_frames: bool,
        auto_needs_begin_frame: bool,
        no_compositor_frame_acks: bool,
    },
    SetNeedsBeginFrame(bool),
    DidNotProduceFrame {
        source_id: u64,
        sequence_number: u64,
        trace_id: i64,
        has_damage: bool,
    },
    NotifyNewLocalSurfaceIdExpectedWhilePaused,
}

impl FrameSinkRequest {
    /// Decodes supported one-way requests on a CompositorFrameSink endpoint.
    ///
    /// # Errors
    /// Rejects unsupported methods, response flags and malformed request payloads.
    pub fn decode(message: &Message<'_>) -> Result<Self, Error> {
        require_one_way(message)?;
        let mut payload = message.validator(0);
        match message.header().name {
            SET_PARAMS => {
                payload.claim_struct(0, &[v0(16)])?;
                let start = payload.pointer(8, Nullability::Required)?.ok_or(Error::Pointer)?;
                let params = payload.claim_struct(start, &[v0(16)])?[8];
                Ok(Self::SetParams {
                    wants_animate_only_begin_frames: params & 1 != 0,
                    auto_needs_begin_frame: params & 2 != 0,
                    no_compositor_frame_acks: params & 4 != 0,
                })
            }
            SET_NEEDS_BEGIN_FRAME => Ok(Self::SetNeedsBeginFrame(payload.claim_struct(0, &[v0(16)])?[8] & 1 != 0)),
            DID_NOT_PRODUCE_FRAME => {
                payload.claim_struct(0, &[v0(16)])?;
                let start = payload.pointer(8, Nullability::Required)?.ok_or(Error::Pointer)?;
                let ack = payload.claim_struct(start, &[v0(40)])?;
                Ok(Self::DidNotProduceFrame {
                    source_id: u64::from_le_bytes(read(ack, 8)?),
                    sequence_number: u64::from_le_bytes(read(ack, 16)?),
                    trace_id: i64::from_le_bytes(read(ack, 24)?),
                    has_damage: ack[32] & 1 != 0,
                })
            }
            EXPECT_NEW_LOCAL_SURFACE_ID => {
                payload.claim_struct(0, &[v0(8)])?;
                Ok(Self::NotifyNewLocalSurfaceIdExpectedWhilePaused)
            }
            _ => Err(Error::Method),
        }
    }
}

/// Decodes OnBeginFramePausedChanged on a CompositorFrameSinkClient endpoint.
///
/// # Errors
/// Rejects other methods, response flags and malformed notification payloads.
pub fn begin_frame_paused(message: &Message<'_>) -> Result<bool, Error> {
    if message.header().name != BEGIN_FRAME_PAUSED_CHANGED {
        return Err(Error::Method);
    }
    require_one_way(message)?;
    Ok(message.validator(0).claim_struct(0, &[v0(16)])?[8] & 1 != 0)
}

fn require_one_way(message: &Message<'_>) -> Result<(), Error> {
    if message.header().flags & 3 != 0 {
        return Err(Error::ResponseFlags);
    }
    Ok(())
}

const fn v0(size: u32) -> StructVersion {
    StructVersion { version: 0, size }
}
