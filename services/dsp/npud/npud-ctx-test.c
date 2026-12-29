/* Test client for npud's context-binary ops (protocol version 3).
 *   npud-ctx-test MODEL [RUNS] [IN_NAME=FILE]... [-o OUT_PREFIX]
 * MODEL: a model name, an absolute path, or @FILE to pass FILE as an fd.
 * Loads the model, prints its tensors, fills each input from FILE (zeros
 * otherwise), runs it RUNS times (default 10), prints the times, writes
 * each output to OUT_PREFIX.NAME.bin, and unloads.
 * Connects to NPUD_SOCKET (a filesystem socket), or /run/npud/socket, or
 * @denial-npud. Exit status: 0 ok, 3 npud busy (-EBUSY), 1 other errors.
 */
#define _GNU_SOURCE
#include "npud-proto.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/dma-buf.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define MAX_T NPUD_CTX_MAX_TENSORS

static double now_ms(void)
{
	struct timespec t;
	clock_gettime(CLOCK_MONOTONIC, &t);
	return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static int connect_npud(void)
{
	const char *env = getenv("NPUD_SOCKET");
	const char *paths[] = {env && *env ? env : NPUD_SOCK_PATH, NULL};
	for (int i = 0; i < 2; i++) {
		int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
		struct sockaddr_un a = {.sun_family = AF_UNIX};
		socklen_t len;
		if (paths[i]) {
			snprintf(a.sun_path, sizeof(a.sun_path), "%s", paths[i]);
			len = sizeof(a);
		} else {
			memcpy(a.sun_path + 1, NPUD_SOCK_NAME, strlen(NPUD_SOCK_NAME));
			len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + strlen(NPUD_SOCK_NAME));
		}
		if (connect(fd, (struct sockaddr *)&a, len) == 0)
			return fd;
		close(fd);
	}
	return -1;
}

static int read_full(int fd, void *buf, size_t len)
{
	uint8_t *p = buf;
	while (len > 0) {
		ssize_t n = recv(fd, p, len, 0);
		if (n <= 0)
			return n < 0 ? -errno : -EPIPE;
		p += n;
		len -= (size_t)n;
	}
	return 0;
}

/* Sends buf with an optional fd, then reads the reply header and up to
 * MAX_T fds; with len_rsp > the header (CTX_LOAD), also the info and the
 * tensors. Returns the number of fds or a negative errno. */
static int call(int s, const void *buf, size_t len, int pass_fd, void *rsp, size_t len_rsp, int *fds)
{
	struct iovec iov = {.iov_base = (void *)buf, .iov_len = len};
	union {
		char b[CMSG_SPACE(sizeof(int) * MAX_T)];
		struct cmsghdr align;
	} cb;
	struct msghdr m = {.msg_iov = &iov, .msg_iovlen = 1};
	memset(&cb, 0, sizeof(cb));
	if (pass_fd >= 0) {
		m.msg_control = cb.b;
		m.msg_controllen = CMSG_SPACE(sizeof(int));
		struct cmsghdr *c = CMSG_FIRSTHDR(&m);
		c->cmsg_level = SOL_SOCKET;
		c->cmsg_type = SCM_RIGHTS;
		c->cmsg_len = CMSG_LEN(sizeof(int));
		memcpy(CMSG_DATA(c), &pass_fd, sizeof(int));
	}
	if (sendmsg(s, &m, MSG_NOSIGNAL) != (ssize_t)len)
		return -EIO;
	iov.iov_base = rsp;
	iov.iov_len = sizeof(struct npud_rsp);
	memset(&m, 0, sizeof(m));
	m.msg_iov = &iov;
	m.msg_iovlen = 1;
	m.msg_control = cb.b;
	m.msg_controllen = sizeof(cb.b);
	ssize_t n = recvmsg(s, &m, MSG_CMSG_CLOEXEC);
	if (n <= 0)
		return -EPIPE;
	int nf = 0;
	for (struct cmsghdr *c = CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c)) {
		if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS) {
			nf = (int)((c->cmsg_len - CMSG_LEN(0)) / sizeof(int));
			memcpy(fds, CMSG_DATA(c), (size_t)nf * sizeof(int));
		}
	}
	if ((size_t)n < sizeof(struct npud_rsp) &&
	    read_full(s, (uint8_t *)rsp + n, sizeof(struct npud_rsp) - (size_t)n) < 0)
		return -EPIPE;
	/* CTX_LOAD: the info, then its tensors. */
	if (((struct npud_rsp *)rsp)->status == 0 && len_rsp > sizeof(struct npud_rsp)) {
		struct npud_ctx_info *info = (struct npud_ctx_info *)((uint8_t *)rsp + sizeof(struct npud_rsp));
		if (read_full(s, info, sizeof(*info)) < 0 || info->n_inputs + info->n_outputs > MAX_T)
			return -EPIPE;
		if (read_full(s, info + 1, (info->n_inputs + info->n_outputs) * sizeof(struct npud_ctx_tensor)) < 0)
			return -EPIPE;
	}
	return nf;
}

