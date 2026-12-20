/* Tests for npud-listen.c: the abstract and filesystem listening sockets.
 * Runs as any user; needs no NPU. */
#define _GNU_SOURCE
#undef NDEBUG
#include "../npud-listen.h"

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

static char g_dir[96];

static void sock_path(char *out, size_t cap, const char *name)
{
	snprintf(out, cap, "%s/%s", g_dir, name);
}

static int connect_path(const char *path)
{
	int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	assert(fd >= 0);
	struct sockaddr_un addr = {.sun_family = AF_UNIX};
	snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", path);
	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
		int e = -errno;
		close(fd);
		return e;
	}
	return fd;
}

/* This process's group by name, or NULL when it has no name (a build
 * sandbox): then the test checks the mode only. */
static const char *own_group(void)
{
	struct group *gr = getgrgid(getegid());
	if (!gr)
		printf("test_listen: gid %u has no name, group not checked\n", (unsigned)getegid());
	return gr ? gr->gr_name : NULL;
}

static void test_path_mode_and_group(void)
{
	char path[256];
	sock_path(path, sizeof(path), "socket");
	struct npud_path_listener l;
	int fd = npud_listen_path(&l, path, own_group(), 4);
	assert(fd >= 0 && l.fd == fd);
	struct stat st;
	assert(lstat(path, &st) == 0);
	assert(S_ISSOCK(st.st_mode));
	assert((st.st_mode & 07777) == NPUD_SOCK_PATH_MODE);
	assert(st.st_gid == getegid());
	npud_close_path(&l);
	assert(lstat(path, &st) < 0 && errno == ENOENT);
}

/* A client gets an fd over SCM_RIGHTS through the filesystem socket, as
 * npud's clients get their dma-bufs. */
static void test_path_passes_fds(void)
{
	char path[256];
	sock_path(path, sizeof(path), "fds");
	struct npud_path_listener l;
	assert(npud_listen_path(&l, path, NULL, 4) >= 0);
	int cfd = connect_path(path);
	assert(cfd >= 0);
	int sfd = accept4(l.fd, NULL, NULL, SOCK_CLOEXEC);
	assert(sfd >= 0);

	int mfd = memfd_create("npud-listen-test", MFD_CLOEXEC);
	assert(mfd >= 0 && write(mfd, "npud", 4) == 4);
	char byte = 0;
	struct iovec iov = {.iov_base = &byte, .iov_len = 1};
	union {
		char buf[CMSG_SPACE(sizeof(int))];
		struct cmsghdr align;
	} cbuf;
	memset(&cbuf, 0, sizeof(cbuf));
	struct msghdr msg = {.msg_iov = &iov, .msg_iovlen = 1,
			     .msg_control = cbuf.buf, .msg_controllen = sizeof(cbuf.buf)};
	struct cmsghdr *cm = CMSG_FIRSTHDR(&msg);
	cm->cmsg_level = SOL_SOCKET;
	cm->cmsg_type = SCM_RIGHTS;
	cm->cmsg_len = CMSG_LEN(sizeof(int));
	memcpy(CMSG_DATA(cm), &mfd, sizeof(int));
	assert(sendmsg(sfd, &msg, 0) == 1);

	memset(&cbuf, 0, sizeof(cbuf));
	msg.msg_controllen = sizeof(cbuf.buf);
	assert(recvmsg(cfd, &msg, 0) == 1);
	cm = CMSG_FIRSTHDR(&msg);
	assert(cm && cm->cmsg_type == SCM_RIGHTS);
	int got;
	memcpy(&got, CMSG_DATA(cm), sizeof(int));
	char buf[4];
	assert(pread(got, buf, 4, 0) == 4 && memcmp(buf, "npud", 4) == 0);

	close(got);
	close(mfd);
	close(sfd);
	close(cfd);
	npud_close_path(&l);
}

static void test_path_replaces_stale_socket(void)
{
	char path[256];
	sock_path(path, sizeof(path), "stale");
	struct npud_path_listener old;
	assert(npud_listen_path(&old, path, NULL, 4) >= 0);
	close(old.fd); /* a crashed npud: the inode stays, nobody listens */
	struct npud_path_listener l;
	assert(npud_listen_path(&l, path, NULL, 4) >= 0);
	int cfd = connect_path(path);
	assert(cfd >= 0);
	close(cfd);
	npud_close_path(&l);
}

static void test_path_keeps_live_socket(void)
{
	char path[256];
	sock_path(path, sizeof(path), "live");
	struct npud_path_listener first, second;
	assert(npud_listen_path(&first, path, NULL, 4) >= 0);
	assert(npud_listen_path(&second, path, NULL, 4) == -EADDRINUSE);
	assert(second.fd == -1);
	int cfd = connect_path(path);
	assert(cfd >= 0);
	close(cfd);
	npud_close_path(&first);
}

static void test_path_keeps_other_files(void)
{
	char path[256];
	sock_path(path, sizeof(path), "file");
	int fd = open(path, O_CREAT | O_WRONLY | O_CLOEXEC, 0644);
	assert(fd >= 0);
	close(fd);
	struct npud_path_listener l;
	assert(npud_listen_path(&l, path, NULL, 4) == -EEXIST);
	struct stat st;
	assert(lstat(path, &st) == 0 && S_ISREG(st.st_mode));
	unlink(path);
}

static void test_path_errors(void)
{
	char path[256];
	struct npud_path_listener l;
	sock_path(path, sizeof(path), "group");
	assert(npud_listen_path(&l, path, "npud-no-such-group", 4) == -ENOENT);
	assert(access(path, F_OK) < 0);

	char long_path[200];
	memset(long_path, 'a', sizeof(long_path) - 1);
	long_path[0] = '/';
	long_path[sizeof(long_path) - 1] = '\0';
	assert(npud_listen_path(&l, long_path, NULL, 4) == -ENAMETOOLONG);
	assert(npud_listen_path(&l, "", NULL, 4) == -EINVAL);

	sock_path(path, sizeof(path), "missing-dir/socket");
	assert(npud_listen_path(&l, path, NULL, 4) == -ENOENT);
}

/* npud_close_path removes only the socket it bound. */
static void test_close_keeps_replaced_path(void)
{
	char path[256];
	sock_path(path, sizeof(path), "replaced");
	struct npud_path_listener l;
	assert(npud_listen_path(&l, path, NULL, 4) >= 0);
	assert(unlink(path) == 0);
	int fd = open(path, O_CREAT | O_WRONLY | O_CLOEXEC, 0644);
	assert(fd >= 0);
	close(fd);
	npud_close_path(&l);
	assert(access(path, F_OK) == 0);
	unlink(path);
}

static void test_abstract(void)
{
	char name[64];
	snprintf(name, sizeof(name), "npud-listen-test-%d", (int)getpid());
	int fd = npud_listen_abstract(name, 4);
	assert(fd >= 0);
	assert(npud_listen_abstract(name, 4) == -EADDRINUSE);
	close(fd);
}

int main(void)
{
	const char *tmp = getenv("TMPDIR");
	snprintf(g_dir, sizeof(g_dir), "%s/npud-listen-test.XXXXXX", tmp && *tmp ? tmp : "/tmp");
	assert(mkdtemp(g_dir));
	test_path_mode_and_group();
	test_path_passes_fds();
	test_path_replaces_stale_socket();
	test_path_keeps_live_socket();
	test_path_keeps_other_files();
	test_path_errors();
	test_close_keeps_replaced_path();
	test_abstract();
	rmdir(g_dir);
	printf("test_listen: ok\n");
	return 0;
}
