/* npud's listening sockets: the abstract socket, and a filesystem socket
 * for clients in sandboxes that block abstract sockets (a Landlock scope,
 * or a separate network namespace). Clients receive dma-buf fds over
 * SCM_RIGHTS, so they need a direct connection to npud, not a proxy. */
#define _GNU_SOURCE
#include "npud-listen.h"

#include <errno.h>
#include <grp.h>
#include <stddef.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

int npud_listen_abstract(const char *name, int backlog)
{
	int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	if (fd < 0)
		return -errno;
	struct sockaddr_un addr;
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	size_t nlen = strlen(name);
	addr.sun_path[0] = '\0';
	memcpy(addr.sun_path + 1, name, nlen);
	socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + nlen);
	if (bind(fd, (struct sockaddr *)&addr, alen) < 0) {
		int e = -errno;
		close(fd);
		return e;
	}
	if (listen(fd, backlog) < 0) {
		int e = -errno;
		close(fd);
		return e;
	}
	return fd;
}

_Static_assert(sizeof(((struct sockaddr_un *)0)->sun_path) == sizeof(((struct npud_path_listener *)0)->path),
	       "npud_path_listener.path holds a sun_path");

static int path_addr(struct sockaddr_un *addr, const char *path)
{
	size_t n = strlen(path);
	if (n == 0)
		return -EINVAL;
	if (n >= sizeof(addr->sun_path))
		return -ENAMETOOLONG;
	memset(addr, 0, sizeof(*addr));
	addr->sun_family = AF_UNIX;
	memcpy(addr->sun_path, path, n + 1);
	return 0;
}

/* Returns 0 when the path is free: absent, or a stale socket that this
 * call removed. A socket that accepts a connection is in use; anything
 * that is not a socket is left alone. */
static int clear_stale(const struct sockaddr_un *addr)
{
	struct stat st;
	if (lstat(addr->sun_path, &st) < 0)
		return errno == ENOENT ? 0 : -errno;
	if (!S_ISSOCK(st.st_mode))
		return -EEXIST;
	int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
	if (fd < 0)
		return -errno;
	int rc = connect(fd, (const struct sockaddr *)addr, sizeof(*addr));
	int e = errno;
	close(fd);
	if (rc == 0 || e == EAGAIN || e == EINPROGRESS)
		return -EADDRINUSE;
	if (e != ECONNREFUSED)
		return -e;
	if (unlink(addr->sun_path) < 0 && errno != ENOENT)
		return -errno;
	return 0;
}

/* Binds fd to the path, then sets the group and mode. The socket is 0600
 * between bind and chmod, so no other user can connect early. */
static int bind_path(int fd, const struct sockaddr_un *addr, gid_t gid, struct stat *st)
{
	mode_t old = umask(0177);
	int rc = bind(fd, (const struct sockaddr *)addr, sizeof(*addr));
	int e = errno;
	umask(old);
	if (rc < 0)
		return -e;
	if (lstat(addr->sun_path, st) < 0 || chown(addr->sun_path, (uid_t)-1, gid) < 0 ||
	    chmod(addr->sun_path, NPUD_SOCK_PATH_MODE) < 0) {
		e = -errno;
		unlink(addr->sun_path);
		return e;
	}
	return 0;
}

int npud_listen_path(struct npud_path_listener *l, const char *path, const char *group, int backlog)
{
	memset(l, 0, sizeof(*l));
	l->fd = -1;
	struct sockaddr_un addr;
	int rc = path_addr(&addr, path);
	if (rc < 0)
		return rc;
	gid_t gid = (gid_t)-1;
	if (group && *group) {
		struct group *gr = getgrnam(group);
		if (!gr)
			return -ENOENT;
		gid = gr->gr_gid;
	}
	rc = clear_stale(&addr);
	if (rc < 0)
		return rc;
	int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	if (fd < 0)
		return -errno;
	struct stat st;
	rc = bind_path(fd, &addr, gid, &st);
	if (rc == 0 && listen(fd, backlog) < 0) {
		rc = -errno;
		unlink(addr.sun_path);
	}
	if (rc < 0) {
		close(fd);
		return rc;
	}
	l->fd = fd;
	l->dev = st.st_dev;
	l->ino = st.st_ino;
	memcpy(l->path, addr.sun_path, sizeof(l->path));
	return fd;
}

void npud_close_path(struct npud_path_listener *l)
{
	if (l->fd < 0)
		return;
	struct stat st;
	if (lstat(l->path, &st) == 0 && st.st_dev == l->dev && st.st_ino == l->ino)
		unlink(l->path);
	close(l->fd);
	l->fd = -1;
}
