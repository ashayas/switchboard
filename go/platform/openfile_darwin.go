package platform

/*
#cgo CFLAGS: -x objective-c
#cgo LDFLAGS: -framework Cocoa
#import <Cocoa/Cocoa.h>
#include <stdlib.h>

static int openFile(const char *path) {
	@autoreleasepool {
		NSURL *u = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
		return [[NSWorkspace sharedWorkspace] openURL:u] ? 1 : 0;
	}
}
*/
import "C"

import (
	"errors"
	"unsafe"
)

func OpenFile(path string) error {
	p := C.CString(path)
	defer C.free(unsafe.Pointer(p))
	if C.openFile(p) == 0 {
		return errors.New("no app opened it")
	}
	return nil
}
