#include <stdint.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "libavcodec/avcodec.h"
#include "libavformat/avformat.h"
#include "libavutil/intreadwrite.h"
#include "libavutil/log.h"
#include "opus.h"

#define MAX_REQUEST (1U << 20)
#define MAX_OUTPUT (64U << 20)

static const enum AVCodecID codecs[] = {
    AV_CODEC_ID_NONE, AV_CODEC_ID_PCM_U8, AV_CODEC_ID_PCM_S16LE,
    AV_CODEC_ID_PCM_S24LE, AV_CODEC_ID_PCM_S32LE, AV_CODEC_ID_PCM_F32LE,
    AV_CODEC_ID_FLAC, AV_CODEC_ID_MP3, AV_CODEC_ID_VORBIS, AV_CODEC_ID_OPUS,
    AV_CODEC_ID_AAC,
};

extern int decode_symphonia_mp3(const uint8_t *input, size_t size, AVIOContext *out);

static int read_field(const uint8_t **input, size_t *remaining, uint32_t *value) {
    if (*remaining < 4)
        return 0;
    *value = AV_RB32(*input);
    *input += 4;
    *remaining -= 4;
    return 1;
}

static int write_frame(AVIOContext *out, const AVFrame *frame) {
    int channels = frame->ch_layout.nb_channels;
    int planar = av_sample_fmt_is_planar(frame->format);
    enum AVSampleFormat format = av_get_packed_sample_fmt(frame->format);
    int width = av_get_bytes_per_sample(format);
    if (frame->sample_rate <= 0 || channels <= 0 || channels > 64 ||
        frame->nb_samples <= 0 || avio_tell(out) + 12LL + 4LL * channels * frame->nb_samples > MAX_OUTPUT)
        return 0;
    avio_wb32(out, frame->sample_rate);
    avio_wb32(out, channels);
    avio_wb32(out, frame->nb_samples);
    for (int sample = 0; sample < frame->nb_samples; ++sample) {
        for (int channel = 0; channel < channels; ++channel) {
            const uint8_t *data = planar
                ? frame->extended_data[channel] + sample * width
                : frame->data[0] + (sample * channels + channel) * width;
            float value;
            switch (format) {
                case AV_SAMPLE_FMT_U8:
                    value = (data[0] - 128) * (data[0] < 128 ? 0x1p-7f : 1.0f / 127.0f);
                    break;
                case AV_SAMPLE_FMT_S16: {
                    int16_t input = AV_RN16(data);
                    value = input * (input < 0 ? 0x1p-15f : 1.0f / 32767.0f);
                    break;
                }
                case AV_SAMPLE_FMT_S32:
                    value = (int32_t)AV_RN32(data) * 0x1p-31f;
                    break;
                case AV_SAMPLE_FMT_FLT:
                    avio_wb32(out, AV_RN32(data));
                    continue;
                default:
                    return 0;
            }
            uint32_t bits;
            memcpy(&bits, &value, sizeof(bits));
            avio_wb32(out, bits);
        }
    }
    return 1;
}

static int decode(const uint8_t *input, size_t remaining, AVIOContext *out) {
    if (remaining == 0 || input[0] == 0 || input[0] >= sizeof(codecs) / sizeof(*codecs))
        return 0;
    enum AVCodecID id = codecs[*input++];
    --remaining;
    uint32_t rate, channels, extra;
    if (!read_field(&input, &remaining, &rate) ||
        !read_field(&input, &remaining, &channels) ||
        !read_field(&input, &remaining, &extra) ||
        rate < 3000 || rate > 192000 || channels == 0 || channels > 8 || extra >= remaining)
        return 0;
    const AVCodec *codec = avcodec_find_decoder(id);
    if (!codec)
        return 0;
    AVCodecContext *context = avcodec_alloc_context3(codec);
    AVPacket *packet = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    int success = 0;
    if (!context || !packet || !frame)
        goto end;
    context->sample_rate = rate;
    if (id == AV_CODEC_ID_OPUS)
        context->request_sample_fmt = AV_SAMPLE_FMT_FLT;
    av_channel_layout_default(&context->ch_layout, channels);
    context->thread_count = 1;
    if (extra) {
        context->extradata = av_mallocz(extra + AV_INPUT_BUFFER_PADDING_SIZE);
        if (!context->extradata)
            goto end;
        memcpy(context->extradata, input, extra);
        context->extradata_size = extra;
        input += extra;
        remaining -= extra;
    }
    if (avcodec_open2(context, codec, NULL) < 0)
        goto end;
    avio_w8(out, 1);
    while (remaining) {
        uint32_t size;
        if (!read_field(&input, &remaining, &size) || !size || size > remaining || av_new_packet(packet, size) < 0)
            goto end;
        memcpy(packet->data, input, size);
        input += size;
        remaining -= size;
        if (avcodec_send_packet(context, packet) < 0)
            goto end;
        av_packet_unref(packet);
        int status;
        while ((status = avcodec_receive_frame(context, frame)) == 0) {
            if (!write_frame(out, frame))
                goto end;
            av_frame_unref(frame);
        }
        if (status != AVERROR(EAGAIN))
            goto end;
        avio_wb32(out, 0);
    }
    success = 1;
end:
    av_frame_free(&frame);
    av_packet_free(&packet);
    avcodec_free_context(&context);
    return success;
}

