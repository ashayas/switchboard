package sys

import (
	"math"
	"os"
	"strconv"
	"strings"
	"time"
)

type CgroupSample struct {
	Usage time.Duration
	At    time.Time
}

var CgroupRoot = "/sys/fs/cgroup"

func cgroupFile(name string) (string, bool) {
	b, err := os.ReadFile(CgroupRoot + "/" + name)
	if err != nil {
		return "", false
	}
	return strings.TrimSpace(string(b)), true
}

func ReadCgroupLoad(prev CgroupSample, host Load) (l Load, now CgroupSample, ok bool) {
	cpuMax, hasCPU := cgroupFile("cpu.max")
	memMax, hasMem := cgroupFile("memory.max")
	cpuLimited := hasCPU && !strings.HasPrefix(cpuMax, "max")
	memLimited := hasMem && memMax != "max"
	if !cpuLimited && !memLimited {
		return Load{}, now, false
	}
	l = host
	if cpuLimited {
		l.Load1, l.Load5, l.Load15 = 0, 0, 0
		l.Cores, l.ByCPU, l.CPUBusy = 1, false, 0
	}
	cpus := 1.0
	if f := strings.Fields(cpuMax); cpuLimited && len(f) == 2 {
		quota, _ := strconv.ParseFloat(f[0], 64)
		period, _ := strconv.ParseFloat(f[1], 64)
		if period > 0 && quota > 0 {
			cpus = quota / period
			l.Cores = max(1, int(math.Ceil(cpus)))
		}
	}
	if stat, ok := cgroupFile("cpu.stat"); ok {
		for _, line := range strings.Split(stat, "\n") {
			if v, ok := strings.CutPrefix(line, "usage_usec "); ok {
				us, _ := strconv.ParseInt(v, 10, 64)
				now = CgroupSample{Usage: time.Duration(us) * time.Microsecond, At: time.Now()}
			}
		}
	}
	if cpuLimited && !prev.At.IsZero() && now.At.After(prev.At) {
		l.ByCPU = true
		wall := now.At.Sub(prev.At).Seconds() * cpus
		l.CPUBusy = min(100, 100*(now.Usage-prev.Usage).Seconds()/wall)
	}
	if memLimited {
		limit, _ := strconv.ParseFloat(memMax, 64)
		cur, _ := cgroupFile("memory.current")
		used, _ := strconv.ParseFloat(cur, 64)
		if stat, ok := cgroupFile("memory.stat"); ok {
			for _, line := range strings.Split(stat, "\n") {
				if v, ok := strings.CutPrefix(line, "inactive_file "); ok {
					n, _ := strconv.ParseFloat(v, 64)
					used = max(0, used-n)
				}
			}
		}
		if limit > 0 {
			l.MemFree = max(0, int(100-100*used/limit))
		}
	}
	if p, ok := cgroupFile("memory.pressure"); ok {
		l.Pressure = 0
		for _, line := range strings.Split(p, "\n") {
			if !strings.HasPrefix(line, "some ") {
				continue
			}
			for _, f := range strings.Fields(line) {
				if v, ok := strings.CutPrefix(f, "avg10="); ok {
					avg, _ := strconv.ParseFloat(v, 64)
					switch {
					case avg >= 40:
						l.Pressure = 4
					case avg >= 10:
						l.Pressure = 2
					}
				}
			}
		}
	}
	return l, now, true
}
