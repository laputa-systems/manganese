#include "decoder.h"
#include <dav1d/dav1d.h>
#include <errno.h>
#include <string.h>

static int drain(Dav1dContext *ctx, Emit emit, void *user) {
    Dav1dPicture p = {0};
    int status;
    while (!(status = dav1d_get_picture(ctx, &p))) {
        const Dav1dSequenceHeader *seq = p.seq_hdr;
        Picture frame = {
            {p.data[0], p.data[1], p.data[2]}, {p.stride[0], p.stride[1], p.stride[1]},
            p.p.w, p.p.h, p.p.bpc, seq->pri, seq->trc, seq->mtrx, seq->color_range, p.m.timestamp
        };
        int ok = p.p.layout == DAV1D_PIXEL_LAYOUT_I420 && emit(user, &frame);
        dav1d_picture_unref(&p);
        if (!ok) return 0;
    }
    return status == DAV1D_ERR(EAGAIN);
}

int ENTRY(unsigned variant, const Packet *packets, size_t count, Emit emit, void *user) {
    Dav1dSettings settings;
    dav1d_default_settings(&settings);
    settings.n_threads = settings.max_frame_delay = 1;
    settings.all_layers = 0;
    settings.frame_size_limit = 1 << 20;
    settings.logger.callback = NULL;
    Dav1dContext *ctx = NULL;
    if (variant || dav1d_open(&ctx, &settings)) return 0;
    int ok = 1;
    for (size_t i = 0; ok && i < count; ++i) {
        Dav1dData data = {0};
        uint8_t *dest = dav1d_data_create(&data, packets[i].size);
        if (!dest) { ok = 0; break; }
        memcpy(dest, packets[i].data, packets[i].size);
        data.m.timestamp = i;
        int status;
        while ((status = dav1d_send_data(ctx, &data)) == DAV1D_ERR(EAGAIN)) {
            if (!drain(ctx, emit, user)) break;
        }
        dav1d_data_unref(&data);
        ok = status == 0 && drain(ctx, emit, user);
    }
    ok = ok && drain(ctx, emit, user);
    dav1d_close(&ctx);
    return ok;
}
