/* Tests for the context-binary protocol without QNN: the wire structs,
 * CTX_LOAD payload parsing, the allowed model directories, tensor sizes,
 * and request headers with a passed fd (npud-ctx-path.c, npud-util.c).
 * Runs as any user; needs no NPU. */
#define _GNU_SOURCE
#undef NDEBUG
#include "../npud-ctx-path.h"
#include "../npud-io.h"
#include "../npud-proto.h"

#include <assert.h>
#include <stddef.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

/* The wire layout the contract names; a change here breaks clients. */
_Static_assert(sizeof(struct npud_req) == 16, "npud_req");
_Static_assert(sizeof(struct npud_rsp) == 48, "npud_rsp");
_Static_assert(sizeof(struct npud_ctx_load) == 16, "npud_ctx_load");
_Static_assert(sizeof(struct npud_ctx_info) == 80, "npud_ctx_info");
_Static_assert(sizeof(struct npud_ctx_tensor) == 136, "npud_ctx_tensor");
_Static_assert(offsetof(struct npud_ctx_tensor, dtype) == 64, "dtype offset");
_Static_assert(offsetof(struct npud_ctx_tensor, quant) == 104, "quant offset");
_Static_assert(offsetof(struct npud_ctx_tensor, bytes) == 120, "bytes offset");
_Static_assert(NPUD_OP_CTX_LOAD == 6 && NPUD_OP_CTX_RUN == 7 && NPUD_OP_CTX_UNLOAD == 8, "ops");
_Static_assert(NPUD_PROTO_VERSION == 3, "version");

static char g_dir[96];

static size_t mk_payload(uint8_t *buf, uint32_t flags, const char *path)
{
	struct npud_ctx_load h = {.flags = flags, .path_len = (uint32_t)strlen(path)};
	memcpy(buf, &h, sizeof(h));
	memcpy(buf + sizeof(h), path, h.path_len);
	return sizeof(h) + h.path_len;
}

static void test_parse(void)
{
	uint8_t buf[NPUD_CTX_MAX_PAYLOAD + 32];
	struct npud_ctx_ref ref;
	size_t n = mk_payload(buf, 0, "ppocrv6s-det");
	assert(npud_ctx_parse_load(buf, n, &ref) == 0);
	assert(ref.flags == 0 && !strcmp(ref.path, "ppocrv6s-det"));

	/* Too short, too long, length that disagrees with path_len. */
	assert(npud_ctx_parse_load(buf, 15, &ref) == -EINVAL);
	assert(npud_ctx_parse_load(buf, NPUD_CTX_MAX_PAYLOAD + 1, &ref) == -EINVAL);
	assert(npud_ctx_parse_load(buf, n - 1, &ref) == -EINVAL);
	/* Unknown flag bits and reserved words. */
	n = mk_payload(buf, 0x2, "x");
	assert(npud_ctx_parse_load(buf, n, &ref) == -EINVAL);
	n = mk_payload(buf, 0, "x");
	((struct npud_ctx_load *)buf)->reserved[1] = 1;
	assert(npud_ctx_parse_load(buf, n, &ref) == -EINVAL);
	/* A NUL inside the reference. */
	n = mk_payload(buf, 0, "ab");
	buf[sizeof(struct npud_ctx_load)] = '\0';
	assert(npud_ctx_parse_load(buf, n, &ref) == -EINVAL);
	/* No reference and no fd; an fd with no reference is fine. */
	n = mk_payload(buf, 0, "");
	assert(npud_ctx_parse_load(buf, n, &ref) == -EINVAL);
	n = mk_payload(buf, NPUD_CTX_LOAD_FD, "");
	assert(npud_ctx_parse_load(buf, n, &ref) == 0 && ref.flags == NPUD_CTX_LOAD_FD && !ref.path[0]);
	/* A reference that does not fit ref.path. */
	char longp[1100];
	memset(longp, 'a', sizeof(longp) - 1);
	longp[sizeof(longp) - 1] = '\0';
	n = mk_payload(buf, 0, longp);
	assert(npud_ctx_parse_load(buf, n, &ref) == -EINVAL);
}

static void test_names(void)
{
	assert(npud_model_name_ok("ppocrv6s-rec-320-a16w8", 22));
	assert(npud_model_name_ok("a.b_c-D9", 8));
	assert(!npud_model_name_ok("", 0));
	assert(!npud_model_name_ok(".hidden", 7));
	assert(!npud_model_name_ok("..", 2));
	assert(!npud_model_name_ok("a/b", 3));
	assert(!npud_model_name_ok("a b", 3));
	char big[130];
	memset(big, 'a', sizeof(big));
	assert(npud_model_name_ok(big, 128));
	assert(!npud_model_name_ok(big, 129));
}

