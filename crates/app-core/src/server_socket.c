// Darwin's public libproc socket records, kept in C to use the SDK's layout.
#include <arpa/inet.h>
#include <errno.h>
#include <libproc.h>
#include <stdlib.h>
#include <sys/proc_info.h>

struct bremen_listener { unsigned short port; char address[46]; };

int bremen_listeners(int pid, struct bremen_listener *out, int capacity) {
    errno = 0;
    int size = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (size <= 0) return errno ? -errno : 0;
    size += 32 * (int)sizeof(struct proc_fdinfo);
    struct proc_fdinfo *fds = NULL;
    int bytes = 0;
    // A full buffer means the table grew past the slack, as it does while a
    // server opens many files at startup; read again with twice the room.
    for (int round = 0; round < 6; ++round, size *= 2) {
        free(fds);
        fds = malloc((size_t)size);
        if (!fds) return -ENOMEM;
        errno = 0;
        bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, size);
        if (bytes <= 0 && errno) { int e = errno; free(fds); return -e; }
        if (bytes < size) break;
    }
    if (bytes == size) { free(fds); return -EAGAIN; }
    int count = 0;
    for (int i = 0; i < bytes / (int)sizeof(*fds); ++i) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo info = {0};
        errno = 0;
        int n = proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &info, sizeof(info));
        if (n != (int)sizeof(info)) {
            if (errno == EPERM || errno == EACCES) { int e = errno; free(fds); return -e; }
            continue; // A descriptor may close during observation.
        }
        if (info.psi.soi_kind != SOCKINFO_TCP || info.psi.soi_proto.pri_tcp.tcpsi_state != TSI_S_LISTEN) continue;
        if (count == capacity) { free(fds); return -ENOSPC; }
        const struct in_sockinfo *ip = &info.psi.soi_proto.pri_tcp.tcpsi_ini;
        out[count].port = ntohs((unsigned short)ip->insi_lport);
        const void *address = info.psi.soi_family == AF_INET
            ? (const void *)&ip->insi_laddr.ina_46.i46a_addr4
            : (const void *)&ip->insi_laddr.ina_6;
        if (!inet_ntop(info.psi.soi_family, address, out[count].address, sizeof(out[count].address))) {
            int e = errno; free(fds); return -e;
        }
        ++count;
    }
    free(fds);
    return count;
}
