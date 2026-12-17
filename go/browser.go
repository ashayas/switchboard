package main

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"

	"github.com/chromedp/cdproto/accessibility"
	"github.com/chromedp/cdproto/cdp"
	"github.com/chromedp/cdproto/dom"
	cdpinput "github.com/chromedp/cdproto/input"
	"github.com/chromedp/cdproto/page"
	cdpruntime "github.com/chromedp/cdproto/runtime"
	"github.com/chromedp/chromedp"

	"switchboard/platform"
)

const (
	browserW, browserH = 1280, 800
	consoleKeep        = 200
	browserTimeout     = 30 * time.Second
)

var errNoBrowser = errors.New("no Google Chrome or Chromium was found on this machine; install Google Chrome to use the browser")

type browserHost struct {
	h *Hub

	mu      sync.Mutex
	ctx     context.Context
	stop    func()
	err     error
	started bool
	tabs    map[*Agent]*sessionBrowser
}

type sessionBrowser struct {
	host *browserHost
	a    *Agent

	mu       sync.Mutex
	ctx      context.Context
	cancel   context.CancelFunc
	err      error
	url      string
	title    string
	console  []string
	refs     map[string]cdp.BackendNodeID
	onFrame  func(frame []byte, meta *page.ScreencastFrameMetadata)
	casting  bool
	caster   int
	navigate sync.Mutex
}

func browserAllowed(m Meta) bool { return m.Host == "" && m.Cloud == nil }

func findBrowser() string {
	switch runtime.GOOS {
	case "darwin":
		home, _ := os.UserHomeDir()
		for _, app := range []string{"Google Chrome.app/Contents/MacOS/Google Chrome", "Chromium.app/Contents/MacOS/Chromium"} {
			for _, dir := range []string{"/Applications", filepath.Join(home, "Applications")} {
				if p := filepath.Join(dir, app); isExecutable(p) {
					return p
				}
			}
		}
	case "linux":
		for _, name := range []string{"google-chrome", "google-chrome-stable", "chromium", "chromium-browser"} {
			if p, err := exec.LookPath(name); err == nil {
				return p
			}
		}
	}
	return ""
}

func isExecutable(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir() && st.Mode()&0o111 != 0
}

func (h *Hub) browsers() *browserHost {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.browser == nil {
		h.browser = &browserHost{h: h, tabs: map[*Agent]*sessionBrowser{}}
	}
	return h.browser
}

func (b *browserHost) start() (context.Context, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.started {
		return b.ctx, b.err
	}
	b.started = true
	bin := findBrowser()
	if bin == "" {
		b.err = errNoBrowser
		return nil, b.err
	}
	base, err := platform.DataDir()
	if err != nil {
		base = os.TempDir()
	}
	profile := filepath.Join(base, "switchboard", "browser")
	if err := os.MkdirAll(profile, 0o700); err != nil {
		b.err = err
		return nil, err
	}
	opts := append(chromedp.DefaultExecAllocatorOptions[:],
		chromedp.ExecPath(bin), chromedp.UserDataDir(profile), chromedp.WindowSize(browserW, browserH))
	alloc, stopAlloc := chromedp.NewExecAllocator(context.Background(), opts...)
	ctx, stopBrowser := chromedp.NewContext(alloc)
	if err := chromedp.Do(ctx); err != nil {
		stopBrowser()
		stopAlloc()
		b.err = fmt.Errorf("start %s: %w", filepath.Base(bin), err)
		return nil, b.err
	}
	b.ctx = ctx
	b.stop = func() { stopBrowser(); stopAlloc() }
	return ctx, nil
}

func (b *browserHost) shutdown() {
	b.mu.Lock()
	stop := b.stop
	b.stop, b.ctx, b.started, b.err = nil, nil, false, nil
	b.tabs = map[*Agent]*sessionBrowser{}
	b.mu.Unlock()
	if stop != nil {
		stop()
	}
}

func (b *browserHost) existing(a *Agent) *sessionBrowser {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.tabs[a]
}