static void write_file(const char *path, size_t n)
{
	int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
	assert(fd >= 0);
	char b[64] = {1};
	while (n > 0) {
		size_t k = n < sizeof(b) ? n : sizeof(b);
		assert(write(fd, b, k) == (ssize_t)k);
		n -= k;
	}
	close(fd);
}

static int open_ref(const struct npud_model_dirs *d, uint32_t flags, const char *path, int pfd, uint64_t *sz)
{
	struct npud_ctx_ref ref = {.flags = flags};
	snprintf(ref.path, sizeof(ref.path), "%s", path);
	int fd = npud_ctx_open_model(d, &ref, pfd, sz);
	if (fd >= 0)
		close(fd);
	return fd < 0 ? fd : 0;
}

static void test_open(void)
{
	char a[160], b[160], out[160], p[256];
	snprintf(a, sizeof(a), "%s/a", g_dir);
	snprintf(b, sizeof(b), "%s/b", g_dir);
	snprintf(out, sizeof(out), "%s/outside", g_dir);
	assert(mkdir(a, 0755) == 0 && mkdir(b, 0755) == 0 && mkdir(out, 0755) == 0);
	snprintf(p, sizeof(p), "%s/m1.bin", a);
	write_file(p, 100);
	snprintf(p, sizeof(p), "%s/m2.bin", b);
	write_file(p, 200);
	snprintf(p, sizeof(p), "%s/m1.bin", b);
	write_file(p, 300);
	snprintf(p, sizeof(p), "%s/secret.bin", out);
	write_file(p, 50);
	snprintf(p, sizeof(p), "%s/empty.bin", a);
	write_file(p, 0);
	snprintf(p, sizeof(p), "%s/dir.bin", a);
	assert(mkdir(p, 0755) == 0);
	char target[256];
	snprintf(target, sizeof(target), "%s/secret.bin", out);
	snprintf(p, sizeof(p), "%s/escape.bin", a);
	assert(symlink(target, p) == 0);

	struct npud_model_dirs d = {0};
	assert(npud_model_dirs_add(&d, a) == 0 && npud_model_dirs_add(&d, b) == 0);
	uint64_t sz = 0;

	/* Names: the first directory that has NAME.bin wins. */
	assert(open_ref(&d, 0, "m1", -1, &sz) == 0 && sz == 100);
	assert(open_ref(&d, 0, "m2", -1, &sz) == 0 && sz == 200);
	assert(open_ref(&d, 0, "nope", -1, &sz) == -ENOENT);
	assert(open_ref(&d, 0, "../outside/secret", -1, &sz) == -EINVAL);
	assert(open_ref(&d, 0, "empty", -1, &sz) == -EINVAL);
	assert(open_ref(&d, 0, "dir", -1, &sz) == -EINVAL);

	/* Absolute paths resolve first; only paths inside a directory pass. */
	snprintf(p, sizeof(p), "%s/m2.bin", b);
	assert(open_ref(&d, 0, p, -1, &sz) == 0 && sz == 200);
	snprintf(p, sizeof(p), "%s/../outside/secret.bin", a);
	assert(open_ref(&d, 0, p, -1, &sz) == -EACCES);
	snprintf(p, sizeof(p), "%s/escape.bin", a);
	assert(open_ref(&d, 0, p, -1, &sz) == -EACCES);
	assert(open_ref(&d, 0, target, -1, &sz) == -EACCES);
	snprintf(p, sizeof(p), "%s/missing.bin", a);
	assert(open_ref(&d, 0, p, -1, &sz) == -ENOENT);
	/* A directory named like the allowed one is not inside it. */
	char a2[180];
	snprintf(a2, sizeof(a2), "%s/a2", g_dir);
	assert(mkdir(a2, 0755) == 0);
	snprintf(p, sizeof(p), "%s/m.bin", a2);
	write_file(p, 10);
	assert(open_ref(&d, 0, p, -1, &sz) == -EACCES);

	/* Passed fds: the file must be inside a directory and still there. */
	snprintf(p, sizeof(p), "%s/m2.bin", b);
	int fd = open(p, O_RDONLY);
	assert(open_ref(&d, NPUD_CTX_LOAD_FD, "", fd, &sz) == 0 && sz == 200);
	assert(fcntl(fd, F_GETFD) >= 0); /* the caller's fd stays open */
	close(fd);
	fd = open(target, O_RDONLY);
	assert(open_ref(&d, NPUD_CTX_LOAD_FD, "", fd, &sz) == -EACCES);
	close(fd);
	snprintf(p, sizeof(p), "%s/gone.bin", a);
	write_file(p, 10);
	fd = open(p, O_RDONLY);
	assert(unlink(p) == 0);
	assert(open_ref(&d, NPUD_CTX_LOAD_FD, "", fd, &sz) == -EACCES);
	close(fd);
	assert(open_ref(&d, NPUD_CTX_LOAD_FD, "", -1, &sz) == -EINVAL);

	/* Directory list limit. */
	struct npud_model_dirs full = {0};
	for (int i = 0; i < NPUD_MAX_MODEL_DIRS; i++)
		assert(npud_model_dirs_add(&full, a) == 0);
	assert(npud_model_dirs_add(&full, a) == -ENOSPC);
}

