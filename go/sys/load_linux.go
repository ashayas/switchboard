package sys

import (
	"os"
	"runtime"
)

func ReadLoad() Load {
	loadavg, _ := os.ReadFile("/proc/loadavg")
	meminfo, _ := os.ReadFile("/proc/meminfo")
	return ParseProcLoad(runtime.NumCPU(), string(loadavg), string(meminfo))
}
