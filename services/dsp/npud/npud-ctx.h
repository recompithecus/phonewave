/* npud's prebuilt context binaries: CTX_LOAD, CTX_RUN, CTX_UNLOAD
 * (npud-proto.h, protocol version 3). */
#ifndef NPUD_CTX_H
#define NPUD_CTX_H

#include "npud-proto.h"

#include <stddef.h>

struct ctx_session;

/* The contexts one connection loaded. */
struct ctx_set {
	struct ctx_session *s[NPUD_CTX_MAX_PER_CLIENT];
};

/* Opens libQnnSystem (QNN_DIR or the library path) to read context
 * binaries. Without it npud runs and CTX_LOAD answers -EIO. */
void ctx_init(const char *qnn_dir);

/* Adds an allowed model directory (--models); 0 or -ENOSPC. */
int ctx_add_model_dir(const char *dir);

/* Allowed model directories for the log, ", "-separated. */
void ctx_model_dirs_str(char *out, size_t cap);

/* Each handler answers on cfd. rt_busy: a real-time session (FSR 4, frame
 * generation) holds the NPU. passed_fd: the fd that came with the request,
 * or -1; the caller closes it. Returns 0, or a negative errno when the
 * connection must close. */
int ctx_handle_load(int cfd, struct ctx_set *set, const struct npud_req *req,
		    int passed_fd, int rt_busy);
int ctx_handle_run(int cfd, struct ctx_set *set, const struct npud_req *req, int rt_busy);
int ctx_handle_unload(int cfd, struct ctx_set *set, const struct npud_req *req);

/* Frees every context in set. */
void ctx_unload_all(struct ctx_set *set);

#endif /* NPUD_CTX_H */
