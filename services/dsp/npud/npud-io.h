/* npud's helpers without QNN: clocks, hashing, socket I/O and directories
 * (npud-util.c). Host tests link npud-util.c with this header only. */
#ifndef NPUD_IO_H
#define NPUD_IO_H

#include "npud-proto.h"

#include <stddef.h>
#include <stdint.h>

double now_sec(void);
uint64_t now_ns(void);
uint64_t fnv1a64(const uint8_t *p, size_t n);
size_t align4096(size_t n);
int read_full(int fd, void *buf, size_t len);
int write_full(int fd, const void *buf, size_t len);
/* Sends len bytes of buf in one sendmsg with nfds (<= 20) fds attached. */
int send_msg_fds(int fd, const void *buf, size_t len, const int *fds, int nfds);
int send_rsp_fds(int fd, const struct npud_rsp *rsp, const int *fds, int nfds);
/* Reads one request header; *passed_fd gets an fd sent with it (SCM_RIGHTS),
 * or -1. Further fds are closed. Returns 0 or a negative errno. */
int recv_req(int fd, struct npud_req *req, int *passed_fd);
void ensure_dir(const char *path);

#endif /* NPUD_IO_H */
