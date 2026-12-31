// Native drain-probe only. Pause ep0 after observing active I/O, under
// cancel_mutex. The host can now complete the last refused bulk read.
#include <stdlib.h>
#include <stdio.h>
#include <unistd.h>
#include <fcntl.h>
void drain_barrier(void)
{
    char marker[512];
    snprintf(marker, sizeof marker, "%s/observed", getenv("UMTP_TEST_DIR"));
    int fd = open(marker, O_CREAT | O_WRONLY, 0600);
    if (fd >= 0) close(fd);
    for (int i = 0; i < 3000 && !access(marker, F_OK); i++) usleep(1000);
}