static void test_sizes(void)
{
	assert(npud_dtype_size(0x0232) == 4); /* FLOAT_32 */
	assert(npud_dtype_size(0x0216) == 2); /* FLOAT_16 */
	assert(npud_dtype_size(0x0226) == 2); /* BFLOAT_16 */
	assert(npud_dtype_size(0x0032) == 4); /* INT_32 */
	assert(npud_dtype_size(0x0164) == 8); /* UINT_64 */
	assert(npud_dtype_size(0x0408) == 1); /* UFIXED_POINT_8 */
	assert(npud_dtype_size(0x0416) == 2); /* UFIXED_POINT_16 */
	assert(npud_dtype_size(0x0508) == 1); /* BOOL_8 */
	assert(npud_dtype_size(0x0004) == 0); /* INT_4: packed */
	assert(npud_dtype_size(0x0608) == 0); /* STRING */
	assert(npud_dtype_size(0x7fffffff) == 0);

	uint64_t n = 0;
	uint32_t det[4] = {1, 3, 2688, 1216};
	assert(npud_tensor_bytes(0x0232, det, 4, &n) == 0 && n == 39223296ull);
	uint32_t idx[2] = {8, 40};
	assert(npud_tensor_bytes(0x0032, idx, 2, &n) == 0 && n == 1280);
	uint32_t zero[2] = {8, 0};
	assert(npud_tensor_bytes(0x0232, zero, 2, &n) == -EINVAL);
	assert(npud_tensor_bytes(0x0232, idx, 0, &n) == -EINVAL);
	assert(npud_tensor_bytes(0x0232, idx, NPUD_CTX_MAX_RANK + 1, &n) == -EINVAL);
	uint32_t huge[3] = {65536, 65536, 2};
	assert(npud_tensor_bytes(0x0408, huge, 3, &n) == -EINVAL);
}

/* A request header with an fd attached arrives with the fd; extra fds are
 * closed; a header split over two writes still parses. */
static void test_recv_req(void)
{
	int sv[2];
	assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
	struct npud_req req = {.op = NPUD_OP_CTX_LOAD, .flags = 20};
	int devnull = open("/dev/null", O_RDONLY);
	int fds[2] = {devnull, devnull};
	assert(send_msg_fds(sv[0], &req, sizeof(req), fds, 1) == 0);
	struct npud_req got;
	int pfd = -2;
	assert(recv_req(sv[1], &got, &pfd) == 0);
	assert(got.op == NPUD_OP_CTX_LOAD && got.flags == 20 && pfd >= 0 && pfd != devnull);
	assert(fcntl(pfd, F_GETFD) & FD_CLOEXEC);
	close(pfd);

	assert(send_msg_fds(sv[0], &req, sizeof(req), fds, 2) == 0);
	assert(recv_req(sv[1], &got, &pfd) == 0 && pfd >= 0);
	close(pfd);

	req.op = NPUD_OP_PING;
	assert(write(sv[0], &req, 5) == 5);
	assert(write(sv[0], (char *)&req + 5, sizeof(req) - 5) == (ssize_t)(sizeof(req) - 5));
	assert(recv_req(sv[1], &got, &pfd) == 0 && got.op == NPUD_OP_PING && pfd == -1);

	close(sv[0]);
	assert(recv_req(sv[1], &got, &pfd) == -EPIPE && pfd == -1);
	close(sv[1]);
	close(devnull);
}

int main(void)
{
	const char *tmp = getenv("TMPDIR");
	snprintf(g_dir, sizeof(g_dir), "%s/npud-ctx-XXXXXX", tmp && *tmp ? tmp : "/tmp");
	assert(mkdtemp(g_dir));
	test_parse();
	test_names();
	test_open();
	test_sizes();
	test_recv_req();
	char cmd[160];
	snprintf(cmd, sizeof(cmd), "rm -rf '%s'", g_dir);
	assert(system(cmd) == 0);
	printf("test_ctx: ok\n");
	return 0;
}
