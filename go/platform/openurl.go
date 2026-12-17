package platform

import "sync"

var (
	urlMu      sync.Mutex
	urlHandler func(string)
	urlWaiting []string
)

func OnOpenURL(fn func(string)) {
	urlMu.Lock()
	urlHandler = fn
	waiting := urlWaiting
	urlWaiting = nil
	urlMu.Unlock()
	for _, u := range waiting {
		fn(u)
	}
}

func openedURL(u string) {
	urlMu.Lock()
	fn := urlHandler
	if fn == nil {
		urlWaiting = append(urlWaiting, u)
	}
	urlMu.Unlock()
	if fn != nil {
		fn(u)
	}
}
