#include <aom/aom_encoder.h>
#include <aom/aomcx.h>
#include <stdint.h>
#include <stdio.h>

static int encode(unsigned width, unsigned height, int tiled, int i422) {
    aom_codec_enc_cfg_t settings;
    aom_codec_iface_t *iface = aom_codec_av1_cx();
    if (aom_codec_enc_config_default(iface, &settings, AOM_USAGE_REALTIME))
        return 1;
    settings.g_w = width;
    settings.g_h = height;
    settings.g_threads = 1;
    settings.g_profile = i422 ? 2 : 0;
    settings.g_lag_in_frames = 0;
    settings.rc_target_bitrate = 200;
    aom_codec_ctx_t encoder;
    if (aom_codec_enc_init(&encoder, iface, &settings, 0))
        return 1;
    int status = aom_codec_control(&encoder, AOME_SET_CPUUSED, 8);
    if (!status && tiled)
        status = aom_codec_control(&encoder, AV1E_SET_TILE_COLUMNS, 1);

    aom_image_t image;
    if (!aom_img_alloc(&image, i422 ? AOM_IMG_FMT_I422 : AOM_IMG_FMT_I420, width, height, 32)) {
        aom_codec_destroy(&encoder);
        return 1;
    }
    for (unsigned frame = 0; frame < 4 && !status; frame++) {
        for (int plane = 0; plane < 3; plane++) {
            unsigned w = aom_img_plane_width(&image, plane);
            unsigned h = aom_img_plane_height(&image, plane);
            for (unsigned y = 0; y < h; y++)
                for (unsigned x = 0; x < w; x++)
                    image.planes[plane][image.stride[plane] * y + x] =
                        (uint8_t)(x * 3 + y * 5 + plane * 41 + frame * 17);
        }
        status = aom_codec_encode(&encoder, &image, frame, 1, 0);
        aom_codec_iter_t iterator = NULL;
        const aom_codec_cx_pkt_t *packet;
        while ((packet = aom_codec_get_cx_data(&encoder, &iterator))) {
            if (packet->kind != AOM_CODEC_CX_FRAME_PKT)
                continue;
            uint32_t size = packet->data.frame.sz;
            uint8_t prefix[] = {size >> 24, size >> 16, size >> 8, size};
            if (fwrite(prefix, 1, sizeof(prefix), stdout) != sizeof(prefix) ||
                fwrite(packet->data.frame.buf, 1, size, stdout) != size)
                status = 1;
        }
    }
    if (status)
        fprintf(stderr, "libaom (%ux%u) error: %s\n", width, height, aom_codec_error(&encoder));
    aom_img_free(&image);
    aom_codec_destroy(&encoder);
    return status != 0 || fflush(stdout);
}

int main(int argc, char **argv) {
    if (argc != 2 || argv[1][1] != '\0')
        return 1;
    switch (argv[1][0]) {
        case 'a': return encode(33, 25, 0, 0);
        case 'b': return encode(257, 129, 1, 0);
        case 'c': return encode(65, 49, 0, 1);
        case 'd': return encode(79, 43, 0, 0);
        default: return 1;
    }
}
