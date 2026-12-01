// Darwin's sysctl process record, kept in C to use the SDK's kinfo_proc layout.
#include <errno.h>
#include <string.h>
#include <sys/sysctl.h>

struct bremen_process { long started_seconds; long started_microseconds; int parent; int pgid; int zombie; };

// libproc refuses PROC_PIDTBSDINFO for a process whose credentials changed,
// such as a setuid program; ps reads the same start time through sysctl.
int bremen_process(int pid, struct bremen_process *out) {
    struct kinfo_proc info;
    memset(&info, 0, sizeof(info));
    size_t size = sizeof(info);
    int name[4] = {CTL_KERN, KERN_PROC, KERN_PROC_PID, pid};
    if (sysctl(name, 4, &info, &size, NULL, 0) != 0) return -errno;
    if (size == 0) return -ESRCH;
    if (size != sizeof(info)) return -EIO;
    out->started_seconds = info.kp_proc.p_starttime.tv_sec;
    out->started_microseconds = info.kp_proc.p_starttime.tv_usec;
    out->parent = info.kp_eproc.e_ppid;
    out->pgid = info.kp_eproc.e_pgid;
    out->zombie = info.kp_proc.p_stat == SZOMB;
    return 0;
}
