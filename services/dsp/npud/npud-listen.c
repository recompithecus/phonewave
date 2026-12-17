/* npud's listening sockets. */
#define _GNU_SOURCE
#include "npud-listen.h"

#include <errno.h>
#include <stddef.h>
#include <string.h>
#include <sys/socket.h>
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