func (b *browserHost) session(a *Agent) (*sessionBrowser, error) {
	b.mu.Lock()
	sb := b.tabs[a]
	if sb == nil {
		sb = &sessionBrowser{host: b, a: a}
		b.tabs[a] = sb
	}
	b.mu.Unlock()
	sb.mu.Lock()
	defer sb.mu.Unlock()
	if sb.ctx != nil {
		return sb, nil
	}
	parent, err := b.start()
	if err == nil {
		ctx, cancel := chromedp.NewContext(parent, chromedp.WithNewBrowserContext(), chromedp.WithListener(sb.event))
		err = chromedp.Do(ctx, chromedp.EmulateViewport(browserW, browserH))
		if err != nil {
			cancel()
		} else {
			sb.ctx, sb.cancel = ctx, cancel
		}
	}
	sb.err = err
	b.h.browserChanged(a)
	return sb, err
}

func (b *browserHost) close(a *Agent) {
	b.mu.Lock()
	sb := b.tabs[a]
	delete(b.tabs, a)
	b.mu.Unlock()
	if sb == nil {
		return
	}
	sb.mu.Lock()
	cancel := sb.cancel
	sb.ctx, sb.cancel, sb.onFrame = nil, nil, nil
	sb.mu.Unlock()
	if cancel != nil {
		cancel()
	}
}

// runs on chromedp's read loop, can't send commands from here
func (sb *sessionBrowser) event(ev any) {
	switch e := ev.(type) {
	case *page.EventFrameNavigated:
		if e.Frame != nil && e.Frame.ParentID == "" {
			sb.mu.Lock()
			sb.url = e.Frame.URL + e.Frame.URLFragment
			sb.mu.Unlock()
			sb.host.h.browserChanged(sb.a)
		}
	case *page.EventNavigatedWithinDocument:
		sb.mu.Lock()
		sb.url = e.URL
		sb.mu.Unlock()
		sb.host.h.browserChanged(sb.a)
	case *cdpruntime.EventConsoleAPICalled:
		parts := make([]string, 0, len(e.Args))
		for _, arg := range e.Args {
			parts = append(parts, remoteText(arg))
		}
		sb.log(string(e.Type), strings.Join(parts, " "))
	case *cdpruntime.EventExceptionThrown:
		if d := e.ExceptionDetails; d != nil {
			msg := d.Text
			if d.Exception != nil && d.Exception.Description != "" {
				msg = d.Exception.Description
			}
			sb.log("exception", msg)
		}
	case *page.EventScreencastFrame:
		sb.mu.Lock()
		fn, ctx := sb.onFrame, sb.ctx
		sb.mu.Unlock()
		if fn != nil {
			fn(e.Data, e.Metadata)
		}
		if ctx != nil {
			go chromedp.Call(ctx, page.ScreencastFrameAck, page.ScreencastFrameAckParams{SessionID: e.SessionID})
		}
	}
}

func remoteText(o *cdpruntime.RemoteObject) string {
	if o == nil {
		return ""
	}
	if len(o.Value) > 0 {
		var s string
		if json.Unmarshal(o.Value, &s) == nil {
			return s
		}
		return string(o.Value)
	}
	if o.UnserializableValue != "" {
		return string(o.UnserializableValue)
	}
	return o.Description
}

func (sb *sessionBrowser) log(level, msg string) {
	sb.mu.Lock()
	defer sb.mu.Unlock()
	sb.console = append(sb.console, level+": "+clip(msg, 2000))
	if n := len(sb.console); n > consoleKeep {
		sb.console = sb.console[n-consoleKeep:]
	}
}

func (sb *sessionBrowser) status() (url string, err error) {
	sb.mu.Lock()
	defer sb.mu.Unlock()
	return sb.url, sb.err
}

func (sb *sessionBrowser) context() (context.Context, context.CancelFunc, error) {
	sb.mu.Lock()
	ctx := sb.ctx
	sb.mu.Unlock()
	if ctx == nil {
		return nil, nil, errors.New("the browser for this session is closed")
	}
	c, cancel := context.WithTimeout(ctx, browserTimeout)
	return c, cancel, nil
}

