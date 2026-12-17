package platform

/*
#cgo CFLAGS: -x objective-c
#cgo LDFLAGS: -framework Cocoa -framework ScreenCaptureKit
#import <Cocoa/Cocoa.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdlib.h>

extern void windowShotDone(uintptr_t id, void *data, size_t n);

typedef CGImageRef (*sbWindowImage)(CGRect, CGWindowListOption, CGWindowID, CGWindowImageOption);

static int hasApp(void) { return NSApp != nil; }

static void shotPNG(uintptr_t id, CGImageRef img) {
	if (img == NULL) {
		windowShotDone(id, NULL, 0);
		return;
	}
	NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:img];
	NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
	windowShotDone(id, (void *)[png bytes], [png length]);
	[rep release];
}

static void legacyShot(uintptr_t id, CGWindowID wid) {
	sbWindowImage capture = (sbWindowImage)dlsym(RTLD_DEFAULT, "CGWindowListCreateImage");
	if (capture == NULL) {
		windowShotDone(id, NULL, 0);
		return;
	}
	CGImageRef img = capture(CGRectNull, kCGWindowListOptionIncludingWindow, wid, kCGWindowImageBoundsIgnoreFraming);
	shotPNG(id, img);
	if (img != NULL) CGImageRelease(img);
}

static void runWindowShot(uintptr_t id) {
	dispatch_async(dispatch_get_main_queue(), ^{
		@autoreleasepool {
			NSWindow *win = [NSApp mainWindow];
			if (win == nil) win = [NSApp keyWindow];
			if (win == nil) {
				for (NSWindow *w in [NSApp windows]) {
					if ([w isVisible] && (win == nil || w.frame.size.width * w.frame.size.height > win.frame.size.width * win.frame.size.height)) win = w;
				}
			}
			if (win == nil) {
				windowShotDone(id, NULL, 0);
				return;
			}
			CGWindowID wid = (CGWindowID)[win windowNumber];
			if (@available(macOS 14.4, *)) {
				[SCShareableContent getCurrentProcessShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *err) {
					SCWindow *target = nil;
					for (SCWindow *w in content.windows) {
						if (w.windowID == wid) target = w;
					}
					if (target == nil) {
						windowShotDone(id, NULL, 0);
						return;
					}
					SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
					SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
					CGFloat scale = filter.pointPixelScale;
					cfg.width = (size_t)(filter.contentRect.size.width * scale);
					cfg.height = (size_t)(filter.contentRect.size.height * scale);
					cfg.showsCursor = NO;
					[SCScreenshotManager captureImageWithFilter:filter configuration:cfg completionHandler:^(CGImageRef img, NSError *e) {
						@autoreleasepool {
							shotPNG(id, img);
						}
					}];
					[filter release];
					[cfg release];
				}];
				return;
			}
			legacyShot(id, wid);
		}
	});
}

static int copyPNG(const void *data, size_t n) {
	@autoreleasepool {
		NSData *d = [NSData dataWithBytes:data length:n];
		NSPasteboard *pb = [NSPasteboard generalPasteboard];
		[pb clearContents];
		return [pb setData:d forType:NSPasteboardTypePNG] ? 1 : 0;
	}
}
*/
import "C"

import (
	"errors"
	"sync"
	"time"
	"unsafe"
)

const HasWindowShot = true

var (
	shotMu   sync.Mutex
	shotNext uintptr
	shots    = map[uintptr]chan []byte{}
)

func WindowShot() ([]byte, error) {
	if C.hasApp() == 0 {
		return nil, errors.New("Switchboard has no window here")
	}
	ch := make(chan []byte, 1)
	shotMu.Lock()
	shotNext++
	id := shotNext
	shots[id] = ch
	shotMu.Unlock()
	C.runWindowShot(C.uintptr_t(id))
	select {
	case b := <-ch:
		if len(b) == 0 {
			return nil, errors.New("the window could not be captured")
		}
		return b, nil
	case <-time.After(3 * time.Second):
		shotMu.Lock()
		delete(shots, id)
		shotMu.Unlock()
		return nil, errors.New("capturing the window timed out")
	}
}

func CopyImage(png []byte) error {
	if len(png) == 0 {
		return errors.New("no image to copy")
	}
	if C.copyPNG(unsafe.Pointer(&png[0]), C.size_t(len(png))) == 0 {
		return errors.New("the clipboard did not take the image")
	}
	return nil
}
