#include "decoder.h"
#include <libavcodec/avcodec.h>
#include <libavcodec/codec_internal.h>
#include <string.h>

extern const FFCodec ff_h264_decoder;

int ENTRY(unsigned variant, const Packet *packets, size_t count, Emit emit, void *user) {
    const AVCodec *decoder = &ff_h264_decoder.p;
    AVCodecContext *ctx = avcodec_alloc_context3(decoder);
    AVFrame *p = av_frame_alloc();
    AVPacket *packet = av_packet_alloc();
    int ok = 0;
    if (variant || !ctx || !p || !packet) goto done;
    ctx->thread_count = 1;
    ctx->max_pixels = 1 << 20;
    if (avcodec_open2(ctx, decoder, NULL) < 0) goto done;
    for (size_t i = 0; i <= count; ++i) {
        if (i < count) {
            if (av_new_packet(packet, packets[i].size) < 0) goto done;
            memcpy(packet->data, packets[i].data, packets[i].size);
            packet->pts = i;
        }
        if (avcodec_send_packet(ctx, i == count ? NULL : packet) < 0) goto done;
        av_packet_unref(packet);
        int status;
        while (!(status = avcodec_receive_frame(ctx, p))) {
            if (p->format != AV_PIX_FMT_YUV420P && p->format != AV_PIX_FMT_YUVJ420P
                && p->format != AV_PIX_FMT_YUV420P10LE) goto done;
            Picture frame = {
                {p->data[0], p->data[1], p->data[2]}, {p->linesize[0], p->linesize[1], p->linesize[2]},
                p->width, p->height, p->format == AV_PIX_FMT_YUV420P10LE ? 10 : 8,
                p->color_primaries, p->color_trc, p->colorspace, p->color_range, p->pts
            };
            if (!emit(user, &frame)) goto done;
        }
        if (status != (i == count ? AVERROR_EOF : AVERROR(EAGAIN))) goto done;
    }
    ok = 1;
done:
    av_packet_free(&packet);
    av_frame_free(&p);
    avcodec_free_context(&ctx);
    return ok;
}