func (sb *sessionBrowser) Navigate(url string) (string, error) {
	if !strings.Contains(url, "://") && !strings.HasPrefix(url, "about:") && !strings.HasPrefix(url, "data:") {
		url = "https://" + url
	}
	ctx, cancel, err := sb.context()
	if err != nil {
		return "", err
	}
	defer cancel()
	sb.navigate.Lock()
	defer sb.navigate.Unlock()
	if err := chromedp.Do(ctx, chromedp.Navigate(url)); err != nil {
		return "", err
	}
	return sb.pageLine(ctx)
}

func (sb *sessionBrowser) Back() (string, error) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return "", err
	}
	defer cancel()
	sb.navigate.Lock()
	defer sb.navigate.Unlock()
	if err := historyStep(ctx, -1, settleTimeout); err != nil {
		return "", err
	}
	return sb.pageLine(ctx)
}

const settleTimeout = 10 * time.Second

// bfcache restores and #anchor moves fire no load event
func historyStep(ctx context.Context, delta int, timeout time.Duration) error {
	hist, err := chromedp.Call(ctx, page.GetNavigationHistory, cdp.Empty{})
	if err != nil {
		return err
	}
	to := int(hist.CurrentIndex) + delta
	if to < 0 || to >= len(hist.Entries) {
		return errors.New("there is no page to go to in that direction")
	}
	if _, err := chromedp.Call(ctx, page.NavigateToHistoryEntry, page.NavigateToHistoryEntryParams{EntryID: hist.Entries[to].ID}); err != nil {
		return err
	}
	wait, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	for {
		if settled(wait, int64(to)) {
			return nil
		}
		select {
		case <-wait.Done():
			return ctx.Err()
		case <-time.After(50 * time.Millisecond):
		}
	}
}

func settled(ctx context.Context, index int64) bool {
	hist, err := chromedp.Call(ctx, page.GetNavigationHistory, cdp.Empty{})
	if err != nil || hist.CurrentIndex != index {
		return false
	}
	state, err := chromedp.Run(ctx, chromedp.Evaluate[string]("document.readyState"))
	return err == nil && state == "complete"
}

func (sb *sessionBrowser) pageLine(ctx context.Context) (string, error) {
	title, err := chromedp.Run(ctx, chromedp.Title())
	if err != nil {
		return "", err
	}
	loc, err := chromedp.Run(ctx, chromedp.Location())
	if err != nil {
		return "", err
	}
	sb.mu.Lock()
	sb.title, sb.url = title, loc
	sb.mu.Unlock()
	return fmt.Sprintf("Title: %s\nURL: %s", title, loc), nil
}

func (sb *sessionBrowser) Snapshot() (string, error) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return "", err
	}
	defer cancel()
	head, err := sb.pageLine(ctx)
	if err != nil {
		return "", err
	}
	tree, err := chromedp.Call(ctx, accessibility.GetFullAXTree, accessibility.GetFullAXTreeParams{})
	if err != nil {
		return "", err
	}
	text, refs := buildOutline(axNodes(tree.Nodes))
	sb.mu.Lock()
	sb.refs = refs
	sb.mu.Unlock()
	return head + "\n\n" + text, nil
}

func axNodes(in []*accessibility.Node) []axNode {
	str := func(v *accessibility.Value) string {
		if v == nil || len(v.Value) == 0 {
			return ""
		}
		var s string
		if json.Unmarshal(v.Value, &s) == nil {
			return s
		}
		return string(v.Value)
	}
	out := make([]axNode, 0, len(in))
	for _, n := range in {
		x := axNode{ID: string(n.NodeID), Parent: string(n.ParentID), Ignored: n.Ignored,
			Role: str(n.Role), Name: str(n.Name), Value: str(n.Value), Backend: int64(n.BackendDOMNodeID)}
		for _, c := range n.ChildIDs {
			x.Children = append(x.Children, string(c))
		}
		for _, p := range n.Properties {
			switch p.Name {
			case accessibility.PropertyNameLevel:
				x.Level = str(p.Value)
			case accessibility.PropertyNameChecked, accessibility.PropertyNameDisabled, accessibility.PropertyNameExpanded, accessibility.PropertyNameSelected:
				if v := str(p.Value); v != "" && v != "false" {
					x.States = append(x.States, string(p.Name))
				}
			}
		}
		out = append(out, x)
	}
	return out
}

