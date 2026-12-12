#include "decoder.h"
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>

int ENTRY(unsigned variant, const Packet *packets, size_t count, Emit emit, void *user) {
    if (variant != 8 && variant != 9) return 0;
    vpx_codec_iface_t *codec = variant == 8 ? vpx_codec_vp8_dx() : vpx_codec_vp9_dx();
    vpx_codec_ctx_t ctx;
    vpx_codec_dec_cfg_t config = {.threads = 1};
    if (vpx_codec_dec_init(&ctx, codec, &config, 0)) return 0;
    int ok = 1;
    for (size_t i = 0; ok && i <= count; ++i) {
        Packet packet = i == count ? (Packet){0} : packets[i];
        vpx_codec_stream_info_t info = {.sz = sizeof(info)};
        if (packet.size && !vpx_codec_peek_stream_info(codec, packet.data, packet.size, &info)
            && (uint64_t)info.w * info.h > (1 << 20)) { ok = 0; break; }
        if (vpx_codec_decode(&ctx, packet.data, packet.size, (void *)(i + 1), 0)) {
            ok = 0;
            break;
        }
        vpx_codec_iter_t iter = NULL;
        vpx_image_t *p;
        while ((p = vpx_codec_get_frame(&ctx, &iter))) {
            Picture frame = {
                {p->planes[0], p->planes[1], p->planes[2]}, {p->stride[0], p->stride[1], p->stride[2]},
                p->d_w, p->d_h, p->bit_depth, -1, -1, p->cs, p->range, (intptr_t)p->user_priv - 1
            };
            if ((p->fmt != VPX_IMG_FMT_I420 && p->fmt != VPX_IMG_FMT_I42016) || !emit(user, &frame)) {
                ok = 0;
                break;
            }
        }
    }
    vpx_codec_destroy(&ctx);
    return ok;
}