static void cpu_sync(int fd, uint64_t flags)
{
	struct dma_buf_sync s = {.flags = flags};
	ioctl(fd, DMA_BUF_IOCTL_SYNC, &s);
}

static int cmp_d(const void *a, const void *b)
{
	double x = *(const double *)a, y = *(const double *)b;
	return x < y ? -1 : x > y;
}

static void print_tensor(const char *kind, const struct npud_ctx_tensor *t)
{
	printf("  %s %-16s dtype 0x%04x [", kind, t->name, t->dtype);
	for (uint32_t d = 0; d < t->rank; d++)
		printf("%s%u", d ? "," : "", t->dims[d]);
	printf("] %llu bytes", (unsigned long long)t->bytes);
	if (t->quant == NPUD_CTX_QUANT_SCALE_OFFSET)
		printf(" scale %g offset %d", t->scale, t->offset);
	printf("\n");
}

static void fill_input(const struct npud_ctx_tensor *t, uint8_t *map, int argc, char **argv)
{
	size_t nl = strlen(t->name);
	for (int a = 2; a < argc; a++) {
		if (strncmp(argv[a], t->name, nl) || argv[a][nl] != '=')
			continue;
		FILE *f = fopen(argv[a] + nl + 1, "rb");
		size_t got = f ? fread(map, 1, t->bytes, f) : 0;
		if (f)
			fclose(f);
		printf("  input %s <- %s (%zu bytes)\n", t->name, argv[a] + nl + 1, got);
		return;
	}
	memset(map, 0, t->bytes);
}

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	if (argc < 2) {
		fprintf(stderr, "usage: npud-ctx-test MODEL|@FILE [RUNS] [IN_NAME=FILE]... [-o OUT_PREFIX]\n");
		return 2;
	}
	const char *model = argv[1], *out_prefix = NULL;
	int runs = argc > 2 && strchr(argv[2], '=') == NULL && strcmp(argv[2], "-o") ? atoi(argv[2]) : 10;
	for (int a = 2; a + 1 < argc; a++)
		if (!strcmp(argv[a], "-o"))
			out_prefix = argv[a + 1];
	int s = connect_npud();
	if (s < 0) {
		fprintf(stderr, "npud: no socket\n");
		return 1;
	}
	struct npud_req req = {.op = NPUD_OP_PING};
	struct npud_rsp rsp;
	int fds[MAX_T];
	if (call(s, &req, sizeof(req), -1, &rsp, sizeof(rsp), fds) < 0 || rsp.version < 3) {
		fprintf(stderr, "npud: PING failed or protocol v%u < 3\n", rsp.version);
		return 1;
	}

	uint8_t buf[sizeof(req) + sizeof(struct npud_ctx_load) + 1024];
	struct npud_ctx_load ld = {0};
	int pass = -1;
	if (model[0] == '@') {
		pass = open(model + 1, O_RDONLY | O_CLOEXEC);
		ld.flags = NPUD_CTX_LOAD_FD;
	} else {
		ld.path_len = (uint32_t)strnlen(model, 1023);
	}
	req = (struct npud_req){.op = NPUD_OP_CTX_LOAD, .flags = (uint32_t)sizeof(ld) + ld.path_len};
	memcpy(buf, &req, sizeof(req));
	memcpy(buf + sizeof(req), &ld, sizeof(ld));
	memcpy(buf + sizeof(req) + sizeof(ld), model, ld.path_len);
	uint8_t reply[sizeof(rsp) + sizeof(struct npud_ctx_info) + MAX_T * sizeof(struct npud_ctx_tensor)];
	double t0 = now_ms();
	int nf = call(s, buf, sizeof(req) + req.flags, pass, reply, sizeof(reply), fds);
	memcpy(&rsp, reply, sizeof(rsp));
	if (nf < 0 || rsp.status) {
		fprintf(stderr, "CTX_LOAD %s: %s\n", model, nf < 0 ? strerror(-nf) : strerror(-rsp.status));
		return rsp.status == -EBUSY ? 3 : 1;
	}
	struct npud_ctx_info info;
	memcpy(&info, reply + sizeof(rsp), sizeof(info));
	struct npud_ctx_tensor *t = (struct npud_ctx_tensor *)(reply + sizeof(rsp) + sizeof(info));
	uint32_t n = info.n_inputs + info.n_outputs;
	printf("loaded %s: handle %u graph %s in %.1f ms (npud %.1f ms), %d fds\n", model, info.handle,
	       info.graph, now_ms() - t0, rsp.time_ns / 1e6, nf);
	if ((uint32_t)nf != n)
		return 1;
	uint8_t *maps[MAX_T];
	for (uint32_t i = 0; i < n; i++) {
		print_tensor(i < info.n_inputs ? "in " : "out", &t[i]);
		maps[i] = mmap(NULL, t[i].alloc, PROT_READ | PROT_WRITE, MAP_SHARED, fds[i], 0);
		if (maps[i] == MAP_FAILED)
			return 1;
	}
	for (uint32_t i = 0; i < info.n_inputs; i++) {
		cpu_sync(fds[i], DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE);
		fill_input(&t[i], maps[i], argc, argv);
		cpu_sync(fds[i], DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE);
	}

	double npu[1000], rt[1000];
	if (runs < 1 || runs > 1000)
		runs = 10;
	req = (struct npud_req){.op = NPUD_OP_CTX_RUN, .flags = info.handle};
	for (int r = 0; r < runs; r++) {
		double a = now_ms();
		if (call(s, &req, sizeof(req), -1, &rsp, sizeof(rsp), fds + n) < 0 || rsp.status) {
			fprintf(stderr, "CTX_RUN: %s\n", strerror(-rsp.status));
			return rsp.status == -EBUSY ? 3 : 1;
		}
		rt[r] = now_ms() - a;
		npu[r] = rsp.time_ns / 1e6;
	}
	qsort(npu, (size_t)runs, sizeof(double), cmp_d);
	qsort(rt, (size_t)runs, sizeof(double), cmp_d);
	printf("runs %d: execute median %.2f ms (min %.2f), round trip median %.2f ms\n", runs,
	       npu[runs / 2], npu[0], rt[runs / 2]);

	for (uint32_t i = info.n_inputs; out_prefix && i < n; i++) {
		char p[600];
		snprintf(p, sizeof(p), "%s.%s.bin", out_prefix, t[i].name);
		cpu_sync(fds[i], DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
		FILE *f = fopen(p, "wb");
		if (f) {
			fwrite(maps[i], 1, t[i].bytes, f);
			fclose(f);
		}
		cpu_sync(fds[i], DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
		printf("  output %s -> %s\n", t[i].name, p);
	}
	req = (struct npud_req){.op = NPUD_OP_CTX_UNLOAD, .flags = info.handle};
	if (call(s, &req, sizeof(req), -1, &rsp, sizeof(rsp), fds + n) < 0 || rsp.status)
		return 1;
	printf("unloaded\n");
	return 0;
}
