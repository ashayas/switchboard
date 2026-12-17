package platform

/*
#include <stdint.h>
*/
import "C"

//export urlOpened
func urlOpened(url *C.char) { openedURL(C.GoString(url)) }
