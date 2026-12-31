// Appended to the native socket harness only. Each fault is consumed once.
#include <errno.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

static int test_flag(const char *name, int consume)
{
    char path[512];
    snprintf(path, sizeof path, "%s/%s", getenv("UMTP_TEST_DIR"), name);
    return (consume ? unlink(path) : access(path, F_OK)) == 0;
}

static void mark(const char *name)
{
    char path[512];
    snprintf(path, sizeof path, "%s/%s", getenv("UMTP_TEST_DIR"), name);
    int fd = open(path, O_CREAT | O_WRONLY, 0600);
    if (fd >= 0) close(fd);
}

static void before_read(int fd)
{
    if (fd == test_out && test_flag("observe-read", 1)) mark("waiting");
}

ssize_t write(int fd, const void *buf, size_t n)
{
    struct stat st;
    if (fd == test_in) {
        if (test_flag(n ? "fail-data" : "fail-zlp", 1)) {
            errno = EIO;
            return -1;
        }
        if (n && test_flag("short-data", 1)) return syscall(SYS_write, fd, buf, n - 1);
    }
    ssize_t result = syscall(SYS_write, fd, buf, n);
    int saved = errno;
    if (fd > 2 && !fstat(fd, &st) && S_ISREG(st.st_mode) && test_flag("delay-write", 1)) {
        mark("writing");
        while (!test_flag("resume", 1)) usleep(1000);
    }
    errno = saved;
    return result;
}

static int fail_source(int fd)
{
    struct stat st;
    return fd > 2 && !fstat(fd, &st) && S_ISREG(st.st_mode) && test_flag("fail-source", 1);
}
