package platform

/*
#include <stdint.h>
#include <stddef.h>
*/
import "C"

import "unsafe"

//export windowShotDone
func windowShotDone(id C.uintptr_t, data unsafe.Pointer, n C.size_t) {
	shotMu.Lock()
	ch := shots[uintptr(id)]
	delete(shots, uintptr(id))
	shotMu.Unlock()
	if ch == nil {
		return
	}
	var b []byte
	if data != nil && n > 0 {
		b = C.GoBytes(data, C.int(n))
	}
	ch <- b
}
