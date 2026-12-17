package main

import (
	"encoding/base64"
	"sync"
	"time"

	cdpinput "github.com/chromedp/cdproto/input"
	"github.com/chromedp/cdproto/page"
	caution "github.com/nullentropy/caution"
)

const browserLabel = "Browser"

type browserPane struct {
	f                      *focusView
	chip, node, url, title *caution.Node
	img, glass, keys, note *caution.Node
	w                      float64
	sb                     *sessionBrowser
	queue                  chan func()
	gen                    int
	cssW, cssH, boxW, boxH float64
	down                   bool
	caster                 *int
}

func (v *View) browserAllowed(a *Agent) bool {
	return a != v.hub.Dispatcher && browserAllowed(a.Snapshot().Meta)
}

func newBrowserPane(f *focusView) *browserPane {
	p := &browserPane{f: f, chip: caution.Panel().H(28).W(0), cssW: browserW, cssH: browserH}
	if !f.v.browserAllowed(f.a) {
		return p
	}
	p.w = textW(browserLabel, 12, false) + 40
	p.chip.Clips().Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1).Kids(
		caution.HStack().Gap(6).Align("center").Anchor(caution.A{Left: px(9), CenterY: px(0)}).Kids(
			icon(icSearch, 13, "$inkDim"),
			caution.Label(browserLabel).FontSize(12).Weight(550).Color("$inkDim"),
		),
		caution.Glass().HoverFill("$hover").Anchor(fill()).
			Tip("The page this session's browser shows").
			OnPick(func(_, _ float64, _ *caution.Node) { p.toggle() }),
	)
	p.syncChip()
	return p
}

func (p *browserPane) used() *sessionBrowser {
	if !p.f.v.browserAllowed(p.f.a) {
		return nil
	}
	return p.f.v.hub.browsers().existing(p.f.a)
}

func (p *browserPane) syncChip() {
	if p.w == 0 {
		return
	}
	if p.used() != nil {
		p.chip.W(p.w)
	} else {
		p.chip.W(0)
	}
	p.f.fitHead()
}

func (h *Hub) browserChanged(a *Agent) {
	h.each(func(v *View) {
		v.s.Update(func() {
			if f := v.focus; f != nil && f.a == a && f.web != nil {
				f.web.syncChip()
				f.web.syncStatus()
			}
		})
	})
}

func (p *browserPane) isOpen() bool { return p.node != nil && p.node.Parent() != nil }

func (p *browserPane) toggle() {
	if p.isOpen() {
		p.close()
		return
	}
	p.open()
}

func (p *browserPane) open() {
	f := p.f
	sb := p.used()
	if sb == nil {
		return
	}
	if p.node == nil {
		p.build()
	}
	f.chg.close()
	f.term.close()
	f.node.Add(p.node)
	p.sb = sb
	p.gen++
	gen := p.gen
	p.queue = make(chan func(), 64)
	caster := new(int)
	p.caster = caster
	go drain(p.queue)
	p.syncStatus()
	s := f.v.s
	p.keys.Focus()
	// bounds are zero until after layout
	time.AfterFunc(200*time.Millisecond, func() {
		s.Update(func() {
			if p.gen == gen {
				p.measure()
			}
		})
	})
	show := func(frame []byte, meta *page.ScreencastFrameMetadata) {
		src := "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(frame)
		s.Update(func() {
			if p.gen != gen || !p.isOpen() {
				return
			}
			if meta != nil && meta.DeviceWidth > 0 {
				p.cssW, p.cssH = meta.DeviceWidth, meta.DeviceHeight
			}
			p.img.SetSrc(src)
			p.measure()
		})
	}
	var gate frameGate
	p.queue <- func() {
		*caster, _ = sb.Cast(func(frame []byte, meta *page.ScreencastFrameMetadata) { gate.offer(frame, meta, show) })
	}
}

const frameEvery = 100 * time.Millisecond

type frameGate struct {
	mu      sync.Mutex
	frame   []byte
	meta    *page.ScreencastFrameMetadata
	pending bool
	last    time.Time
}

func (g *frameGate) offer(frame []byte, meta *page.ScreencastFrameMetadata, show func([]byte, *page.ScreencastFrameMetadata)) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.frame, g.meta = frame, meta
	if g.pending {
		return
	}
	g.pending = true
	time.AfterFunc(max(0, frameEvery-time.Since(g.last)), func() {
		g.mu.Lock()
		frame, meta := g.frame, g.meta
		g.pending, g.last = false, time.Now()
		g.mu.Unlock()
		show(frame, meta)
	})
}

func drain(q chan func()) {
	for fn := range q {
		fn()
	}
}

func (p *browserPane) close() {
	if !p.isOpen() {
		return
	}
	p.node.Remove()
	p.stop()
}