func (sb *sessionBrowser) ref(ref string) (cdp.BackendNodeID, error) {
	sb.mu.Lock()
	defer sb.mu.Unlock()
	if sb.refs == nil {
		return 0, errors.New("take a browser_snapshot first to get element refs")
	}
	id, ok := sb.refs[strings.TrimSpace(ref)]
	if !ok {
		return 0, fmt.Errorf("no element %q in the last snapshot; take a new browser_snapshot", ref)
	}
	return id, nil
}

func (sb *sessionBrowser) center(ctx context.Context, id cdp.BackendNodeID) (float64, float64, error) {
	_, _ = chromedp.Call(ctx, dom.ScrollIntoViewIfNeeded, dom.ScrollIntoViewIfNeededParams{BackendNodeID: id})
	res, err := chromedp.Call(ctx, dom.GetContentQuads, dom.GetContentQuadsParams{BackendNodeID: id})
	if err != nil {
		return 0, 0, err
	}
	for _, q := range res.Quads {
		if len(q) < 8 {
			continue
		}
		x := (q[0] + q[2] + q[4] + q[6]) / 4
		y := (q[1] + q[3] + q[5] + q[7]) / 4
		return x, y, nil
	}
	return 0, 0, errors.New("the element is not visible on the page")
}

func (sb *sessionBrowser) Click(ref string) (string, error) {
	id, err := sb.ref(ref)
	if err != nil {
		return "", err
	}
	ctx, cancel, err := sb.context()
	if err != nil {
		return "", err
	}
	defer cancel()
	x, y, err := sb.center(ctx, id)
	if err != nil {
		return "", err
	}
	if err := sb.mouse(ctx, cdpinput.DispatchMouseEventTypeMouseMoved, x, y, cdpinput.MouseButtonNone, 0); err != nil {
		return "", err
	}
	if err := sb.mouse(ctx, cdpinput.DispatchMouseEventTypeMousePressed, x, y, cdpinput.MouseButtonLeft, 1); err != nil {
		return "", err
	}
	if err := sb.mouse(ctx, cdpinput.DispatchMouseEventTypeMouseReleased, x, y, cdpinput.MouseButtonLeft, 1); err != nil {
		return "", err
	}
	time.Sleep(300 * time.Millisecond)
	return sb.pageLine(ctx)
}

func (sb *sessionBrowser) mouse(ctx context.Context, kind cdpinput.DispatchMouseEventType, x, y float64, button cdpinput.MouseButton, clicks int64) error {
	var buttons int64
	if button == cdpinput.MouseButtonLeft && kind != cdpinput.DispatchMouseEventTypeMouseReleased {
		buttons = 1
	}
	_, err := chromedp.Call(ctx, dispatchMouse, mouseParams{
		Type: kind, X: x, Y: y, Button: button, Buttons: buttons, ClickCount: clicks})
	return err
}

// cdproto drops zero fields, and Chrome rejects mouse events without x/y and wheel events without both deltas
type mouseParams struct {
	Type       cdpinput.DispatchMouseEventType `json:"type"`
	X          float64                         `json:"x"`
	Y          float64                         `json:"y"`
	Button     cdpinput.MouseButton            `json:"button,omitempty"`
	Buttons    int64                           `json:"buttons"`
	ClickCount int64                           `json:"clickCount"`
	DeltaX     *float64                        `json:"deltaX,omitempty"`
	DeltaY     *float64                        `json:"deltaY,omitempty"`
}

