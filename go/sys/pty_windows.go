package sys

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"unicode/utf16"
	"unsafe"

	"golang.org/x/sys/windows"
)

type Terminal struct {
	in, out     *os.File
	console     windows.Handle
	process     windows.Handle
	consoleOnce sync.Once
	closeOnce   sync.Once
}

func StartTerminal(argv []string, dir string, env []string) (*Terminal, error) {
	path, err := exec.LookPath(argv[0])
	if err != nil {
		return nil, err
	}
	argv = append([]string{path}, argv[1:]...)
	switch strings.ToLower(filepath.Ext(path)) {
	case ".cmd", ".bat":
		for _, a := range argv[1:] {
			if strings.ContainsAny(a, `"%`) {
				return nil, fmt.Errorf("%s is a batch script, which cannot be given text with quotes or %%", filepath.Base(path))
			}
		}
		argv = append([]string{os.Getenv("ComSpec"), "/d", "/c"}, argv...)
		if argv[0] == "" {
			argv[0] = `C:\Windows\System32\cmd.exe`
		}
	}

	var inRead, inWrite, outRead, outWrite windows.Handle
	if err := windows.CreatePipe(&inRead, &inWrite, nil, 0); err != nil {
		return nil, err
	}
	if err := windows.CreatePipe(&outRead, &outWrite, nil, 0); err != nil {
		windows.CloseHandle(inRead)
		windows.CloseHandle(inWrite)
		return nil, err
	}
	defer windows.CloseHandle(inRead)
	defer windows.CloseHandle(outWrite)
	t := &Terminal{in: os.NewFile(uintptr(inWrite), "conpty-in"), out: os.NewFile(uintptr(outRead), "conpty-out")}
	if err := windows.CreatePseudoConsole(windows.Coord{X: termCols, Y: termRows}, inRead, outWrite, 0, &t.console); err != nil {
		t.in.Close()
		t.out.Close()
		return nil, fmt.Errorf("%w: %v", ErrNoTerminal, err)
	}

	attrs, err := windows.NewProcThreadAttributeList(1)
	if err != nil {
		t.Close()
		return nil, err
	}
	defer attrs.Delete()
	if err := attrs.Update(windows.PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, *(*unsafe.Pointer)(unsafe.Pointer(&t.console)), unsafe.Sizeof(t.console)); err != nil {
		t.Close()
		return nil, err
	}
	si := windows.StartupInfoEx{ProcThreadAttributeList: attrs.List()}
	si.Cb = uint32(unsafe.Sizeof(si))
	si.Flags = windows.STARTF_USESTDHANDLES

	cmdLine, err := windows.UTF16PtrFromString(windows.ComposeCommandLine(argv))
	if err != nil {
		t.Close()
		return nil, err
	}
	var dirp *uint16
	if dir != "" {
		if dirp, err = windows.UTF16PtrFromString(dir); err != nil {
			t.Close()
			return nil, err
		}
	}
	block, err := envBlock(env)
	if err != nil {
		t.Close()
		return nil, err
	}
	var pi windows.ProcessInformation
	flags := uint32(windows.EXTENDED_STARTUPINFO_PRESENT | windows.CREATE_UNICODE_ENVIRONMENT)
	if err := windows.CreateProcess(nil, cmdLine, nil, nil, false, flags, &block[0], dirp, &si.StartupInfo, &pi); err != nil {
		t.Close()
		return nil, err
	}
	windows.CloseHandle(pi.Thread)
	t.process = pi.Process
	return t, nil
}

func envBlock(env []string) ([]uint16, error) {
	seen := map[string]int{}
	var kept []string
	for _, kv := range env {
		if strings.IndexByte(kv, 0) >= 0 {
			return nil, errors.New("an environment variable holds a NUL")
		}
		name, _, _ := strings.Cut(kv[min(1, len(kv)):], "=")
		key := strings.ToUpper(kv[:min(1, len(kv))] + name)
		if i, ok := seen[key]; ok {
			kept[i] = kv
			continue
		}
		seen[key] = len(kept)
		kept = append(kept, kv)
	}
	var block []uint16
	for _, kv := range kept {
		block = append(block, utf16.Encode([]rune(kv))...)
		block = append(block, 0)
	}
	if len(block) == 0 {
		block = append(block, 0)
	}
	return append(block, 0), nil
}

func (t *Terminal) Read(p []byte) (int, error) { return t.out.Read(p) }

func (t *Terminal) Write(p []byte) (int, error) { return t.in.Write(p) }

func (t *Terminal) Wait() error {
	if _, err := windows.WaitForSingleObject(t.process, windows.INFINITE); err != nil {
		return err
	}
	var code uint32
	err := windows.GetExitCodeProcess(t.process, &code)
	go t.closeConsole()
	if err != nil {
		return err
	}
	if code != 0 {
		return fmt.Errorf("exit status %d", code)
	}
	return nil
}

func (t *Terminal) Kill() error { return windows.TerminateProcess(t.process, 1) }

func (t *Terminal) closeConsole() {
	t.consoleOnce.Do(func() {
		if t.console != 0 {
			windows.ClosePseudoConsole(t.console)
		}
	})
}

func (t *Terminal) Close() error {
	t.closeOnce.Do(func() {
		t.in.Close()
		go func() {
			buf := make([]byte, 4096)
			for {
				if _, err := t.out.Read(buf); err != nil {
					return
				}
			}
		}()
		t.closeConsole()
		t.out.Close()
		if t.process != 0 {
			windows.CloseHandle(t.process)
		}
	})
	return nil
}
