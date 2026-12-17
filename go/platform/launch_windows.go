package platform

import "golang.org/x/sys/windows"

func PrepareApp() {
	if !stderrIsReadable() {
		logToFile()
	}
}

func stderrIsReadable() bool {
	h, err := windows.GetStdHandle(windows.STD_ERROR_HANDLE)
	if err != nil || h == 0 || h == windows.InvalidHandle {
		return false
	}
	switch t, _ := windows.GetFileType(h); t {
	case windows.FILE_TYPE_DISK, windows.FILE_TYPE_PIPE:
		return true
	case windows.FILE_TYPE_CHAR:
		var mode uint32
		return windows.GetConsoleMode(h, &mode) == nil
	}
	return false
}
