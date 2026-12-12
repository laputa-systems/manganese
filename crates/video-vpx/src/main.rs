#![forbid(unsafe_code)]

#[path = "../../video-frame/peer.rs"]
mod peer;

fn main() -> std::io::Result<()> {
    peer::run(|variant, packets| {
        use video_vpx::Codec;
        let codec = match variant {
            8 => Codec::Vp8,
            9 => Codec::Vp9,
            _ => return None,
        };
        video_vpx::decode(codec, packets)
    })
}
