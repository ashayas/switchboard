//go:build !windows

package sys

func ReadProcs() []Proc {
	out, err := Command("ps", "-A", "-o", "pid=,ppid=,%cpu=,rss=,comm=").Output()
	if err != nil {
		return nil
	}
	return ParseProcs(string(out))
}
