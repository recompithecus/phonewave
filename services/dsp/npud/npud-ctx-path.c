/* CTX_LOAD requests without QNN: the payload, the allowed model
 * directories, and tensor sizes (npud-ctx-path.h). */
#define _GNU_SOURCE
#include "npud-ctx-path.h"
#include "npud-proto.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int npud_model_dirs_add(struct npud_model_dirs *d, const char *dir)
{
	if (d->n >= NPUD_MAX_MODEL_DIRS)
		return -ENOSPC;
	d->dir[d->n++] = dir;
	return 0;
}

int npud_model_name_ok(const char *name, size_t len)
{
	if (len == 0 || len > 128 || name[0] == '.')
		return 0;
	for (size_t i = 0; i < len; i++) {
		char c = name[i];
		int ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
			 (c >= '0' && c <= '9') || c == '.' || c == '_' || c == '-';
		if (!ok)
			return 0;
	}
	return 1;
}

int npud_ctx_parse_load(const void *payload, size_t len, struct npud_ctx_ref *ref)
{
	struct npud_ctx_load hdr;
	if (len < sizeof(hdr) || len > NPUD_CTX_MAX_PAYLOAD)
		return -EINVAL;
	memcpy(&hdr, payload, sizeof(hdr));
	if ((hdr.flags & ~NPUD_CTX_LOAD_FD) || hdr.reserved[0] || hdr.reserved[1])
		return -EINVAL;
	if (hdr.path_len != len - sizeof(hdr) || hdr.path_len >= sizeof(ref->path))
		return -EINVAL;
	const char *p = (const char *)payload + sizeof(hdr);
	if (memchr(p, '\0', hdr.path_len))
		return -EINVAL;
	if (!(hdr.flags & NPUD_CTX_LOAD_FD) && hdr.path_len == 0)
		return -EINVAL;
	ref->flags = hdr.flags;
	memcpy(ref->path, p, hdr.path_len);
	ref->path[hdr.path_len] = '\0';
	return 0;
}

/* 1 when the resolved path REAL lies inside directory DIR (resolved too). */
static int path_inside(const char *real, const char *dir)
{
	char rd[PATH_MAX];
	if (!realpath(dir, rd))
		return 0;
	size_t n = strlen(rd);
	if (n == 1)
		return real[0] == '/';
	return strncmp(real, rd, n) == 0 && real[n] == '/';
}

static int path_allowed(const struct npud_model_dirs *d, const char *real)
{
	for (unsigned i = 0; i < d->n; i++) {
		if (path_inside(real, d->dir[i]))
			return 1;
	}
	return 0;
}

/* Checks that fd is a regular file of a sane size; returns fd or -errno
 * (and closes fd when close_on_error). */
static int check_file(int fd, int close_on_error, uint64_t *size)
{
	struct stat st;
	int rc = 0;
	if (fstat(fd, &st) < 0)
		rc = -errno;
	else if (!S_ISREG(st.st_mode) || st.st_size <= 0)
		rc = -EINVAL;
	else if ((uint64_t)st.st_size > NPUD_MODEL_MAX_BYTES)
		rc = -EFBIG;
	if (rc < 0) {
		if (close_on_error)
			close(fd);
		return rc;
	}
	*size = (uint64_t)st.st_size;
	return fd;
}

static int open_by_name(const struct npud_model_dirs *d, const char *name, uint64_t *size)
{
	if (!npud_model_name_ok(name, strlen(name)))
		return -EINVAL;
	for (unsigned i = 0; i < d->n; i++) {
		char p[PATH_MAX];
		if (snprintf(p, sizeof(p), "%s/%s.bin", d->dir[i], name) >= (int)sizeof(p))
			continue;
		int fd = open(p, O_RDONLY | O_CLOEXEC);
		if (fd >= 0)
			return check_file(fd, 1, size);
	}
	return -ENOENT;
}

static int open_by_path(const struct npud_model_dirs *d, const char *path, uint64_t *size)
{
	char real[PATH_MAX];
	if (!realpath(path, real))
		return errno == ENOENT ? -ENOENT : -EACCES;
	if (!path_allowed(d, real))
		return -EACCES;
	int fd = open(real, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
	if (fd < 0)
		return -errno;
	return check_file(fd, 1, size);
}

/* The client's fd: its file must resolve inside an allowed directory, and
 * the path must still name the same file. Returns a dup of it. */
static int open_by_fd(const struct npud_model_dirs *d, int passed_fd, uint64_t *size)
{
	if (passed_fd < 0)
		return -EINVAL;
	char link[64], real[PATH_MAX];
	snprintf(link, sizeof(link), "/proc/self/fd/%d", passed_fd);
	ssize_t n = readlink(link, real, sizeof(real) - 1);
	if (n <= 0)
		return -EACCES;
	real[n] = '\0';
	struct stat a, b;
	if (real[0] != '/' || !path_allowed(d, real) || fstat(passed_fd, &a) < 0 ||
	    stat(real, &b) < 0 || a.st_dev != b.st_dev || a.st_ino != b.st_ino)
		return -EACCES;
	int fd = fcntl(passed_fd, F_DUPFD_CLOEXEC, 0);
	if (fd < 0)
		return -errno;
	return check_file(fd, 1, size);
}

int npud_ctx_open_model(const struct npud_model_dirs *d, const struct npud_ctx_ref *ref,
			int passed_fd, uint64_t *size)
{
	if (ref->flags & NPUD_CTX_LOAD_FD)
		return open_by_fd(d, passed_fd, size);
	if (ref->path[0] == '/')
		return open_by_path(d, ref->path, size);
	return open_by_name(d, ref->path, size);
}

unsigned npud_dtype_size(uint32_t dtype)
{
	uint32_t kind = dtype >> 8, bits = dtype & 0xffu;
	if (kind > 5) /* 6: string; 0x7fffff: undefined */
		return 0;
	switch (bits) {
	case 0x08: return 1;
	case 0x16: return 2;
	case 0x26: return kind == 2 ? 2 : 0; /* BFLOAT_16 */
	case 0x32: return 4;
	case 0x64: return 8;
	default: return 0; /* 2- and 4-bit types are packed */
	}
}

int npud_tensor_bytes(uint32_t dtype, const uint32_t *dims, uint32_t rank, uint64_t *out)
{
	unsigned es = npud_dtype_size(dtype);
	if (!es || rank == 0 || rank > NPUD_CTX_MAX_RANK)
		return -EINVAL;
	uint64_t n = es;
	for (uint32_t i = 0; i < rank; i++) {
		if (dims[i] == 0)
			return -EINVAL;
		n *= dims[i];
		if (n > (1ull << 30))
			return -EINVAL;
	}
	*out = n;
	return 0;
}
