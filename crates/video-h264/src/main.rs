#![forbid(unsafe_code)]

#[path = "../../video-frame/peer.rs"]
mod peer;

fn main() -> std::io::Result<()> {
    peer::run(|variant, packets| {
        if variant != 0 { return None; }
        video_h264::decode(packets)
    })
}
