package sys

import "golang.org/x/sys/unix"

const szomb = 5

func processTable() map[int]procEntry {
	ks, err := unix.SysctlKinfoProcSlice("kern.proc.all")
	if err != nil {
		return nil
	}
	table := make(map[int]procEntry, len(ks))
	for _, k := range ks {
		table[int(k.Proc.P_pid)] = procEntry{ppid: int(k.Eproc.Ppid), pgid: int(k.Eproc.Pgid), zombie: k.Proc.P_stat == szomb}
	}
	return table
}
