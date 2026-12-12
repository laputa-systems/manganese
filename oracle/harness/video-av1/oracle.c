#define _POSIX_C_SOURCE 200809L
#include <dav1d/dav1d.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { MAX_RECORD = 1 << 20, MAX_PIXELS = 1 << 20, MAX_FRAMES = 8 };

static uint32_t read_u32(const uint8_t *p) {
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

static void write_int(FILE *file, uint64_t value, int bytes) {
    for (int shift = (bytes - 1) * 8; shift >= 0; shift -= 8)
        fputc((uint8_t)(value >> shift), file);
}

static void write_picture(FILE *out, const Dav1dPicture *p) {
    write_int(out, p->m.timestamp, 8);
    write_int(out, p->p.w, 4);
    write_int(out, p->p.h, 4);
    fputc(p->p.layout, out);
    fputc(p->p.bpc, out);
    for (int i = 0; i < 3 && p->data[i]; i++) {
        int shift_w = i && p->p.layout <= DAV1D_PIXEL_LAYOUT_I422;
        int shift_h = i && p->p.layout == DAV1D_PIXEL_LAYOUT_I420;
        int row_bytes = ((p->p.w + shift_w) >> shift_w) * (p->p.bpc > 8 ? 2 : 1);
        int height = (p->p.h + shift_h) >> shift_h;
        for (int row = 0; row < height; row++)
            fwrite((uint8_t *)p->data[i] + row * p->stride[i != 0], 1, row_bytes, out);
    }
}

static int receive(Dav1dContext *decoder, FILE *out, unsigned *frames) {
    Dav1dPicture picture = {0};
    int status = dav1d_get_picture(decoder, &picture);
    if (status == 0) {
        if (++*frames <= MAX_FRAMES)
            write_picture(out, &picture);
        dav1d_picture_unref(&picture);
    }
    return status;
}

static int decode(const uint8_t *input, size_t length, FILE *out, unsigned *frames) {
    if (length <= 2 || input[0] > 1 || input[1] > 31)
        return -1;

    Dav1dSettings settings;
    dav1d_default_settings(&settings);
    settings.n_threads = 1;
    settings.max_frame_delay = 1;
    settings.apply_grain = input[0];
    settings.operating_point = input[1];
    settings.all_layers = 0;
    settings.frame_size_limit = MAX_PIXELS;
    settings.logger.callback = NULL;
    Dav1dContext *decoder = NULL;
    int status = dav1d_open(&decoder, &settings);
    if (status < 0)
        return status;

    int64_t timestamp = 0;
    size_t cursor = 2;
    while (cursor < length) {
        status = -1;
        if (length - cursor < 4)
            goto done;
        uint32_t size = read_u32(input + cursor);
        cursor += 4;
        if (!size || size > length - cursor)
            goto done;
        Dav1dData packet = {0};
        uint8_t *data = dav1d_data_create(&packet, size);
        if (!data)
            goto done;
        memcpy(data, input + cursor, size);
        cursor += size;
        packet.m.timestamp = timestamp++;

        while ((status = dav1d_send_data(decoder, &packet)) == DAV1D_ERR(EAGAIN)) {
            status = receive(decoder, out, frames);
            if (status < 0)
                break;
        }
        dav1d_data_unref(&packet);
        if (status < 0)
            goto done;
        do {
            status = receive(decoder, out, frames);
        } while (status == 0);
        if (status != DAV1D_ERR(EAGAIN))
            goto done;
    }

    do {
        status = receive(decoder, out, frames);
    } while (status == 0);
    if (status == DAV1D_ERR(EAGAIN))
        status = *frames > MAX_FRAMES ? -1 : 0;

done:
    dav1d_close(&decoder);
    return status;
}

int main(void) {
    uint8_t record[4];
    if (fread(record, 1, 4, stdin) != 4 || memcmp(record, "MGB1", 4) != 0)
        return 1;
    if (fwrite(record, 1, 4, stdout) != 4 || fflush(stdout))
        return 1;
    size_t received;
    while ((received = fread(record, 1, 4, stdin))) {
        uint32_t length = read_u32(record);
        if (received != 4 || length > MAX_RECORD)
            return 1;
        uint8_t *input = malloc(length ? length : 1);
        if (!input)
            return 1;
        if (fread(input, 1, length, stdin) != length) {
            free(input);
            return 1;
        }
        char *output = NULL;
        size_t size = 0;
        FILE *out = open_memstream(&output, &size);
        if (!out) {
            free(input);
            return 1;
        }
        unsigned frames = 0;
        int status = decode(input, length, out, &frames);
        free(input);
        if (fclose(out)) {
            free(output);
            return 1;
        }
        write_int(stdout, status == 0 ? size + 2 : 1, 4);
        fputc(status == 0, stdout);
        if (status == 0) {
            fputc(frames, stdout);
            fwrite(output, 1, size, stdout);
        }
        free(output);
        if (fflush(stdout))
            return 1;
    }
    return ferror(stdin) != 0;
}