var dispatchMouse = cdp.Command[mouseParams, cdp.Empty]{Method: cdpinput.CommandDispatchMouseEvent}

const selectAllJS = `function() {
	this.focus();
	if (typeof this.select === "function") { this.select(); return; }
	const r = document.createRange();
	r.selectNodeContents(this);
	const s = window.getSelection();
	s.removeAllRanges();
	s.addRange(r);
}`

func (sb *sessionBrowser) Type(ref, text string, submit bool) (string, error) {
	id, err := sb.ref(ref)
	if err != nil {
		return "", err
	}
	ctx, cancel, err := sb.context()
	if err != nil {
		return "", err
	}
	defer cancel()
	obj, err := chromedp.Call(ctx, dom.ResolveNode, dom.ResolveNodeParams{BackendNodeID: id})
	if err != nil {
		return "", err
	}
	if obj.Object == nil || obj.Object.ObjectID == "" {
		return "", errors.New("the element is gone; take a new browser_snapshot")
	}
	if _, err := chromedp.Call(ctx, cdpruntime.CallFunctionOn, cdpruntime.CallFunctionOnParams{
		FunctionDeclaration: selectAllJS, ObjectID: obj.Object.ObjectID}); err != nil {
		return "", err
	}
	if text != "" {
		if _, err := chromedp.Call(ctx, cdpinput.InsertText, cdpinput.InsertTextParams{Text: text}); err != nil {
			return "", err
		}
	}
	if submit {
		if err := sb.key(ctx, keyEnter, 0); err != nil {
			return "", err
		}
		time.Sleep(500 * time.Millisecond)
	}
	return sb.pageLine(ctx)
}

func (sb *sessionBrowser) Screenshot() ([]byte, error) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return nil, err
	}
	defer cancel()
	res, err := chromedp.Call(ctx, page.CaptureScreenshot, page.CaptureScreenshotParams{Format: page.CaptureScreenshotFormatPng})
	if err != nil {
		return nil, err
	}
	return res.Data, nil
}

func (sb *sessionBrowser) Console() string {
	sb.mu.Lock()
	defer sb.mu.Unlock()
	if len(sb.console) == 0 {
		return "No console messages."
	}
	lines := sb.console
	if len(lines) > 50 {
		lines = lines[len(lines)-50:]
	}
	return strings.Join(lines, "\n")
}

func (sb *sessionBrowser) Cast(fn func(frame []byte, meta *page.ScreencastFrameMetadata)) (int, error) {
	sb.mu.Lock()
	sb.onFrame = fn
	sb.caster++
	id := sb.caster
	was := sb.casting
	sb.casting = true
	sb.mu.Unlock()
	ctx, cancel, err := sb.context()
	if err != nil {
		return id, err
	}
	defer cancel()
	if was {
		_, _ = chromedp.Call(ctx, page.StopScreencast, cdp.Empty{})
	}
	q := int64(75)
	_, err = chromedp.Call(ctx, page.StartScreencast, page.StartScreencastParams{
		Format: page.StartScreencastFormatJpeg, Quality: &q, MaxWidth: browserW * 2, MaxHeight: browserH * 2, EveryNthFrame: 1})
	return id, err
}

func (sb *sessionBrowser) StopCast(id int) {
	sb.mu.Lock()
	if id != sb.caster {
		sb.mu.Unlock()
		return
	}
	sb.onFrame = nil
	was := sb.casting
	sb.casting = false
	sb.mu.Unlock()
	if !was {
		return
	}
	if ctx, cancel, err := sb.context(); err == nil {
		defer cancel()
		_, _ = chromedp.Call(ctx, page.StopScreencast, cdp.Empty{})
	}
}

func (sb *sessionBrowser) Mouse(kind cdpinput.DispatchMouseEventType, x, y float64) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return
	}
	defer cancel()
	button, clicks := cdpinput.MouseButtonLeft, int64(1)
	if kind == cdpinput.DispatchMouseEventTypeMouseMoved {
		clicks = 0
	}
	_ = sb.mouse(ctx, kind, x, y, button, clicks)
}

