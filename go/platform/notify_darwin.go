package platform

/*
#cgo CFLAGS: -x objective-c
#cgo LDFLAGS: -framework Cocoa -framework UserNotifications
#import <Cocoa/Cocoa.h>
#import <UserNotifications/UserNotifications.h>
#include <stdlib.h>

static void postNotification(const char *title, const char *body) {
	@autoreleasepool {
		// the notification center aborts the process when there is no app bundle, as with go run
		if ([[NSBundle mainBundle] bundleIdentifier] == nil) return;
		NSString *t = [NSString stringWithUTF8String:title];
		NSString *b = [NSString stringWithUTF8String:body];
		UNUserNotificationCenter *c = [UNUserNotificationCenter currentNotificationCenter];
		[c requestAuthorizationWithOptions:UNAuthorizationOptionAlert completionHandler:^(BOOL granted, NSError *err) {
			if (!granted) return;
			UNMutableNotificationContent *n = [[UNMutableNotificationContent alloc] init];
			n.title = t;
			n.body = b;
			UNNotificationRequest *r = [UNNotificationRequest requestWithIdentifier:[[NSUUID UUID] UUIDString] content:n trigger:nil];
			[c addNotificationRequest:r withCompletionHandler:nil];
			[n release];
		}];
	}
}
*/
import "C"

import "unsafe"

const HasNotifications = true

func Notify(title, body string) {
	t, b := C.CString(title), C.CString(body)
	defer C.free(unsafe.Pointer(t))
	defer C.free(unsafe.Pointer(b))
	C.postNotification(t, b)
}
