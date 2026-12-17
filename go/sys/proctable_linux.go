package sys

import (
	"bytes"
	"os"
	"strconv"
)

func processTable() map[int]procEntry {
	dirs, err := os.ReadDir("/proc")
	if err != nil {
		return nil
	}
	table := map[int]procEntry{}
	for _, d := range dirs {
		pid, err := strconv.Atoi(d.Name())
		if err != nil {
			continue
		}
		b, err := os.ReadFile("/proc/" + d.Name() + "/stat")
		if err != nil {
			continue
		}
		f := bytes.Fields(b[bytes.LastIndexByte(b, ')')+1:])
		if len(f) < 3 {
			continue
		}
		ppid, _ := strconv.Atoi(string(f[1]))
		pgid, _ := strconv.Atoi(string(f[2]))
		table[pid] = procEntry{ppid: ppid, pgid: pgid, zombie: f[0][0] == 'Z'}
	}
	return table
}