func (sb *sessionBrowser) Wheel(x, y, dx, dy float64) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return
	}
	defer cancel()
	_, _ = chromedp.Call(ctx, dispatchMouse, mouseParams{Type: cdpinput.DispatchMouseEventTypeMouseWheel,
		X: x, Y: y, Button: cdpinput.MouseButtonNone, DeltaX: &dx, DeltaY: &dy})
}

func (sb *sessionBrowser) InsertText(text string) {
	ctx, cancel, err := sb.context()
	if err != nil {
		return
	}
	defer cancel()
	_, _ = chromedp.Call(ctx, cdpinput.InsertText, cdpinput.InsertTextParams{Text: text})
}

func (sb *sessionBrowser) Key(name string, mods int64) {
	k, ok := keyFor(name)
	if !ok {
		return
	}
	ctx, cancel, err := sb.context()
	if err != nil {
		return
	}
	defer cancel()
	_ = sb.key(ctx, k, mods)
}

type cdpKey struct {
	key, code, text string
	vk              int64
}

var keyEnter = cdpKey{"Enter", "Enter", "\r", 13}

var namedKeys = map[string]cdpKey{
	"Enter":     keyEnter,
	"Tab":       {"Tab", "Tab", "", 9},
	"Escape":    {"Escape", "Escape", "", 27},
	"Backspace": {"Backspace", "Backspace", "", 8},
	"Delete":    {"Delete", "Delete", "", 46},
	"Left":      {"ArrowLeft", "ArrowLeft", "", 37},
	"Up":        {"ArrowUp", "ArrowUp", "", 38},
	"Right":     {"ArrowRight", "ArrowRight", "", 39},
	"Down":      {"ArrowDown", "ArrowDown", "", 40},
	"Home":      {"Home", "Home", "", 36},
	"End":       {"End", "End", "", 35},
	"PageUp":    {"PageUp", "PageUp", "", 33},
	"PageDown":  {"PageDown", "PageDown", "", 34},
	"Insert":    {"Insert", "Insert", "", 45},
}

func keyFor(name string) (cdpKey, bool) {
	if k, ok := namedKeys[name]; ok {
		return k, true
	}
	if len(name) == 1 {
		c := name[0]
		switch {
		case c >= 'a' && c <= 'z':
			return cdpKey{name, "Key" + strings.ToUpper(name), "", int64(c - 'a' + 'A')}, true
		case c >= '0' && c <= '9':
			return cdpKey{name, "Digit" + name, "", int64(c)}, true
		}
	}
	return cdpKey{}, false
}

const (
	modAlt   = 1
	modCtrl  = 2
	modMeta  = 4
	modShift = 8
)

func (sb *sessionBrowser) key(ctx context.Context, k cdpKey, mods int64) error {
	text := k.text
	if mods&(modCtrl|modAlt|modMeta) != 0 {
		text = ""
	}
	down := cdpinput.DispatchKeyEventTypeKeyDown
	if text == "" {
		down = cdpinput.DispatchKeyEventTypeRawKeyDown
	}
	if _, err := chromedp.Call(ctx, cdpinput.DispatchKeyEvent, cdpinput.DispatchKeyEventParams{
		Type: down, Key: k.key, Code: k.code, Text: text, UnmodifiedText: text,
		WindowsVirtualKeyCode: k.vk, NativeVirtualKeyCode: k.vk, Modifiers: mods}); err != nil {
		return err
	}
	_, err := chromedp.Call(ctx, cdpinput.DispatchKeyEvent, cdpinput.DispatchKeyEventParams{
		Type: cdpinput.DispatchKeyEventTypeKeyUp, Key: k.key, Code: k.code,
		WindowsVirtualKeyCode: k.vk, NativeVirtualKeyCode: k.vk, Modifiers: mods})
	return err
}

func pngContent(data []byte) map[string]any {
	return map[string]any{"type": "image", "data": base64.StdEncoding.EncodeToString(data), "mimeType": "image/png"}
}
