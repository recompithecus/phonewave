/* npud's listening sockets. */
#ifndef NPUD_LISTEN_H
#define NPUD_LISTEN_H

/* Binds and listens on the abstract AF_UNIX socket "\0NAME".
 * Returns the listening fd, or a negative errno. */
int npud_listen_abstract(const char *name, int backlog);

#endif /* NPUD_LISTEN_H */