static int encode_opus(const uint8_t *input, size_t remaining, AVIOContext *out, int fixture_frames) {
    uint32_t channels, bitrate;
    if (!read_field(&input, &remaining, &channels) ||
        !read_field(&input, &remaining, &bitrate) ||
        (channels != 1 && channels != 2) || bitrate < 500 || bitrate > 512000)
        return 0;
    int frames = fixture_frames ? fixture_frames : 960;
    size_t frame_samples = frames * channels;
    size_t frame_bytes = frame_samples * 4;
    if (!remaining || remaining % frame_bytes)
        return 0;
    int status = 0;
    OpusEncoder *encoder = opus_encoder_create(48000, channels, OPUS_APPLICATION_AUDIO, &status);
    if (!encoder || status != OPUS_OK)
        return 0;
    int success = 0;
    if (opus_encoder_ctl(encoder, OPUS_SET_BITRATE(bitrate)) != OPUS_OK ||
        (fixture_frames && opus_encoder_ctl(encoder, OPUS_SET_FORCE_CHANNELS(channels)) != OPUS_OK))
        goto end;
    avio_w8(out, 1);
    while (remaining) {
        float samples[1920];
        for (size_t index = 0; index < frame_samples; ++index) {
            uint32_t bits = AV_RB32(input + index * 4);
            memcpy(&samples[index], &bits, sizeof(bits));
            if (!isfinite(samples[index]) || samples[index] < -1.0f || samples[index] > 1.0f)
                goto end;
        }
        uint8_t packet[1275];
        int length = opus_encode_float(encoder, samples, frames, packet, sizeof(packet));
        if (length <= 0)
            goto end;
        avio_wb32(out, length);
        avio_write(out, packet, length);
        input += frame_bytes;
        remaining -= frame_bytes;
    }
    success = 1;
end:
    opus_encoder_destroy(encoder);
    return success;
}

static int write_u32(uint32_t value) {
    uint8_t bytes[4];
    AV_WB32(bytes, value);
    return fwrite(bytes, 1, sizeof(bytes), stdout) == sizeof(bytes);
}

static int file_read(void *opaque, uint8_t *bytes, int size) {
    FILE *file = opaque;
    size_t count = fread(bytes, 1, size, file);
    return count ? (int)count : ferror(file) ? AVERROR(EIO) : AVERROR_EOF;
}

static int64_t file_seek(void *opaque, int64_t offset, int whence) {
    FILE *file = opaque;
    if (whence != SEEK_SET && whence != SEEK_CUR && whence != SEEK_END)
        return AVERROR(ENOSYS);
    return fseeko(file, offset, whence) ? AVERROR(EIO) : ftello(file);
}

