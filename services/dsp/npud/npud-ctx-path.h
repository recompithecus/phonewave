/* CTX_LOAD requests without QNN: the payload, the allowed model
 * directories, and tensor sizes. Host tests cover this file
 * (tests/test_ctx_path.c); npud-ctx.c uses it. */
#ifndef NPUD_CTX_PATH_H
#define NPUD_CTX_PATH_H

#include <stddef.h>
#include <stdint.h>

#define NPUD_MAX_MODEL_DIRS 8
#define NPUD_MODEL_MAX_BYTES (256ull << 20) /* larger files are refused */

/* The model directories npud loads context binaries from (--models). */
struct npud_model_dirs {
	unsigned n;
	const char *dir[NPUD_MAX_MODEL_DIRS];
};

/* A parsed CTX_LOAD payload. */
struct npud_ctx_ref {
	uint32_t flags;    /* NPUD_CTX_LOAD_* */
	char path[1024];   /* the model reference, NUL-terminated ("" with an fd) */
};

/* Adds DIR; returns 0, or -ENOSPC when NPUD_MAX_MODEL_DIRS are set. */
int npud_model_dirs_add(struct npud_model_dirs *d, const char *dir);

/* 1 when NAME[0..len) is a model name: [A-Za-z0-9._-]{1,128}, not
 * starting with '.'. */
int npud_model_name_ok(const char *name, size_t len);

/* Checks a CTX_LOAD payload of len bytes (req.flags) and fills ref.
 * Returns 0 or -EINVAL. */
int npud_ctx_parse_load(const void *payload, size_t len, struct npud_ctx_ref *ref);

/* Opens the context binary that ref names, read-only. passed_fd is the fd
 * that came with the request (-1 for none); it is never closed here.
 * Returns an fd of a regular file of at most NPUD_MODEL_MAX_BYTES (size in
 * *size), or -ENOENT, -EACCES, -EINVAL, -EFBIG. */
int npud_ctx_open_model(const struct npud_model_dirs *d, const struct npud_ctx_ref *ref,
			int passed_fd, uint64_t *size);

/* Bytes of one element of Qnn_DataType_t dtype (1, 2, 4 or 8); 0 for
 * types npud cannot share (sub-byte, string, undefined). */
unsigned npud_dtype_size(uint32_t dtype);

/* Logical bytes of a dense tensor; returns 0 or -EINVAL (bad dtype, rank
 * 0 or > NPUD_CTX_MAX_RANK, a 0 dimension, or more than 1 GiB). */
int npud_tensor_bytes(uint32_t dtype, const uint32_t *dims, uint32_t rank, uint64_t *out);

#endif /* NPUD_CTX_PATH_H */
