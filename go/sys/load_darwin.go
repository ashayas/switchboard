package sys

import (
	"runtime"
	"strings"
)

func sysctl(name string) string {
	out, err := Command("sysctl", "-n", name).Output()
	if err != nil {
		return ""
	}
	return strings.TrimSpace(string(out))
}

func ReadLoad() Load {
	return ParseSysctlLoad(runtime.NumCPU(), sysctl("vm.loadavg"), sysctl("kern.memorystatus_level"),
		sysctl("kern.memorystatus_vm_pressure_level"), sysctl("vm.swapusage"))
}