func (p *browserPane) stop() {
	if p.queue == nil {
		return
	}
	sb, q := p.sb, p.queue
	p.queue, p.sb = nil, nil
	p.gen++
	p.down = false
	caster := p.caster
	go func() {
		q <- func() { sb.StopCast(*caster) }
		close(q)
	}()
}

func (p *browserPane) syncStatus() {
	if p.node == nil {
		return
	}
	sb := p.used()
	if sb == nil {
		return
	}
	url, err := sb.status()
	if url == "" {
		url = "about:blank"
	}
	p.url.SetText(url)
	if err != nil {
		p.note.SetText(err.Error())
	} else {
		p.note.SetText("")
	}
}

func (p *browserPane) measure() {
	p.glass.Bounds(func(_, _, w, h float64) { p.boxW, p.boxH = w, h })
}

func (p *browserPane) page(x, y float64) (float64, float64, bool) {
	return containedPoint(x, y, p.boxW, p.boxH, p.cssW, p.cssH)
}

func containedPoint(x, y, boxW, boxH, w, h float64) (float64, float64, bool) {
	if boxW <= 0 || boxH <= 0 || w <= 0 || h <= 0 {
		return 0, 0, false
	}
	s := min(boxW/w, boxH/h)
	px, py := (x-(boxW-w*s)/2)/s, (y-(boxH-h*s)/2)/s
	return px, py, px >= 0 && py >= 0 && px <= w && py <= h
}

func (p *browserPane) send(fn func(sb *sessionBrowser)) {
	if p.queue == nil || p.sb == nil {
		return
	}
	sb := p.sb
	select {
	case p.queue <- func() { fn(sb) }:
	default:
	}
}

func (p *browserPane) build() {
	f := p.f
	m := f.a.Snapshot().Meta
	p.title = caution.Label(browserLabel + " · " + clip(m.Title, 40)).FontSize(15).Weight(650)
	p.url = caution.Label("").FontSize(12).Color("$inkFaint").Mono()
	top := caution.Panel().Dock("top").H(changesTopH).Bg("$titlebar").Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(14), CenterY: px(0)}).Kids(
			iconButton(icBack, "Back to the conversation", p.close)),
		caution.VStack().Gap(3).Anchor(caution.A{Left: px(58), Right: px(14), CenterY: px(0)}).Kids(p.title, p.url),
	)
	p.img = caution.Image("").Fit(caution.FitContain).Anchor(fill())
	p.keys = caution.TermGrid().TermColors("#00000000", "#00000000").Anchor(fill()).
		OnTermInput(func(in caution.TermInput) {
			var mods int64
			if in.Alt {
				mods |= modAlt
			}
			if in.Ctrl {
				mods |= modCtrl
			}
			if in.Meta {
				mods |= modMeta
			}
			if in.Shift {
				mods |= modShift
			}
			switch {
			case in.Text != "":
				text := in.Text
				p.send(func(sb *sessionBrowser) { sb.InsertText(text) })
			case in.Key != "":
				key := in.Key
				p.send(func(sb *sessionBrowser) { sb.Key(key, mods) })
			}
		})
	p.glass = caution.Glass().Anchor(fill()).
		OnPick(func(x, y float64, _ *caution.Node) {
			p.keys.Focus()
			p.measure()
			if px, py, ok := p.page(x, y); ok {
				p.down = true
				p.send(func(sb *sessionBrowser) {
					sb.Mouse(cdpinput.DispatchMouseEventTypeMouseMoved, px, py)
					sb.Mouse(cdpinput.DispatchMouseEventTypeMousePressed, px, py)
				})
			}
		}).
		OnDragTo(func(x, y float64) {
			if px, py, ok := p.page(x, y); ok && p.down {
				p.send(func(sb *sessionBrowser) { sb.Mouse(cdpinput.DispatchMouseEventTypeMouseMoved, px, py) })
			}
		}).
		OnDrop(func(x, y float64) {
			if !p.down {
				return
			}
			p.down = false
			px, py, _ := p.page(x, y)
			p.send(func(sb *sessionBrowser) { sb.Mouse(cdpinput.DispatchMouseEventTypeMouseReleased, px, py) })
		}).
		OnWheel(func(x, y, dx, dy float64) {
			if px, py, ok := p.page(x, y); ok {
				p.send(func(sb *sessionBrowser) { sb.Wheel(px, py, dx, dy) })
			}
		})
	p.note = caution.Label("").FontSize(13).Color("$inkDim").Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)})
	view := caution.Panel().Dock("fill").Clips().Bg("$bg").Kids(p.keys, p.img, p.glass, p.note)
	p.node = caution.Panel().Bg("$bg").Anchor(fill()).Kids(
		caution.DockPanel().Anchor(fill()).Kids(
			top,
			caution.Panel().Dock("top").H(1).Bg("$edgeSoft"),
			view,
		),
	)
}

func (v *View) browserOpen() bool {
	return v.focus != nil && v.focus.web != nil && v.focus.web.isOpen()
}
