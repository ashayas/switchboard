package platform

import (
	"fmt"
	"runtime"
	"unsafe"

	"golang.org/x/sys/windows"
)

const HasFileDialog = true

var (
	comdlg32         = windows.NewLazySystemDLL("comdlg32.dll")
	getOpenFileName  = comdlg32.NewProc("GetOpenFileNameW")
	getSaveFileName  = comdlg32.NewProc("GetSaveFileNameW")
	commDlgError     = comdlg32.NewProc("CommDlgExtendedError")
	foregroundWindow = windows.NewLazySystemDLL("user32.dll").NewProc("GetForegroundWindow")
)

type openFileName struct {
	structSize    uint32
	owner         uintptr
	instance      uintptr
	filter        *uint16
	customFilter  *uint16
	maxCustFilter uint32
	filterIndex   uint32
	file          *uint16
	maxFile       uint32
	fileTitle     *uint16
	maxFileTitle  uint32
	initialDir    *uint16
	title         *uint16
	flags         uint32
	fileOffset    uint16
	fileExtension uint16
	defExt        *uint16
	custData      uintptr
	hook          uintptr
	templateName  *uint16
	reserved      uintptr
	reserved2     uint32
	flagsEx       uint32
}

const (
	ofnOverwritePrompt = 0x2
	ofnNoChangeDir     = 0x8
	ofnPathMustExist   = 0x800
	ofnFileMustExist   = 0x1000
	ofnExplorer        = 0x80000
)

func fileDialog(save bool, title, name string) (string, error) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	buf := make([]uint16, 4096)
	copy(buf, windows.StringToUTF16(name))
	filter := windows.StringToUTF16("JSON files\x00*.json\x00All files\x00*.*\x00")
	owner, _, _ := foregroundWindow.Call()
	ofn := openFileName{
		owner:   owner,
		filter:  &filter[0],
		file:    &buf[0],
		maxFile: uint32(len(buf)),
		title:   windows.StringToUTF16Ptr(title),
		defExt:  windows.StringToUTF16Ptr("json"),
		flags:   ofnExplorer | ofnNoChangeDir | ofnPathMustExist,
	}
	ofn.structSize = uint32(unsafe.Sizeof(ofn))
	proc := getOpenFileName
	if save {
		proc = getSaveFileName
		ofn.flags |= ofnOverwritePrompt
	} else {
		ofn.flags |= ofnFileMustExist
	}
	if ok, _, _ := proc.Call(uintptr(unsafe.Pointer(&ofn))); ok == 0 {
		if code, _, _ := commDlgError.Call(); code != 0 {
			return "", fmt.Errorf("the file dialog failed (error %#x)", code)
		}
		return "", nil
	}
	return windows.UTF16ToString(buf), nil
}

func ChooseFile(title string) (string, error) { return fileDialog(false, title, "") }

func ChooseSaveFile(title, name string) (string, error) { return fileDialog(true, title, name) }

var (
	shell32           = windows.NewLazySystemDLL("shell32.dll")
	browseForFolder   = shell32.NewProc("SHBrowseForFolderW")
	pathFromIDList    = shell32.NewProc("SHGetPathFromIDListW")
	coTaskMemFreeProc = windows.NewLazySystemDLL("ole32.dll").NewProc("CoTaskMemFree")
)

type browseInfo struct {
	owner       uintptr
	root        uintptr
	displayName *uint16
	title       *uint16
	flags       uint32
	callback    uintptr
	param       uintptr
	image       int32
}

const (
	bifReturnOnlyFSDirs = 0x1
	bifNewDialogStyle   = 0x40
)

func ChooseFolder(title string) (string, error) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	// the new dialog style needs com on this thread
	if err := windows.CoInitializeEx(0, windows.COINIT_APARTMENTTHREADED); err == nil {
		defer windows.CoUninitialize()
	}
	name := make([]uint16, windows.MAX_PATH)
	owner, _, _ := foregroundWindow.Call()
	bi := browseInfo{owner: owner, displayName: &name[0], title: windows.StringToUTF16Ptr(title), flags: bifReturnOnlyFSDirs | bifNewDialogStyle}
	list, _, _ := browseForFolder.Call(uintptr(unsafe.Pointer(&bi)))
	if list == 0 {
		return "", nil
	}
	defer coTaskMemFreeProc.Call(list)
	buf := make([]uint16, windows.MAX_PATH)
	if ok, _, _ := pathFromIDList.Call(list, uintptr(unsafe.Pointer(&buf[0]))); ok == 0 {
		return "", fmt.Errorf("the folder dialog returned no folder")
	}
	return windows.UTF16ToString(buf), nil
}
