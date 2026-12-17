package sys

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestAContainerIsJudgedByItsCgroupLimits(t *testing.T) {
	dir := t.TempDir()
	CgroupRoot = dir
	t.Cleanup(func() { CgroupRoot = "/sys/fs/cgroup" })
	write := func(name, s string) { _ = os.WriteFile(filepath.Join(dir, name), []byte(s), 0o644) }
	if _, _, ok := ReadCgroupLoad(CgroupSample{}, Load{}); ok {
		t.Fatal("no cgroup files read as limited")
	}
	write("cpu.max", "200000 100000\n")
	write("memory.max", "1000\n")
	write("memory.current", "950\n")
	write("cpu.stat", "usage_usec 1000000\n")
	write("memory.pressure", "some avg10=12.00 avg60=1.00 avg300=0.00 total=1\nfull avg10=0.00\n")
	_, first, ok := ReadCgroupLoad(CgroupSample{}, Load{})
	if !ok {
		t.Fatal("limits not read")
	}
	first.At = first.At.Add(-time.Second)
	write("cpu.stat", "usage_usec 2900000\n")
	l, _, _ := ReadCgroupLoad(first, Load{})
	if l.Cores != 2 || l.MemFree != 5 || l.Pressure != 2 || !l.ByCPU || l.CPUBusy < 90 {
		t.Fatalf("load %+v", l)
	}
	if !l.Overloaded() {
		t.Fatal("a container at 95% memory is not overloaded")
	}
}

func TestAContainerWithOnlyAMemoryLimitKeepsTheHostsCPUAndIgnoresPageCache(t *testing.T) {
	dir := t.TempDir()
	CgroupRoot = dir
	t.Cleanup(func() { CgroupRoot = "/sys/fs/cgroup" })
	write := func(name, s string) { _ = os.WriteFile(filepath.Join(dir, name), []byte(s), 0o644) }
	write("cpu.max", "max 100000\n")
	write("memory.max", "1000\n")
	write("memory.current", "950\n")
	write("memory.stat", "anon 300\nfile 650\ninactive_file 600\n")
	write("cpu.stat", "usage_usec 1000000\n")
	hostLoad := Load{Load1: 3, Cores: 8}
	_, first, ok := ReadCgroupLoad(CgroupSample{}, hostLoad)
	if !ok {
		t.Fatal("the memory limit was not read")
	}
	first.At = first.At.Add(-time.Second)
	write("cpu.stat", "usage_usec 2900000\n")
	l, _, _ := ReadCgroupLoad(first, hostLoad)
	if l.Cores != 8 || l.ByCPU || l.Load1 != 3 {
		t.Fatalf("with no CPU limit the host's CPU numbers go: %+v", l)
	}
	if l.MemFree != 65 || l.Overloaded() {
		t.Fatalf("page cache counted as used memory: %+v", l)
	}
}

func TestAContainerUsingAllOfAFractionalCPULimitIsOverloaded(t *testing.T) {
	dir := t.TempDir()
	CgroupRoot = dir
	t.Cleanup(func() { CgroupRoot = "/sys/fs/cgroup" })
	_ = os.WriteFile(filepath.Join(dir, "cpu.max"), []byte("150000 100000\n"), 0o644)
	_ = os.WriteFile(filepath.Join(dir, "cpu.stat"), []byte("usage_usec 15000000\n"), 0o644)
	l, _, ok := ReadCgroupLoad(CgroupSample{At: time.Now().Add(-10 * time.Second)}, Load{})
	if !ok || l.CPUBusy < 95 || !l.Overloaded() {
		t.Fatalf("a container at its 1.5 CPU limit: %+v", l)
	}
}
