package platform

/*
#include <libproc.h>
#include <sys/proc_info.h>
#include <arpa/inet.h>
#include <stdlib.h>
#include <string.h>

static int cwdOf(int pid, char *out, int n) {
	struct proc_vnodepathinfo vpi;
	if (proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, &vpi, sizeof(vpi)) != sizeof(vpi)) {
		return 0;
	}
	strlcpy(out, vpi.pvi_cdir.vip_path, n);
	return 1;
}

static int listenPorts(int pid, int *ports, int max) {
	int size = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
	if (size <= 0) {
		return 0;
	}
	struct proc_fdinfo *fds = malloc(size);
	size = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, size);
	int n = 0;
	for (int i = 0; size > 0 && i < size / (int)PROC_PIDLISTFD_SIZE && n < max; i++) {
		if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) {
			continue;
		}
		struct socket_fdinfo si;
		if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &si, sizeof(si)) != sizeof(si)) {
			continue;
		}
		if (si.psi.soi_kind == SOCKINFO_TCP && si.psi.soi_proto.pri_tcp.tcpsi_state == TSI_S_LISTEN) {
			ports[n++] = ntohs(si.psi.soi_proto.pri_tcp.tcpsi_ini.insi_lport);
		}
	}
	free(fds);
	return n;
}
*/
import "C"

import (
	"slices"
	"unsafe"
)

func ServersIn(dir string) ([]Server, error) {
	dir = resolved(dir)
	n := C.proc_listallpids(nil, 0)
	if n <= 0 {
		return nil, nil
	}
	pids := make([]C.int, n+64)
	n = C.proc_listallpids(unsafe.Pointer(&pids[0]), C.int(len(pids))*C.int(unsafe.Sizeof(pids[0])))
	var out []Server
	path := make([]C.char, C.MAXPATHLEN)
	name := make([]C.char, 256)
	ports := make([]C.int, 16)
	for _, pid := range pids[:max(n, 0)] {
		if pid <= 0 || C.cwdOf(pid, &path[0], C.int(len(path))) == 0 || !under(dir, C.GoString(&path[0])) {
			continue
		}
		k := int(C.listenPorts(pid, &ports[0], C.int(len(ports))))
		if k == 0 {
			continue
		}
		C.proc_name(pid, unsafe.Pointer(&name[0]), C.uint32_t(len(name)))
		seen := map[int]bool{}
		for _, p := range ports[:k] {
			if !seen[int(p)] {
				seen[int(p)] = true
				out = append(out, Server{Pid: int(pid), Name: C.GoString(&name[0]), Port: int(p)})
			}
		}
	}
	slices.SortFunc(out, func(a, b Server) int { return a.Port - b.Port })
	return out, nil
}
