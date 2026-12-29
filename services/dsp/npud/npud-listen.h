/* npud's listening sockets. */
#ifndef NPUD_LISTEN_H
#define NPUD_LISTEN_H

#include <sys/types.h>

/* Mode of the filesystem socket: owner and group may connect. */
#define NPUD_SOCK_PATH_MODE 0660

/* A listening filesystem socket and the inode npud bound, so that npud
 * removes only its own socket at exit. */
struct npud_path_listener {
	int fd;
	dev_t dev;
	ino_t ino;
	char path[108];
};

/* Binds and listens on the abstract AF_UNIX socket "\0NAME".
 * Returns the listening fd, or a negative errno. */
int npud_listen_abstract(const char *name, int backlog);

/* Binds and listens on the filesystem AF_UNIX socket PATH, mode
 * NPUD_SOCK_PATH_MODE, group GROUP (NULL or "" keeps npud's group).
 * A stale socket at PATH (no listener) is removed first. Fails with
 * -EADDRINUSE when another process listens on PATH, -EEXIST when PATH is
 * not a socket, -ENAMETOOLONG for a long PATH, and -ENOENT for an unknown
 * GROUP. Returns the listening fd (also in l->fd), or a negative errno. */
int npud_listen_path(struct npud_path_listener *l, const char *path, const char *group, int backlog);

/* Closes the listener and removes PATH if it is still the socket npud bound. */
void npud_close_path(struct npud_path_listener *l);

#endif /* NPUD_LISTEN_H */
