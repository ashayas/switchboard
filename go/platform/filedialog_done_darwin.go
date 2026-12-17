package platform

/*
#include <stdint.h>
*/
import "C"

//export fileDialogDone
func fileDialogDone(id C.uintptr_t, path *C.char) {
	dialogMu.Lock()
	ch := dialogs[uintptr(id)]
	delete(dialogs, uintptr(id))
	dialogMu.Unlock()
	p := ""
	if path != nil {
		p = C.GoString(path)
	}
	ch <- p
}
