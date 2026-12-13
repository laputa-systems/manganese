#define _GNU_SOURCE
#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

extern void *mn_pa_malloc(size_t);

static char *transfer(char *owned, size_t bytes) {
    char *copy = mn_pa_malloc(bytes);
    if (copy)
        memcpy(copy, owned, bytes);
    free(owned);
    if (!copy)
        errno = ENOMEM;
    return copy;
}

static char *transfer_string(char *value) {
    return value ? transfer(value, strlen(value) + 1) : NULL;
}

char *mn_pa_strdup(const char *s) {
    return transfer_string(strdup(s));
}

char *mn_pa_realpath(const char *path, char *buffer) {
    char *value = realpath(path, buffer);
    return buffer ? value : transfer_string(value);
}

char *mn_pa_getcwd(char *buffer, size_t size) {
    char *value = getcwd(buffer, size);
    return buffer ? value : transfer_string(value);
}

int mn_pa_vasprintf(char **out, const char *format, va_list args) {
    char *value;
    int count = vasprintf(&value, format, args);
    *out = count < 0 ? NULL : transfer(value, (size_t)count + 1);
    return *out ? count : -1;
}

extern int manganese_renderer_font(const char *);
extern FILE *__real_fopen(const char *, const char *);
extern int __real_access(const char *, int);

FILE *__wrap_fopen(const char *path, const char *mode) {
    if (!strcmp(mode, "rb") || !strcmp(mode, "r")) {
        int fd = manganese_renderer_font(path);
        if (fd >= 0) {
            FILE *stream = fdopen(fd, mode);
            if (!stream)
                close(fd);
            return stream;
        }
    }
    return __real_fopen(path, mode);
}

int __wrap_access(const char *path, int mode) {
    if (mode == R_OK) {
        int fd = manganese_renderer_font(path);
        if (fd >= 0)
            return close(fd);
    }
    return __real_access(path, mode);
}
