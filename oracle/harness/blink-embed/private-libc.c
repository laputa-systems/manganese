#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/syscall.h>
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

extern ssize_t __real_recv(int, void *, size_t, int);

ssize_t __wrap_recv(int fd, void *buffer, size_t length, int flags) {
    if (!flags && length)
        return read(fd, buffer, length);
    return __real_recv(fd, buffer, length, flags);
}

extern int __real_epoll_ctl(int, int, int, struct epoll_event *);

int __wrap_epoll_ctl(int epoll, int op, int fd, struct epoll_event *event) {
    if (op == EPOLL_CTL_MOD && event && event->events == (EPOLLIN | EPOLLONESHOT)) {
        if (__real_epoll_ctl(epoll, EPOLL_CTL_DEL, fd, NULL) < 0)
            return -1;
        op = EPOLL_CTL_ADD;
    }
    return __real_epoll_ctl(epoll, op, fd, event);
}

extern sighandler_t __real_signal(int, sighandler_t);

sighandler_t __wrap_signal(int signo, sighandler_t handler) {
    if (signo != SIGPIPE || handler != SIG_DFL)
        return __real_signal(signo, handler);
    struct sigaction previous;
    // Linux x86-64 kernel layout. SIG_DFL never returns through a restorer.
    const struct {
        sighandler_t handler;
        unsigned long flags;
        void (*restorer)(void);
        unsigned long mask;
    } reset = {SIG_DFL, SA_RESTART | 0x04000000UL, NULL, 0};
    if (sigaction(signo, NULL, &previous) ||
        syscall(SYS_rt_sigaction, signo, &reset, NULL, sizeof(reset.mask)))
        return SIG_ERR;
    return previous.sa_handler;
}

extern int __real_fcntl(int, int, ...);

// The prepared bridge still requests WRITE for font memfds. Remove this adapter
// once the private archive is regenerated from the size-sealing bridge.
int manganese_add_seals(int fd, int command, int seals) {
    if (seals == (F_SEAL_GROW | F_SEAL_SHRINK | F_SEAL_SEAL | F_SEAL_WRITE)) {
        char path[64], target[64];
        static const char font[] = "/memfd:manganese-font (deleted)";
        snprintf(path, sizeof(path), "/proc/self/fd/%d", fd);
        if (readlink(path, target, sizeof(target)) == sizeof(font) - 1 &&
            !memcmp(target, font, sizeof(font) - 1))
            seals &= ~F_SEAL_WRITE;
    }
    return __real_fcntl(fd, command, seals);
}

// Preserve all variadic arguments of unrelated fcntl commands on x86-64.
__asm__(".text\n"
        ".globl __wrap_fcntl\n"
        ".type __wrap_fcntl,@function\n"
        "__wrap_fcntl:\n"
        "cmpl $1033, %esi\n"
        "je manganese_add_seals\n"
        "jmp __real_fcntl\n"
        ".size __wrap_fcntl,.-__wrap_fcntl\n");
_Static_assert(F_ADD_SEALS == 1033, "Linux x86-64 F_ADD_SEALS");