static int packetize(const char *path, unsigned int limit) {
    FILE *file = fopen(path, "rb");
    if (!file)
        return EXIT_FAILURE;
    AVFormatContext *format = avformat_alloc_context();
    uint8_t *buffer = av_malloc(4096);
    AVIOContext *io = buffer ? avio_alloc_context(buffer, 4096, 0, file, file_read, NULL, file_seek) : NULL;
    AVPacket *packet = av_packet_alloc();
    int success = 0;
    if (!format || !io || !packet)
        goto end;
    format->pb = io;
    if (avformat_open_input(&format, NULL, NULL, NULL) < 0 ||
        avformat_find_stream_info(format, NULL) < 0)
        goto end;
    int stream = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (stream < 0)
        goto end;
    AVCodecParameters *parameters = format->streams[stream]->codecpar;
    unsigned int id = 1;
    while (id < sizeof(codecs) / sizeof(*codecs) && codecs[id] != parameters->codec_id)
        ++id;
    if (id == sizeof(codecs) / sizeof(*codecs) ||
        putchar(id) == EOF || !write_u32(parameters->sample_rate) ||
        !write_u32(parameters->ch_layout.nb_channels) ||
        !write_u32(parameters->extradata_size))
        goto end;
    if (parameters->extradata_size) {
        if (parameters->codec_id == AV_CODEC_ID_OPUS && parameters->extradata_size >= 19) {
            parameters->extradata[10] = 0;
            parameters->extradata[11] = 0;
        }
        if (fwrite(parameters->extradata, 1, parameters->extradata_size, stdout) != (size_t)parameters->extradata_size)
            goto end;
    }
    unsigned int written = 0;
    while ((!limit || written < limit) && av_read_frame(format, packet) >= 0) {
        if (packet->stream_index == stream && packet->size) {
            if (!write_u32(packet->size) ||
                fwrite(packet->data, 1, packet->size, stdout) != (size_t)packet->size)
                goto end;
            ++written;
        }
        av_packet_unref(packet);
    }
    success = written != 0 && fflush(stdout) == 0;
end:
    av_packet_free(&packet);
    avformat_close_input(&format);
    if (io)
        av_freep(&io->buffer);
    else
        av_free(buffer);
    avio_context_free(&io);
    fclose(file);
    return success ? EXIT_SUCCESS : EXIT_FAILURE;
}

int main(int argc, char **argv) {
    av_log_set_level(AV_LOG_QUIET);
    if (argc == 4 && strcmp(argv[1], "--packetize") == 0)
        return packetize(argv[2], strtoul(argv[3], NULL, 10));
    int opus_fixture = 0;
    if ((argc == 2 || argc == 3) && strcmp(argv[1], "--opus-fixture") == 0) {
        if (argc == 2 || !strcmp(argv[2], "960"))
            opus_fixture = 960;
        else if (!strcmp(argv[2], "480"))
            opus_fixture = 480;
        else if (!strcmp(argv[2], "240"))
            opus_fixture = 240;
        else if (!strcmp(argv[2], "120"))
            opus_fixture = 120;
    }
    int ffmpeg_mp3 = argc == 2 && strcmp(argv[1], "--ffmpeg-mp3") == 0;
    if (argc != 1 && !opus_fixture && !ffmpeg_mp3)
        return EXIT_FAILURE;
    uint8_t header[4];
    if (fread(header, 1, 4, stdin) != 4 || memcmp(header, "MGB1", 4) ||
        fwrite(header, 1, 4, stdout) != 4 || fflush(stdout))
        return EXIT_FAILURE;
    size_t count;
    while ((count = fread(header, 1, sizeof(header), stdin))) {
        uint32_t size = AV_RB32(header);
        if (count != 4 || size > MAX_REQUEST)
            return EXIT_FAILURE;
        uint8_t *input = malloc(size ? size : 1);
        AVIOContext *out = NULL;
        if (!input || fread(input, 1, size, stdin) != size || avio_open_dyn_buf(&out) < 0) {
            free(input);
            return EXIT_FAILURE;
        }
        int success;
        if (size && input[0] == 11)
            success = encode_opus(input + 1, size - 1, out, opus_fixture);
        else if (size && input[0] == 7 && !opus_fixture && !ffmpeg_mp3)
            success = decode_symphonia_mp3(input + 1, size - 1, out);
        else
            success = !opus_fixture && decode(input, size, out);
        free(input);
        uint8_t *bytes = NULL;
        int output_size = avio_close_dyn_buf(out, &bytes);
        int sent = success
            ? output_size > 0 && write_u32(output_size) &&
                fwrite(bytes, 1, output_size, stdout) == (size_t)output_size
            : write_u32(1) && putchar(0) != EOF;
        av_free(bytes);
        if (!sent || fflush(stdout))
            return EXIT_FAILURE;
    }
    return ferror(stdin) ? EXIT_FAILURE : EXIT_SUCCESS;
}
