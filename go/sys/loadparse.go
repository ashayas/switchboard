package sys

import (
	"fmt"
	"strconv"
	"strings"
)

func ParseProcLoad(cores int, loadavg, meminfo string) Load {
	s := Load{Cores: cores}
	if f := strings.Fields(loadavg); len(f) >= 3 {
		s.Load1, _ = strconv.ParseFloat(f[0], 64)
		s.Load5, _ = strconv.ParseFloat(f[1], 64)
		s.Load15, _ = strconv.ParseFloat(f[2], 64)
	}
	kb := map[string]int64{}
	for _, line := range strings.Split(meminfo, "\n") {
		name, rest, ok := strings.Cut(line, ":")
		if !ok {
			continue
		}
		if f := strings.Fields(rest); len(f) > 0 {
			kb[name], _ = strconv.ParseInt(f[0], 10, 64)
		}
	}
	if total := kb["MemTotal"]; total > 0 {
		s.MemFree = int(kb["MemAvailable"] * 100 / total)
	}
	if kb["SwapTotal"] > 0 {
		s.Swap = fmt.Sprintf("%.2fM", float64(kb["SwapTotal"]-kb["SwapFree"])/1024)
	}
	return s
}

func ParseSysctlLoad(cores int, loadavg, level, pressure, swap string) Load {
	s := Load{Cores: cores}
	f := strings.Fields(strings.Trim(loadavg, "{} "))
	if len(f) >= 3 {
		s.Load1, _ = strconv.ParseFloat(f[0], 64)
		s.Load5, _ = strconv.ParseFloat(f[1], 64)
		s.Load15, _ = strconv.ParseFloat(f[2], 64)
	}
	s.MemFree, _ = strconv.Atoi(strings.TrimSpace(level))
	s.Pressure, _ = strconv.Atoi(strings.TrimSpace(pressure))
	if sw := strings.Fields(swap); len(sw) >= 6 && sw[3] == "used" {
		s.Swap = strings.TrimPrefix(sw[5], "=")
	}
	return s
}
