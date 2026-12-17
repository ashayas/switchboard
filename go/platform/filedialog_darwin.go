package platform

/*
#cgo CFLAGS: -x objective-c
#cgo LDFLAGS: -framework Cocoa
#import <Cocoa/Cocoa.h>
#include <stdint.h>
#include <stdlib.h>

extern void fileDialogDone(uintptr_t id, char *path);

static void runFileDialog(uintptr_t id, int kind, const char *title, const char *name) {
	NSString *t = [[NSString alloc] initWithUTF8String:title];
	NSString *n = [[NSString alloc] initWithUTF8String:name];
	dispatch_async(dispatch_get_main_queue(), ^{
		@autoreleasepool {
			NSSavePanel *p;
			if (kind == 1) {
				p = [NSSavePanel savePanel];
				[p setNameFieldStringValue:n];
			} else {
				NSOpenPanel *o = [NSOpenPanel openPanel];
				[o setCanChooseFiles:kind == 0];
				[o setCanChooseDirectories:kind == 2];
				[o setCanCreateDirectories:kind == 2];
				[o setAllowsMultipleSelection:NO];
				p = o;
			}
			[p setMessage:t];
			if (kind != 2) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
				[p setAllowedFileTypes:@[@"json"]];
#pragma clang diagnostic pop
			}
			[t release];
			[n release];
			[NSApp activateIgnoringOtherApps:YES];
			char *path = NULL;
			if ([p runModal] == NSModalResponseOK) {
				path = (char *)[[[p URL] path] UTF8String];
			}
			fileDialogDone(id, path);
		}
	});
}
*/
import "C"

import (
	"sync"
	"unsafe"
)

const HasFileDialog = true

var (
	dialogMu   sync.Mutex
	dialogNext uintptr
	dialogs    = map[uintptr]chan string{}
)

const (
	openFile = iota
	saveFile
	openFolder
)

func fileDialog(kind int, title, name string) (string, error) {
	ch := make(chan string, 1)
	dialogMu.Lock()
	dialogNext++
	id := dialogNext
	dialogs[id] = ch
	dialogMu.Unlock()
	t, n := C.CString(title), C.CString(name)
	defer C.free(unsafe.Pointer(t))
	defer C.free(unsafe.Pointer(n))
	C.runFileDialog(C.uintptr_t(id), C.int(kind), t, n)
	return <-ch, nil
}

func ChooseFile(title string) (string, error) { return fileDialog(openFile, title, "") }

func ChooseSaveFile(title, name string) (string, error) { return fileDialog(saveFile, title, name) }

func ChooseFolder(title string) (string, error) { return fileDialog(openFolder, title, "") }
