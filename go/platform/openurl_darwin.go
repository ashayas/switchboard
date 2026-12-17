package platform

/*
#cgo CFLAGS: -x objective-c
#cgo LDFLAGS: -framework Cocoa
#import <Cocoa/Cocoa.h>

extern void urlOpened(char *url);

@interface SBURLEvents : NSObject
@end

@implementation SBURLEvents
- (void)handle:(NSAppleEventDescriptor *)event withReply:(NSAppleEventDescriptor *)reply {
	NSString *u = [[event paramDescriptorForKeyword:keyDirectObject] stringValue];
	if (u != nil) urlOpened((char *)[u UTF8String]);
}
@end

static void listenForURLs(void) {
	static SBURLEvents *events;
	events = [SBURLEvents new];
	[[NSAppleEventManager sharedAppleEventManager] setEventHandler:events
		andSelector:@selector(handle:withReply:) forEventClass:kInternetEventClass andEventID:kAEGetURL];
}
*/
import "C"

func ListenForURLs(scheme string) error {
	C.listenForURLs()
	return nil
}
